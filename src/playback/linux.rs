//! Linux has no system media player Rune can use, so this backend decodes in the
//! app: Symphonia for sound, the bundled OpenH264 for pictures and cpal for the
//! speaker. The sound that reaches the speaker is the clock pictures follow.
//! Paused players keep neither an open device nor a running loop.
mod output;
mod picture;
mod sound;

use super::Status;
use anyhow::{Result, ensure};
use output::{Gain, Output};
use picture::{Event, Picture, Pictures};
use rune::{NativeSurface, Waker};
use sound::{Shaper, Sound};
use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const AUDIO_FAILED: &str = "Could not play this audio.";
const VIDEO_FAILED: &str = "Could not play this video.";
const NO_SPEAKER: &str = "No audio output is available. Check your audio devices.";
/// A device can go away while playing; a player reopens the current one this often.
const DEVICE_RETRIES: u32 = 5;

enum Command {
    Toggle,
    Seek(f64),
    Mute,
    Volume(f64),
    Rate(f64),
}

pub(crate) struct Player {
    surface: NativeSurface,
    status: Arc<Mutex<Status>>,
    commands: mpsc::Sender<Command>,
}

impl Player {
    pub fn new(file: Arc<tempfile::TempPath>, waker: Waker) -> Self {
        Self::spawn(file, waker, false)
    }

    pub fn new_audio(file: tempfile::TempPath, waker: Waker) -> Self {
        Self::spawn(Arc::new(file), waker, true)
    }

    fn spawn(file: Arc<tempfile::TempPath>, waker: Waker, audio: bool) -> Self {
        let surface = NativeSurface::new();
        surface.set_waker(waker.clone());
        let status = Arc::new(Mutex::new(Status {
            loading: true,
            volume: 1.0,
            rate: 1.0,
            ..Default::default()
        }));
        let (commands, receiver) = mpsc::channel();
        let player = Self {
            surface: surface.clone(),
            status: status.clone(),
            commands,
        };
        let failed = status.clone();
        let failed_waker = waker.clone();
        let fail = move |error: anyhow::Error| {
            log::warn!("Playback failed: {error:#}");
            let message = if error.to_string() == NO_SPEAKER {
                NO_SPEAKER
            } else if audio {
                AUDIO_FAILED
            } else {
                VIDEO_FAILED
            };
            *failed.lock().unwrap_or_else(|e| e.into_inner()) = Status {
                error: Some(message.into()),
                ..Default::default()
            };
            failed_waker();
        };
        let worker_fail = fail.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("brazap-playback".into())
            .spawn(move || {
                procwatch::alloc::tag_thread("playback");
                // The container parser can panic on a damaged file. Report it like
                // any other failure instead of leaving the player loading.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Session::open(&file, audio, surface)?.run(&receiver, &status, &waker)
                }));
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => worker_fail(error),
                    Err(_) => worker_fail(anyhow::anyhow!("The file is damaged")),
                }
                drop(file);
            })
        {
            fail(error.into());
        }
        player
    }

    pub fn status(&self) -> Status {
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // Keep the poster until the first decoded frame has actually been drawn.
        status.has_frame = status.has_frame && self.surface.counts().0 > 0;
        status
    }
    pub fn view(&self) -> rune::El {
        rune::el()
            .w_full()
            .h_full()
            .native_surface(&self.surface, rune::SurfaceFit::Fit)
    }
    pub fn toggle(&self) {
        let _ = self.commands.send(Command::Toggle);
    }
    pub fn seek(&self, time: f64) {
        let _ = self.commands.send(Command::Seek(time));
    }
    pub fn set_volume(&self, volume: f64) {
        let _ = self.commands.send(Command::Volume(volume.clamp(0.0, 1.0)));
    }
    pub fn toggle_mute(&self) {
        let _ = self.commands.send(Command::Mute);
    }
    pub fn set_rate(&self, rate: f64) {
        let _ = self.commands.send(Command::Rate(rate));
    }
}

