//! H.264 pictures, decoded a few frames ahead on their own thread so a slow
//! frame never interrupts the sound.
use super::sample_times;
use crate::media_convert::{H264Track, h264_decoder};
use anyhow::{Context, Result, ensure};
use openh264::{decoder::DecodedYUV, formats::YUVSource};
use rune::native_surface::{ByteFrame, ColorInfo, Format, Matrix};
use std::{fs::File, io::BufReader, path::Path, sync::mpsc};

pub(super) struct Picture {
    pub generation: u64,
    pub time: f64,
    pub frame: ByteFrame,
}

pub(super) enum Event {
    Picture(Picture),
    End(u64),
}

struct Request {
    generation: u64,
    time: f64,
}

pub(super) struct Pictures {
    requests: mpsc::Sender<Request>,
    pub events: mpsc::Receiver<Event>,
    pub duration: f64,
}

impl Pictures {
    pub fn open(file: &Path) -> Result<Self> {
        let source = File::open(file)?;
        let length = source.metadata()?.len();
        let (reader, video) = H264Track::open(BufReader::new(source), length)?;
        let track = reader
            .tracks()
            .get(&video.id)
            .context("This video has no pictures")?;
        let times = sample_times(track, reader.timescale());
        ensure!(!times.is_empty(), "This video has no pictures");
        let last = times.iter().copied().fold(0.0, f64::max);
        let length = f64::from(times.len() as u32);
        let duration = last + (last / length).min(0.1);
        // Without the table every sample can be decoded on its own.
        let keyframes = track.trak.mdia.minf.stbl.stss.as_ref().map(|table| {
            table
                .entries
                .iter()
                .map(|id| id.saturating_sub(1) as usize)
                .filter(|index| *index < times.len())
                .collect()
        });
        let mut decoder = Decoder {
            reader,
            video,
            times,
            keyframes,
        };
        let (requests, receiver) = mpsc::channel();
        let (sender, events) = mpsc::sync_channel(3);
        std::thread::Builder::new()
            .name("brazap-pictures".into())
            .spawn(move || {
                procwatch::alloc::tag_thread("video");
                if let Err(error) = decoder.run(&receiver, &sender) {
                    log::warn!("Video decoding stopped: {error:#}");
                }
            })?;
        Ok(Self {
            requests,
            events,
            duration,
        })
    }

    pub fn seek(&self, generation: u64, time: f64) {
        let _ = self.requests.send(Request { generation, time });
    }
}

struct Decoder {
    reader: mp4::Mp4Reader<BufReader<File>>,
    video: H264Track,
    /// Presentation times, in the order samples are stored.
    times: Vec<f64>,
    keyframes: Option<Vec<usize>>,
}

/// Why decoding from one position stopped.
enum Stop {
    End,
    Seek(Request),
    Closed,
}

impl Decoder {
    fn run(
        &mut self,
        requests: &mpsc::Receiver<Request>,
        events: &mpsc::SyncSender<Event>,
    ) -> Result<()> {
        let mut next = requests.recv().ok();
        while let Some(request) = next {
            next = match self.play(&request, requests, events)? {
                Stop::Seek(request) => Some(request),
                Stop::Closed => None,
                Stop::End => {
                    if events.send(Event::End(request.generation)).is_err() {
                        return Ok(());
                    }
                    requests.recv().ok()
                }
            };
        }
        Ok(())
    }

