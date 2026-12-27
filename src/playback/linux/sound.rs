//! Sound decoding: any format Symphonia reads, as stereo floats from any position,
//! then playback speed (keeping the voice's pitch) and the speaker's sample rate.
use super::sample_times;
use crate::media_convert::aac_track;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CODEC_TYPE_NULL, CodecParameters, Decoder, DecoderOptions},
    errors::Error,
    formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo},
    io::MediaSourceStream,
    meta::MetadataOptions,
    probe::Hint,
    units::{Time, TimeBase},
};

type Frame = [f32; 2];

enum Source {
    Stream {
        format: Box<dyn FormatReader>,
        track: u32,
        base: TimeBase,
    },
    /// MP4 sample tables read directly: Symphonia rejects some files phones write.
    Mp4 {
        reader: mp4::Mp4Reader<BufReader<File>>,
        track: u32,
        times: Vec<f64>,
        next: usize,
    },
}

impl Source {
    /// The next packet and its time in seconds.
    fn next(&mut self) -> Result<Option<(Packet, f64)>> {
        match self {
            Self::Stream {
                format,
                track,
                base,
            } => loop {
                match format.next_packet() {
                    Ok(packet) if packet.track_id() == *track => {
                        let time = base.calc_time(packet.ts());
                        return Ok(Some((packet, time.seconds as f64 + time.frac)));
                    }
                    Ok(_) => {}
                    Err(Error::IoError(error))
                        if error.kind() == std::io::ErrorKind::UnexpectedEof =>
                    {
                        return Ok(None);
                    }
                    Err(Error::ResetRequired) => return Ok(None),
                    Err(error) => return Err(error).context("The sound could not be read"),
                }
            },
            Self::Mp4 {
                reader,
                track,
                times,
                next,
            } => {
                let Some(&time) = times.get(*next) else {
                    return Ok(None);
                };
                *next += 1;
                Ok(reader.read_sample(*track, *next as u32)?.map(|sample| {
                    let packet = Packet::new_from_slice(
                        *track,
                        sample.start_time,
                        sample.duration.into(),
                        &sample.bytes,
                    );
                    (packet, time)
                }))
            }
        }
    }
}

pub(super) struct Sound {
    path: PathBuf,
    source: Source,
    decoder: Box<dyn Decoder>,
    buffer: Option<SampleBuffer<f32>>,
    /// Where the listener asked to start; earlier samples are dropped.
    from: Option<f64>,
    fresh: bool,
    /// The end of the last decoded packet. Some lengths are estimates.
    pub reached: f64,
    pub rate: u32,
    pub duration: Option<f64>,
}

impl Sound {
    pub fn open(path: &Path) -> Result<Self> {
        let mut magic = [0; 8];
        let is_mp4 = File::open(path)?.read_exact(&mut magic).is_ok() && &magic[4..] == b"ftyp";
        if is_mp4 {
            match Self::open_mp4(path) {
                Ok(sound) => return Ok(sound),
                Err(error) => log::debug!("Reading an MP4's sound another way: {error:#}"),
            }
        }
        Self::open_stream(path)
    }

    fn open_mp4(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        let reader = mp4::Mp4Reader::read_header(BufReader::new(file), length)?;
        let (track, params) = aac_track(&reader)?;
        let times = sample_times(&reader.tracks()[&track], reader.timescale());
        let duration = times.last().copied();
        ensure!(duration.is_some(), "This file has no sound");
        Self::new(
            path,
            Source::Mp4 {
                reader,
                track,
                times,
                next: 0,
            },
            &params,
            duration,
        )
    }

    fn open_stream(path: &Path) -> Result<Self> {
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(extension);
        }
        let stream = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
        let format = symphonia::default::get_probe()
            .format(
                &hint,
                stream,
                // Gapless trimming cuts MP3s short when their length is only estimated.
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .context("Unknown sound format")?
            .format;
        let track = format
            .tracks()
            .iter()
            .find(|track| {
                track.codec_params.codec != CODEC_TYPE_NULL
                    && track.codec_params.sample_rate.is_some()
            })
            .context("This file has no sound")?;
        let (id, params) = (track.id, track.codec_params.clone());
        let base = params
            .time_base
            .or_else(|| params.sample_rate.map(|rate| TimeBase::new(1, rate)))
            .context("The sound has no sample rate")?;
        let duration = params.n_frames.map(|frames| {
            let time = base.calc_time(frames);
            time.seconds as f64 + time.frac
        });
        Self::new(
            path,
            Source::Stream {
                format,
                track: id,
                base,
            },
            &params,
            duration,
        )
    }