/// Seconds from the presentation start of a track to time zero of its samples:
/// encoder delay the container asks players to skip, less any initial gap.
fn edit_start(track: &mp4::Mp4Track, movie_timescale: u32) -> f64 {
    let Some(edits) = track.trak.edts.as_ref().and_then(|edts| edts.elst.as_ref()) else {
        return 0.0;
    };
    let empty = if edits.version == 1 {
        u64::MAX
    } else {
        u64::from(u32::MAX)
    };
    let mut gap = 0.0;
    for edit in &edits.entries {
        if edit.media_time == empty {
            gap += edit.segment_duration as f64 / f64::from(movie_timescale.max(1));
        } else {
            return edit.media_time as f64 / f64::from(track.timescale().max(1)) - gap;
        }
    }
    -gap
}

/// Presentation time of every sample, in the order they are stored.
fn sample_times(track: &mp4::Mp4Track, movie_timescale: u32) -> Vec<f64> {
    let tables = &track.trak.mdia.minf.stbl;
    let scale = f64::from(track.timescale().max(1));
    let start = edit_start(track, movie_timescale);
    let count = track.sample_count() as usize;
    let mut decoded = 0u64;
    let mut times: Vec<f64> = tables
        .stts
        .entries
        .iter()
        .flat_map(|entry| {
            std::iter::repeat_n(u64::from(entry.sample_delta), entry.sample_count as usize)
        })
        .take(count)
        .map(|delta| {
            let time = decoded as f64 / scale - start;
            decoded += delta;
            time
        })
        .collect();
    if let Some(offsets) = &tables.ctts {
        let offsets = offsets.entries.iter().flat_map(|entry| {
            std::iter::repeat_n(entry.sample_offset, entry.sample_count as usize)
        });
        for (time, offset) in times.iter_mut().zip(offsets) {
            *time += f64::from(offset) / scale;
        }
    }
    times
}

/// Everything one player owns while its file is open.
struct Session {
    sound: Option<Sound>,
    shaper: Shaper,
    /// Shaped samples that did not fit in the device's ring yet.
    pending: Vec<[f32; 2]>,
    sound_ended: bool,
    output: Option<Output>,
    gain: Arc<Gain>,
    retries: u32,

    pictures: Option<Pictures>,
    surface: NativeSurface,
    next: Option<Picture>,
    generation: u64,
    /// The picture at the current position has not been decoded yet.
    waiting: bool,
    pictures_ended: bool,
    shown: u64,
    size: Option<[u32; 2]>,

    /// Where playback last started or stopped; the clock counts from here.
    base: f64,
    /// Running since, for videos with no sound or no device to play it on.
    silent_since: Option<Instant>,
    playing: bool,
    ended: bool,
    rate: f64,
    volume: f64,
    muted: bool,
    duration: Option<f64>,
}

impl Session {
    fn open(file: &Path, audio: bool, surface: NativeSurface) -> Result<Self> {
        let sound = match Sound::open(file) {
            Ok(sound) => Some(sound),
            Err(error) if audio => return Err(error),
            Err(error) => {
                log::debug!("Playing a video without sound: {error:#}");
                None
            }
        };
        let pictures = if audio {
            None
        } else {
            Some(Pictures::open(file)?)
        };
        let duration = [
            sound.as_ref().and_then(|sound| sound.duration),
            pictures.as_ref().map(|pictures| pictures.duration),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::max);
        let mut session = Self {
            sound,
            shaper: Shaper::new(1.0, 1, 1),
            pending: Vec::new(),
            sound_ended: false,
            output: None,
            gain: Arc::new(Gain::new()),
            retries: 0,
            pictures_ended: pictures.is_none(),
            pictures,
            surface,
            next: None,
            generation: 0,
            waiting: false,
            shown: 0,
            size: None,
            base: 0.0,
            silent_since: None,
            playing: true,
            ended: false,
            rate: 1.0,
            volume: 1.0,
            muted: false,
            duration,
        };
        session.seek(0.0);
        Ok(session)
    }

