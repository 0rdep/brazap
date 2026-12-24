//! Real-time device callbacks only move samples through bounded, lock-free rings.
//! Resampling and channel delivery stay on a dedicated call-audio worker.
use super::{
    DeviceStatus,
    devices::{self, Side},
};
use crate::settings::{CallSettings, DeviceChoice};
use anyhow::{Context, Result};
use cpal::{
    ErrorKind, SampleFormat, SizedSample,
    traits::{DeviceTrait, StreamTrait},
};
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use whatsapp_rust::async_channel::{self, Receiver, Sender};

const RATE: u32 = 16_000;
const FRAME: usize = 960;
/// Samples of the speaker test tone.
const TONE: usize = RATE as usize * 6 / 10;

/// Reopen a lost device, or look for the chosen one, this often.
const RETRY: Duration = Duration::from_secs(2);
/// The meters span this range below full scale; anything quieter reads as 0.
const FLOOR_DB: f32 = 60.0;

/// A peak level with a short decay, written only by the audio worker.
#[derive(Default)]
struct Meter(AtomicU32);
impl Meter {
    fn update(&self, peak: f32) {
        let held = f32::from_bits(self.0.load(Ordering::Relaxed)) * 0.95;
        self.0.store(peak.max(held).to_bits(), Ordering::Relaxed);
    }
    fn percent(&self) -> u8 {
        let level = f32::from_bits(self.0.load(Ordering::Relaxed)).max(1e-6);
        ((20.0 * level.log10() / FLOOR_DB + 1.0) * 100.0).clamp(0.0, 100.0) as u8
    }
}

#[derive(Default)]
struct Control {
    stop: AtomicBool,
    muted: AtomicBool,
    tone: AtomicBool,
    error: Mutex<Option<String>>,
    choices: Mutex<[Option<DeviceChoice>; 2]>,
    changed: [AtomicBool; 2],
    meters: [Meter; 2],
    /// Level is filled in from the meters when read.
    lines: Mutex<[DeviceStatus; 2]>,
}
impl Control {
    fn choice(&self, side: Side) -> Option<DeviceChoice> {
        self.choices.lock().unwrap_or_else(|e| e.into_inner())[side as usize].clone()
    }
    fn report(&self, side: Side, status: DeviceStatus) {
        self.lines.lock().unwrap_or_else(|e| e.into_inner())[side as usize] = status;
    }
}

pub(crate) struct Audio {
    control: Arc<Control>,
    input: Receiver<Vec<i16>>,
    output: Sender<Vec<i16>>,
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
    }
}
impl Audio {
    pub async fn start(settings: &CallSettings) -> Result<Self> {
        let control = Arc::new(Control {
            choices: Mutex::new([settings.microphone.clone(), settings.speaker.clone()]),
            ..Default::default()
        });
        let (input_tx, input) = async_channel::bounded(3);
        let (output, output_rx) = async_channel::bounded(4);
        let (ready, wait) = tokio::sync::oneshot::channel();
        let worker = control.clone();
        let audio = Self {
            control,
            input,
            output,
        };
        std::thread::Builder::new()
            .name("brazap-call-audio".into())
            .spawn(move || {
                procwatch::alloc::tag_thread("call audio");
                if let Err(error) = run(&worker, input_tx, output_rx, ready) {
                    log::warn!("Call audio failed: {error:#}");
                    *worker.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(
                        "Microphone or speaker unavailable. Check audio devices and permissions."
                            .into(),
                    );
                }
            })?;
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .context("Audio devices took too long to open")?
            .context("Could not open audio devices")?;
        Ok(audio)
    }
    /// Moves the running call to other devices without interrupting it.
    pub fn select(&self, settings: &CallSettings) {
        let mut choices = self
            .control
            .choices
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (side, choice) in [&settings.microphone, &settings.speaker]
            .into_iter()
            .enumerate()
        {
            if choices[side] != *choice {
                choices[side].clone_from(choice);
                self.control.changed[side].store(true, Ordering::Release);
            }
        }
    }
    /// The microphone (before muting) and speaker in use, with their levels.
    pub fn status(&self) -> [DeviceStatus; 2] {
        let mut lines = self
            .control
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for (line, meter) in lines.iter_mut().zip(&self.control.meters) {
            line.level = meter.percent();
        }
        lines
    }
    /// Plays a short tone on the speaker in use.
    pub fn tone(&self) {
        self.control.tone.store(true, Ordering::Release);
    }
    pub fn source(&self) -> Receiver<Vec<i16>> {
        self.input.clone()
    }
    pub fn sink(&self) -> Sender<Vec<i16>> {
        self.output.clone()
    }
    pub fn mute(&self, muted: bool) {
        self.control.muted.store(muted, Ordering::Relaxed);
    }
    pub fn error(&self) -> Option<String> {
        self.control
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Anything else means the stream is gone, including a replaced system default
/// where the backend does not follow it. The worker opens a new stream.
fn stream_error(failed: &AtomicBool, error: cpal::Error) {
    if !matches!(
        error.kind(),
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
    ) {
        failed.store(true, Ordering::Relaxed);
    }
}

fn input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut ring: HeapProd<f32>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels);
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _| {
            for frame in data.chunks_exact(channels) {
                let mono =
                    frame.iter().map(|v| v.to_sample::<f32>()).sum::<f32>() / channels as f32;
                let _ = ring.try_push(mono);
            }
        },
        move |e| stream_error(&failed, e),
        None,
    )?)
}