    fn new(
        path: &Path,
        source: Source,
        params: &CodecParameters,
        duration: Option<f64>,
    ) -> Result<Self> {
        let decoder = symphonia::default::get_codecs()
            .make(params, &DecoderOptions::default())
            .context("Unsupported sound format")?;
        Ok(Self {
            path: path.to_owned(),
            source,
            decoder,
            buffer: None,
            from: None,
            fresh: true,
            reached: 0.0,
            rate: params
                .sample_rate
                .filter(|rate| *rate > 0)
                .context("The sound has no sample rate")?,
            duration,
        })
    }

    pub fn seek(&mut self, time: f64) -> Result<()> {
        if !(self.fresh && time == 0.0) {
            let moved = match &mut self.source {
                Source::Mp4 { times, next, .. } => {
                    // One packet early: AAC overlaps each packet with the previous.
                    *next = times.partition_point(|at| *at <= time).saturating_sub(2);
                    true
                }
                Source::Stream { format, track, .. } => {
                    let to = SeekTo::Time {
                        time: Time::from(time),
                        track_id: Some(*track),
                    };
                    format.seek(SeekMode::Accurate, to).is_ok()
                }
            };
            if moved {
                self.decoder.reset();
            } else {
                // Not every file can seek: read it again up to that point.
                *self = Self::open(&self.path)?;
            }
        }
        self.from = Some(time);
        Ok(())
    }

    /// Decodes the next packet into `out`; `false` at the end.
    pub fn read(&mut self, out: &mut Vec<Frame>) -> Result<bool> {
        self.fresh = false;
        let Some((packet, time)) = self.source.next()? else {
            return Ok(false);
        };
        let decoded = match self.decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet is skipped, as players do.
            Err(Error::DecodeError(_) | Error::IoError(_)) => return Ok(true),
            Err(error) => return Err(error).context("The sound could not be decoded"),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count();
        if decoded.frames() == 0 || channels == 0 {
            return Ok(true);
        }
        if self
            .buffer
            .as_ref()
            .is_none_or(|buffer| buffer.capacity() < decoded.capacity() * channels)
        {
            self.buffer = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
        }
        let buffer = self.buffer.as_mut().context("No sound buffer")?;
        self.reached = time + decoded.frames() as f64 / f64::from(self.rate);
        buffer.copy_interleaved_ref(decoded);
        let mut frames = buffer.samples().chunks_exact(channels);
        if let Some(from) = self.from {
            let early = ((from - time) * f64::from(self.rate)).round();
            if early >= frames.len() as f64 {
                return Ok(true);
            }
            if early > 0.0 {
                frames.nth(early as usize - 1);
            } else {
                // The sound starts after the pictures do.
                let gap = (-early).min(f64::from(self.rate) * 60.0) as usize;
                out.resize(out.len() + gap, [0.0; 2]);
            }
            self.from = None;
        }
        out.extend(frames.map(|frame| match frame {
            [mono] => [*mono; 2],
            [left, right] => [*left, *right],
            [left, right, others @ ..] => {
                // Center and surrounds go to both sides; skip the subwoofer.
                let others: f32 = others
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != 1)
                    .map(|(_, sample)| sample * 0.5)
                    .sum();
                [left + others, right + others]
            }
            [] => [0.0; 2],
        }));
        Ok(true)
    }
}

/// Speed and sample-rate conversion between the decoder and the speaker.
pub(super) struct Shaper {
    stretch: Option<Stretch>,
    stretched: Vec<Frame>,
    resample: Resample,
}

impl Shaper {
    pub fn new(speed: f64, from: u32, to: u32) -> Self {
        Self {
            stretch: (speed != 1.0).then(|| Stretch::new(speed, from)),
            stretched: Vec::new(),
            resample: Resample::new(from, to),
        }
    }