    fn play(
        &mut self,
        request: &Request,
        requests: &mpsc::Receiver<Request>,
        events: &mpsc::SyncSender<Event>,
    ) -> Result<Stop> {
        let reached = |index: &usize| self.times[*index] <= request.time;
        let first = match &self.keyframes {
            Some(keyframes) => keyframes.iter().copied().rfind(reached),
            None => (0..self.times.len()).rfind(reached),
        }
        .unwrap_or(0);
        // Pictures come out in display order, while samples are in decode order.
        let mut order = self.times[first..].to_vec();
        order.sort_by(f64::total_cmp);
        let mut shown = 0;
        // Decode up to the requested time, but only show the picture visible then.
        let mut emit = |yuv: &DecodedYUV<'_>, rotation: u16| {
            let index = shown;
            shown += 1;
            let Some(&time) = order.get(index) else {
                return Ok(true);
            };
            if order
                .get(index + 1)
                .is_some_and(|next| *next <= request.time)
            {
                return Ok(true);
            }
            let picture = Picture {
                generation: request.generation,
                time,
                frame: frame(yuv, rotation)?,
            };
            anyhow::Ok(events.send(Event::Picture(picture)).is_ok())
        };
        let mut decoder = h264_decoder()?;
        let mut packet = Vec::new();
        for index in first..self.times.len() {
            if let Some(latest) = requests.try_iter().last() {
                return Ok(Stop::Seek(latest));
            }
            let Some(sample) = self.reader.read_sample(self.video.id, index as u32 + 1)? else {
                continue;
            };
            self.video
                .write_packet(&sample.bytes, index == first, &mut packet)?;
            // A damaged frame is skipped; the next keyframe recovers the picture.
            if let Ok(Some(yuv)) = decoder.decode(&packet)
                && !emit(&yuv, self.video.rotation)?
            {
                return Ok(Stop::Closed);
            }
        }
        for yuv in decoder.flush_remaining().unwrap_or_default() {
            if !emit(&yuv, self.video.rotation)? {
                return Ok(Stop::Closed);
            }
        }
        Ok(Stop::End)
    }
}

/// Packs a decoded picture as upright NV12; the GPU converts the colors.
fn frame(yuv: &DecodedYUV<'_>, rotation: u16) -> Result<ByteFrame> {
    let (width, height) = yuv.dimensions();
    let (width, height) = (width & !1, height & !1);
    ensure!(
        width > 0 && height > 0 && width <= 4096 && height <= 4096,
        "This video is too large to play"
    );
    let (y_stride, u_stride, v_stride) = yuv.strides();
    let mut luma = Vec::with_capacity(width * height);
    for row in yuv.y().chunks(y_stride).take(height) {
        luma.extend_from_slice(&row[..width]);
    }
    let mut chroma = Vec::with_capacity(width * height / 2);
    let rows = yuv.u().chunks(u_stride).zip(yuv.v().chunks(v_stride));
    for (u, v) in rows.take(height / 2) {
        for (u, v) in u[..width / 2].iter().zip(&v[..width / 2]) {
            chroma.extend_from_slice(&[*u, *v]);
        }
    }
    // The decoder does not report the stream's matrix. Follow the usual
    // convention: BT.601 for standard definition and BT.709 above it.
    let matrix = if width.min(height) < 720 {
        Matrix::Bt601
    } else {
        Matrix::Bt709
    };
    let (luma, chroma) = (
        rotate::<1>(luma, width, height, rotation),
        rotate::<2>(chroma, width / 2, height / 2, rotation),
    );
    let (width, height) = if rotation % 180 == 90 {
        (height, width)
    } else {
        (width, height)
    };
    Ok(ByteFrame {
        width: width as u32,
        height: height as u32,
        format: Format::Nv12Video,
        color: ColorInfo {
            matrix,
            ..Default::default()
        },
        planes: [luma, chroma],
    })
}

/// Turns a plane of `N`-byte pixels clockwise.
fn rotate<const N: usize>(plane: Vec<u8>, width: usize, height: usize, degrees: u16) -> Vec<u8> {
    let (columns, rows) = match degrees {
        90 | 270 => (height, width),
        180 => (width, height),
        _ => return plane,
    };
    let mut turned = Vec::with_capacity(plane.len());
    for y in 0..rows {
        for x in 0..columns {
            let (x, y) = match degrees {
                90 => (y, height - 1 - x),
                180 => (width - 1 - x, height - 1 - y),
                _ => (width - 1 - y, x),
            };
            let at = (y * width + x) * N;
            turned.extend_from_slice(&plane[at..at + N]);
        }
    }
    turned
}