fn output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut ring: HeapCons<f32>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample + cpal::FromSample<f32>,
{
    let channels = usize::from(config.channels);
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            for frame in data.chunks_exact_mut(channels) {
                let sample = T::from_sample(ring.try_pop().unwrap_or(0.0));
                frame.fill(sample);
            }
        },
        move |e| stream_error(&failed, e),
        None,
    )?)
}

// Linear interpolation with a carried fractional position across input blocks.
// State is bounded to the preceding sample and the next output position.
struct Resampler {
    previous: Option<f32>,
    next: f64,
    step: f64,
}
impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self {
            previous: None,
            next: 0.0,
            step: from as f64 / to as f64,
        }
    }
    fn push(&mut self, current: f32, mut emit: impl FnMut(f32)) {
        let Some(previous) = self.previous.replace(current) else {
            return;
        };
        while self.next < 1.0 {
            emit(previous + (current - previous) * self.next as f32);
            self.next += self.step;
        }
        self.next -= 1.0;
    }
}

/// One open device, its sample ring and the conversion to or from call audio.
struct Line<R> {
    _stream: cpal::Stream,
    ring: R,
    resampler: Resampler,
    rate: u32,
    failed: Arc<AtomicBool>,
}
type Input = Line<HeapCons<f32>>;
type Output = Line<HeapProd<f32>>;

fn open_input(device: &cpal::Device) -> Result<Input> {
    let supported = device.default_input_config()?;
    let rate = supported.sample_rate();
    let (ring, samples) = HeapRb::<f32>::new(rate as usize / 4).split();
    let failed = Arc::new(AtomicBool::new(false));
    macro_rules! capture {
        ($t:ty) => {
            input::<$t>(device, supported.config(), ring, failed.clone())?
        };
    }
    let stream = match supported.sample_format() {
        SampleFormat::I8 => capture!(i8),
        SampleFormat::I16 => capture!(i16),
        SampleFormat::I32 => capture!(i32),
        SampleFormat::U8 => capture!(u8),
        SampleFormat::U16 => capture!(u16),
        SampleFormat::U32 => capture!(u32),
        SampleFormat::F32 => capture!(f32),
        SampleFormat::F64 => capture!(f64),
        _ => anyhow::bail!("Unsupported microphone sample format"),
    };
    stream.play()?;
    Ok(Line {
        _stream: stream,
        ring: samples,
        resampler: Resampler::new(rate, RATE),
        rate,
        failed,
    })
}

fn open_output(device: &cpal::Device) -> Result<Output> {
    let supported = device.default_output_config()?;
    let rate = supported.sample_rate();
    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let (mut samples, ring) = HeapRb::<f32>::new(rate as usize / 4).split();
    #[cfg(target_os = "windows")]
    for _ in 0..(rate / 10) {
        let _ = samples.try_push(0.0);
    }
    let failed = Arc::new(AtomicBool::new(false));
    macro_rules! playback {
        ($t:ty) => {
            output::<$t>(device, supported.config(), ring, failed.clone())?
        };
    }
    let stream = match supported.sample_format() {
        SampleFormat::I8 => playback!(i8),
        SampleFormat::I16 => playback!(i16),
        SampleFormat::I32 => playback!(i32),
        SampleFormat::U8 => playback!(u8),
        SampleFormat::U16 => playback!(u16),
        SampleFormat::U32 => playback!(u32),
        SampleFormat::F32 => playback!(f32),
        SampleFormat::F64 => playback!(f64),
        _ => anyhow::bail!("Unsupported speaker sample format"),
    };
    stream.play()?;
    Ok(Line {
        _stream: stream,
        ring: samples,
        resampler: Resampler::new(RATE, rate),
        rate,
        failed,
    })
}

/// Keeps one direction on the chosen device, on the system default while that
/// one is missing, and closed only while there is none.
struct Route<R> {
    side: Side,
    open: fn(&cpal::Device) -> Result<Line<R>>,
    line: Option<Line<R>>,
    retry: Instant,
    /// The chosen device was connected when last checked.
    present: bool,
    lookup: Option<mpsc::Receiver<bool>>,
}
impl<R> Route<R> {
    fn new(side: Side, open: fn(&cpal::Device) -> Result<Line<R>>) -> Self {
        Self {
            side,
            open,
            line: None,
            retry: Instant::now(),
            present: false,
            lookup: None,
        }
    }