    pub fn push(&mut self, input: &[Frame], out: &mut Vec<Frame>) {
        let Some(stretch) = &mut self.stretch else {
            self.resample.push(input, out);
            return;
        };
        self.stretched.clear();
        stretch.push(input, &mut self.stretched);
        self.resample.push(&self.stretched, out);
    }

    pub fn finish(&mut self, out: &mut Vec<Frame>) {
        if let Some(stretch) = &mut self.stretch {
            let tail = std::mem::take(&mut stretch.tail);
            self.resample.push(&tail, out);
        }
    }
}

/// Changes speed without changing pitch (SOLA): copies short pieces of the
/// input, each placed where it best continues the previous one.
struct Stretch {
    speed: f64,
    piece: usize,
    overlap: usize,
    search: usize,
    input: Vec<Frame>,
    tail: Vec<Frame>,
    skipped: f64,
}

impl Stretch {
    fn new(speed: f64, rate: u32) -> Self {
        let frames = |millis: u32| (rate * millis / 1000).max(1) as usize;
        Self {
            speed,
            piece: frames(40),
            overlap: frames(8),
            search: frames(15),
            input: Vec::new(),
            tail: Vec::new(),
            skipped: 0.0,
        }
    }

    /// The offset whose start sounds most like the end of the previous piece.
    fn best_offset(&self) -> usize {
        let mono = |frame: &Frame| frame[0] + frame[1];
        let mut best = (0, f32::MIN);
        for offset in 0..self.search {
            let (mut product, mut energy) = (0.0, 1e-9);
            for (a, b) in self.tail.iter().zip(&self.input[offset..]) {
                let (a, b) = (mono(a), mono(b));
                product += a * b;
                energy += b * b;
            }
            let likeness = product / energy.sqrt();
            if likeness > best.1 {
                best = (offset, likeness);
            }
        }
        best.0
    }

    fn push(&mut self, input: &[Frame], out: &mut Vec<Frame>) {
        self.input.extend_from_slice(input);
        let advance = (self.piece - self.overlap) as f64 * self.speed;
        let needed = (self.search + self.piece).max(advance.ceil() as usize + 1);
        let mut start = 0;
        while self.input.len() - start >= needed {
            if start > 0 {
                self.input.drain(..start);
            }
            let offset = if self.tail.is_empty() {
                0
            } else {
                self.best_offset()
            };
            let piece = &self.input[offset..offset + self.piece];
            let (body, tail) = piece.split_at(self.piece - self.overlap);
            if self.tail.is_empty() {
                out.extend_from_slice(body);
            } else {
                for (index, (old, new)) in self.tail.iter().zip(body).enumerate() {
                    let mix = index as f32 / self.overlap as f32;
                    out.push([0, 1].map(|side| old[side] * (1.0 - mix) + new[side] * mix));
                }
                out.extend_from_slice(&body[self.overlap..]);
            }
            self.tail = tail.to_vec();
            // Carry the fraction, so long messages stay in step with the clock.
            self.skipped += advance;
            start = self.skipped as usize;
            self.skipped -= start as f64;
        }
        self.input.drain(..start);
    }
}

/// Cubic interpolation, with its position carried across blocks.
struct Resample {
    step: f64,
    position: f64,
    history: [Frame; 4],
}

impl Resample {
    fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from) / f64::from(to.max(1)),
            position: 0.0,
            history: [[0.0; 2]; 4],
        }
    }

    fn push(&mut self, input: &[Frame], out: &mut Vec<Frame>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        for frame in input {
            self.history.rotate_left(1);
            self.history[3] = *frame;
            while self.position < 1.0 {
                let t = self.position as f32;
                out.push([0, 1].map(|side| {
                    let [a, b, c, d] = self.history.map(|frame| frame[side]);
                    let slope = (c - a) / 2.0;
                    let square = a - 2.5 * b + 2.0 * c - d / 2.0;
                    let cube = (d - a) / 2.0 + 1.5 * (b - c);
                    ((cube * t + square) * t + slope) * t + b
                }));
                self.position += self.step;
            }
            self.position -= 1.0;
        }
    }
}