    fn running(&self) -> bool {
        self.output.is_some() || self.silent_since.is_some()
    }

    fn position(&self) -> f64 {
        let played = match (&self.output, self.silent_since) {
            (Some(output), _) => output.heard(),
            (None, Some(since)) => since.elapsed().as_secs_f64(),
            (None, None) => 0.0,
        };
        let position = self.base + played * self.rate;
        self.duration.map_or(position, |end| position.min(end))
    }

    /// Releases the device and freezes the clock at what was heard so far.
    fn halt(&mut self) {
        self.base = self.position();
        self.output = None;
        self.silent_since = None;
        self.pending.clear();
    }

    fn seek(&mut self, time: f64) {
        self.halt();
        self.base = self
            .duration
            .map_or(time.max(0.0), |end| time.clamp(0.0, end));
        self.ended = false;
        if let Some(pictures) = &self.pictures {
            self.generation += 1;
            self.next = None;
            self.waiting = true;
            self.pictures_ended = false;
            pictures.seek(self.generation, self.base);
        }
    }

    /// Starts the clock at `base`, with sound when there is any.
    fn start(&mut self) -> Result<()> {
        if let Some(sound) = &mut self.sound {
            match Output::open(self.gain.clone()) {
                Ok(output) => {
                    sound.seek(self.base)?;
                    self.shaper = Shaper::new(self.rate, sound.rate, output.rate);
                    self.sound_ended = false;
                    self.output = Some(output);
                    self.feed()?;
                    if let Some(output) = &self.output {
                        output.play()?;
                    }
                    return Ok(());
                }
                Err(error) if self.pictures.is_none() => return Err(error.context(NO_SPEAKER)),
                Err(error) => log::warn!("Playing a video without a speaker: {error:#}"),
            }
        }
        self.silent_since = Some(Instant::now());
        Ok(())
    }

    /// Tops up the device's ring.
    fn feed(&mut self) -> Result<()> {
        let (Some(output), Some(sound)) = (&mut self.output, &mut self.sound) else {
            return Ok(());
        };
        loop {
            let taken = output.push(&self.pending);
            self.pending.drain(..taken);
            if !self.pending.is_empty() {
                return Ok(());
            }
            if !self.sound_ended {
                let mut decoded = Vec::new();
                if sound.read(&mut decoded)? {
                    self.shaper.push(&decoded, &mut self.pending);
                    if self.duration.is_some_and(|end| end < sound.reached) {
                        self.duration = Some(sound.reached);
                    }
                } else {
                    if self.pictures.is_none() && sound.reached > 0.0 {
                        self.duration = Some(sound.reached);
                    }
                    self.sound_ended = true;
                    self.shaper.finish(&mut self.pending);
                }
            } else if !self.pictures_ended || self.next.is_some() {
                // Silence keeps the clock going for the rest of the pictures.
                self.pending.resize(output.rate as usize / 50, [0.0; 2]);
            } else {
                return Ok(());
            }
        }
    }

    fn show(&mut self, picture: Picture) -> Result<()> {
        self.shown += 1;
        self.size = Some([picture.frame.width, picture.frame.height]);
        self.surface
            .push_bytes(picture.frame, self.shown)
            .map_err(anyhow::Error::msg)
    }