    fn connect(&mut self, control: &Control) -> Result<()> {
        // Release the old device first: some drivers allow a single user.
        self.line = None;
        self.lookup = None;
        self.retry = Instant::now() + RETRY;
        let choice = control.choice(self.side);
        let chosen = choice.as_ref().and_then(devices::chosen_audio);
        self.present = chosen.is_some();
        let mut result = Err(anyhow::anyhow!("No audio device is available"));
        for (device, fallback) in chosen
            .into_iter()
            .map(|device| (device, false))
            .chain(devices::default_audio(self.side).map(|device| (device, choice.is_some())))
        {
            match (self.open)(&device) {
                Ok(line) => {
                    control.report(
                        self.side,
                        DeviceStatus {
                            name: device.to_string(),
                            fallback,
                            ..Default::default()
                        },
                    );
                    self.line = Some(line);
                    return Ok(());
                }
                Err(error) => result = Err(error),
            }
        }
        control.report(
            self.side,
            DeviceStatus {
                missing: true,
                ..Default::default()
            },
        );
        result
    }

    fn maintain(&mut self, control: &Control) {
        let changed = control.changed[self.side as usize].swap(false, Ordering::AcqRel);
        let failed = self
            .line
            .as_ref()
            .is_some_and(|line| line.failed.load(Ordering::Relaxed));
        if failed && !changed && Instant::now() < self.retry {
            // It broke right after opening: pause before trying again.
            self.line = None;
            return;
        }
        if changed || failed || (self.line.is_none() && Instant::now() >= self.retry) {
            if failed {
                log::warn!("Call audio device stopped; opening a replacement");
            }
            let retrying = self.line.is_none() && !changed;
            if let Err(error) = self.connect(control)
                && !retrying
            {
                log::warn!("Call audio device unavailable: {error:#}");
            }
            return;
        }
        // Return to the chosen device once it is connected again. Listing can
        // take longer than the audio buffered here, so do it on another thread.
        if let Some(lookup) = &self.lookup {
            match lookup.try_recv() {
                Ok(present) => {
                    self.lookup = None;
                    if present && !self.present {
                        self.retry = Instant::now();
                        self.line = None;
                    }
                    self.present = present;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.lookup = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        } else if Instant::now() >= self.retry
            && control.lines.lock().unwrap_or_else(|e| e.into_inner())[self.side as usize].fallback
            && let Some(choice) = control.choice(self.side)
        {
            self.retry = Instant::now() + RETRY;
            let (send, receive) = mpsc::channel();
            self.lookup = Some(receive);
            let _ = std::thread::Builder::new()
                .name("brazap-call-devices".into())
                .spawn(move || {
                    let _ = send.send(devices::chosen_audio(&choice).is_some());
                });
        }
    }
}

fn run(
    control: &Arc<Control>,
    input_tx: Sender<Vec<i16>>,
    output_rx: Receiver<Vec<i16>>,
    ready: tokio::sync::oneshot::Sender<()>,
) -> Result<()> {
    let mut microphone = Route::new(Side::Input, open_input);
    let mut speaker = Route::new(Side::Output, open_output);
    microphone.connect(control).context("Open microphone")?;
    speaker.connect(control).context("Open speaker")?;
    let _ = ready.send(());
    let frame_time = Duration::from_secs_f64(FRAME as f64 / RATE as f64);
    let mut frame = Vec::with_capacity(FRAME);
    let mut captured = Instant::now();
    let mut tone = 0;
    while !control.stop.load(Ordering::Acquire) {
        microphone.maintain(control);
        speaker.maintain(control);
        let mut peak = 0f32;
        if let Some(line) = &mut microphone.line {
            while let Some(sample) = line.ring.try_pop() {
                peak = peak.max(sample.abs());
                line.resampler.push(sample, |sample| {
                    frame.push(if control.muted.load(Ordering::Relaxed) {
                        0
                    } else {
                        (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
                    });
                    if frame.len() == FRAME {
                        let _ = input_tx
                            .try_send(std::mem::replace(&mut frame, Vec::with_capacity(FRAME)));
                    }
                });
            }
            captured = Instant::now();
        } else if captured.elapsed() >= frame_time {
            // Keep the outgoing stream alive while there is no microphone.
            captured += frame_time;
            frame.clear();
            let _ = input_tx.try_send(vec![0; FRAME]);
        }
        control.meters[Side::Input as usize].update(peak);

        let mut peak = 0f32;
        let mut play = |line: &mut Option<Output>, sample: f32| {
            peak = peak.max(sample.abs());
            if let Some(line) = line {
                let ring = &mut line.ring;
                line.resampler.push(sample, |sample| {
                    let _ = ring.try_push(sample);
                });
            }
        };
        while let Ok(frame) = output_rx.try_recv() {
            for sample in frame {
                play(&mut speaker.line, sample as f32 / i16::MAX as f32);
            }
        }
        if control.tone.swap(false, Ordering::AcqRel) {
            tone = TONE;
        }
        while tone > 0
            && speaker
                .line
                .as_ref()
                .is_some_and(|line| line.ring.occupied_len() < line.rate as usize / 10)
        {
            let at = (TONE - tone) as f32 / RATE as f32;
            let fade = (at * 40.0).min(tone as f32 / RATE as f32 * 40.0).min(1.0);
            play(
                &mut speaker.line,
                (at * 523.25 * std::f32::consts::TAU).sin() * 0.25 * fade,
            );
            tone -= 1;
        }
        control.meters[Side::Output as usize].update(peak);
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}
