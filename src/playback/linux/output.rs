//! The speaker. Its callback only moves samples out of a bounded, lock-free ring
//! and records when they will be heard, which is the clock pictures follow.
use anyhow::{Context, Result, bail};
use cpal::{
    ErrorKind, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Volume shared with the callback, kept across reopened devices.
pub(super) struct Gain(AtomicU32);
impl Gain {
    pub fn new() -> Self {
        Self(AtomicU32::new(1f32.to_bits()))
    }
    pub fn set(&self, gain: f32) {
        self.0.store(gain.to_bits(), Ordering::Relaxed);
    }
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

struct Clock {
    epoch: Instant,
    /// Frames taken from the ring before the latest callback, and after it.
    before: AtomicU64,
    after: AtomicU64,
    /// Microseconds after `epoch` when the latest callback's first frame is heard.
    heard_at: AtomicU64,
    failed: AtomicBool,
}

pub(super) struct Output {
    stream: cpal::Stream,
    ring: HeapProd<[f32; 2]>,
    clock: Arc<Clock>,
    pushed: u64,
    pub rate: u32,
}

impl Output {
    pub fn open(gain: Arc<Gain>) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("No audio output is available")?;
        let supported = device.default_output_config()?;
        let config = supported.config();
        let rate = config.sample_rate;
        let (ring, samples) = HeapRb::new(rate as usize / 4).split();
        let clock = Arc::new(Clock {
            epoch: Instant::now(),
            before: AtomicU64::new(0),
            after: AtomicU64::new(0),
            heard_at: AtomicU64::new(0),
            failed: AtomicBool::new(false),
        });
        let build = match supported.sample_format() {
            SampleFormat::I8 => stream::<i8>,
            SampleFormat::I16 => stream::<i16>,
            SampleFormat::I32 => stream::<i32>,
            SampleFormat::U8 => stream::<u8>,
            SampleFormat::U16 => stream::<u16>,
            SampleFormat::U32 => stream::<u32>,
            SampleFormat::F32 => stream::<f32>,
            SampleFormat::F64 => stream::<f64>,
            _ => bail!("Unsupported speaker sample format"),
        };
        Ok(Self {
            stream: build(&device, config, samples, gain, clock.clone())?,
            ring,
            clock,
            pushed: 0,
            rate,
        })
    }

    pub fn play(&self) -> Result<()> {
        Ok(self.stream.play()?)
    }

    /// Queues what fits and returns how many frames that was.
    pub fn push(&mut self, frames: &[[f32; 2]]) -> usize {
        let taken = self.ring.push_slice(frames);
        self.pushed += taken as u64;
        taken
    }

    /// Seconds of queued sound that have been heard.
    pub fn heard(&self) -> f64 {
        let after = self.clock.after.load(Ordering::Acquire);
        let before = self.clock.before.load(Ordering::Relaxed);
        let at = self.clock.heard_at.load(Ordering::Relaxed) as f64 / 1e6;
        let since = self.clock.epoch.elapsed().as_secs_f64() - at;
        let rate = f64::from(self.rate);
        (before as f64 / rate + since).clamp(0.0, after as f64 / rate)
    }

    /// Everything queued so far has been heard.
    pub fn drained(&self) -> bool {
        self.clock.after.load(Ordering::Acquire) == self.pushed
            && self.heard() >= self.pushed as f64 / f64::from(self.rate)
    }

    pub fn failed(&self) -> bool {
        self.clock.failed.load(Ordering::Relaxed)
    }
}

fn stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut ring: HeapCons<[f32; 2]>,
    gain: Arc<Gain>,
    clock: Arc<Clock>,
) -> Result<cpal::Stream>
where
    T: SizedSample + cpal::FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let errors = clock.clone();
    let mut level = gain.get();
    let mut played = 0u64;
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            // Silence after the last sample must not postpone when it was heard.
            if !ring.is_empty() {
                let time = info.timestamp();
                let latency = time
                    .playback
                    .duration_since(time.callback)
                    .min(Duration::from_millis(500));
                let heard_at = clock.epoch.elapsed() + latency;
                clock.before.store(played, Ordering::Relaxed);
                clock
                    .heard_at
                    .store(heard_at.as_micros() as u64, Ordering::Relaxed);
            }
            let target = gain.get();
            for frame in data.chunks_exact_mut(channels) {
                // Glide to a new volume, so changing it does not click.
                level += (target - level) * 0.005;
                let [left, right] = match ring.try_pop() {
                    Some(frame) => {
                        played += 1;
                        frame.map(|sample| (sample * level).clamp(-1.0, 1.0))
                    }
                    None => [0.0; 2],
                };
                if channels == 1 {
                    frame[0] = T::from_sample((left + right) / 2.0);
                } else {
                    frame.fill(T::from_sample(0.0));
                    frame[0] = T::from_sample(left);
                    frame[1] = T::from_sample(right);
                }
            }
            clock.after.store(played, Ordering::Release);
        },
        move |error: cpal::Error| {
            if !matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
            ) {
                errors.failed.store(true, Ordering::Relaxed);
            }
        },
        None,
    )?)
}