    /// Takes decoded pictures and shows the latest one that is due.
    fn present(&mut self) -> Result<()> {
        let mut due = None;
        while let Some(pictures) = &self.pictures {
            if let Some(next) = &self.next {
                if !self.running() || next.time > self.position() {
                    break;
                }
                due = self.next.take();
            }
            match pictures.events.try_recv() {
                Ok(Event::Picture(picture)) if picture.generation == self.generation => {
                    if std::mem::take(&mut self.waiting) {
                        self.show(picture)?;
                    } else {
                        self.next = Some(picture);
                    }
                }
                Ok(Event::End(generation)) if generation == self.generation => {
                    ensure!(self.shown > 0, "No picture could be decoded");
                    self.waiting = false;
                    self.pictures_ended = true;
                }
                // Left over from before a seek.
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    ensure!(self.shown > 0, "The picture decoder stopped");
                    self.waiting = false;
                    self.pictures_ended = true;
                    break;
                }
            }
        }
        due.map_or(Ok(()), |picture| self.show(picture))
    }

    fn finished(&self) -> bool {
        if !self.pictures_ended || self.next.is_some() {
            return false;
        }
        match &self.output {
            Some(output) => self.sound_ended && self.pending.is_empty() && output.drained(),
            None => self.duration.is_none_or(|end| self.position() >= end),
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Toggle if self.playing => {
                self.halt();
                self.playing = false;
            }
            Command::Toggle => {
                if self.ended {
                    self.seek(0.0);
                }
                self.retries = 0;
                self.playing = true;
            }
            Command::Seek(time) if time.is_finite() => self.seek(time),
            Command::Seek(_) => {}
            Command::Mute => self.muted = !self.muted,
            Command::Volume(volume) => {
                self.volume = volume;
                self.muted = volume == 0.0;
            }
            Command::Rate(rate) => {
                if [1.0, 1.5, 2.0].contains(&rate) && rate != self.rate {
                    self.halt();
                    self.rate = rate;
                }
            }
        }
        self.gain
            .set(if self.muted { 0.0 } else { self.volume as f32 });
    }

    /// How long nothing needs attention, or `None` until the next command.
    fn wait(&self) -> Option<Duration> {
        if self.waiting {
            return Some(Duration::from_millis(4));
        }
        if !self.playing {
            return None;
        }
        Some(match &self.next {
            Some(next) => Duration::from_secs_f64(
                ((next.time - self.position()) / self.rate).clamp(0.001, 0.05),
            ),
            None if self.pictures_ended => Duration::from_millis(50),
            None => Duration::from_millis(4),
        })
    }

    fn run(
        mut self,
        commands: &mpsc::Receiver<Command>,
        status: &Mutex<Status>,
        wake: &Waker,
    ) -> Result<()> {
        loop {
            self.present()?;
            if self.output.as_ref().is_some_and(Output::failed) {
                self.halt();
                self.retries += 1;
                ensure!(self.retries <= DEVICE_RETRIES, NO_SPEAKER);
            }
            if self.playing && !self.waiting && !self.running() {
                self.start()?;
            }
            self.feed()?;
            if self.running() && self.finished() {
                self.halt();
                self.base = self.duration.unwrap_or(self.base);
                self.playing = false;
                self.ended = true;
            }
            self.publish(status, wake);
            let command = match self.wait() {
                Some(wait) => match commands.recv_timeout(wait) {
                    Ok(command) => command,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                },
                None => match commands.recv() {
                    Ok(command) => command,
                    Err(_) => return Ok(()),
                },
            };
            self.handle(command);
            while let Ok(command) = commands.try_recv() {
                self.handle(command);
            }
        }
    }

    fn publish(&self, status: &Mutex<Status>, wake: &Waker) {
        let next = Status {
            loading: self.pictures.is_some() && self.shown == 0,
            has_frame: self.shown > 0,
            playing: self.playing,
            ended: self.ended,
            muted: self.muted,
            volume: self.volume,
            position: (self.position() * 10.0).floor() / 10.0,
            duration: self.duration,
            error: None,
            rate: self.rate,
            dimensions: self.size,
        };
        let mut previous = status.lock().unwrap_or_else(|e| e.into_inner());
        if *previous != next {
            *previous = next;
            drop(previous);
            wake();
        }
    }
}
