//! Only a desktop posts notifications. Native centers own the banners and
//! system sound. For a selected melody, request a silent banner and play it here.
use crate::settings::NotificationTone as Tone;
use anyhow::{Context, Result};
use cpal::{
    SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};

pub(crate) fn initialize(
    config: &crate::config::Config,
    activate: impl Fn(String, Option<String>) + Send + Sync + 'static,
) {
    if config.demo {
        return;
    }
    #[cfg(windows)]
    {
        // Windows routes toast clicks through a protocol activation.
        let _ = activate;
        crate::windows_integration::initialize(config);
    }
    #[cfg(not(windows))]
    {
        if let Err(error) = rune_notify::register(&rune_notify::Identity::new("brazap", "Brazap")) {
            log::warn!("Could not register desktop notifications: {error}");
        }
        rune_notify::on_click(move |click| {
            if let Some(chat) = click.get("chat")
                && let Ok(chat) = crate::notifications::chat_from_link(chat)
            {
                activate(chat, click.activation_token().map(str::to_owned));
            }
        });
        // Probe the Linux bus off the UI thread and ask for macOS authorization
        // before the first incoming call, when a permission dialog could hide it.
        rune_notify::request_permission(|status| {
            if !status.is_allowed() {
                log::warn!("Desktop notifications unavailable: {status:?}");
            }
        });
    }
}

// A queued toast or a permission check can complete after another device
// answers. Serialize it with mute and dismissal so a late callback stays quiet.
static CALL: Mutex<Option<(String, bool)>> = Mutex::new(None);

pub(crate) fn show(
    title: String,
    preview: String,
    chat: String,
    sound: Option<Tone>,
    call_id: Option<String>,
) {
    if let Some(id) = &call_id {
        *CALL.lock().unwrap_or_else(|e| e.into_inner()) = Some((id.clone(), sound.is_some()));
    }
    #[cfg(windows)]
    crate::windows_integration::notify(title, preview, chat, sound, call_id);
    #[cfg(not(windows))]
    rune_notify::permission(move |permission| {
        // Minimal Linux desktops may run no notification server. The sound is ours, so
        // it still plays; there is no server to play the system one.
        #[cfg(target_os = "linux")]
        if permission == rune_notify::Permission::Unavailable {
            log::warn!("No notification server is running; playing only the sound");
            let sound = sound.map(|tone| match tone {
                Tone::System => Tone::Chime,
                tone => tone,
            });
            let _ = deliver(sound, call_id, |_, _| Ok(()));
            return;
        }
        if !permission.is_allowed() {
            return;
        }
        let sound = sound.filter(|_| permission == rune_notify::Permission::Allowed);
        let result = deliver(sound, call_id, |system_sound, call| {
            let id = match call {
                Some(id) => format!("call-{id}"),
                None => format!("chat-{}", blake3::hash(chat.as_bytes())),
            };
            let notification = rune_notify::Notification::new(id, title)
                .body(preview)
                .info("chat", chat)
                .sound(system_sound);
            anyhow::ensure!(
                rune_notify::post(&notification),
                "Notification backend unavailable"
            );
            Ok(())
        });
        if let Err(error) = result {
            log::warn!("Could not post desktop notification: {error:#}");
        }
    });
}

pub(crate) fn deliver(
    mut sound: Option<Tone>,
    call_id: Option<String>,
    post: impl FnOnce(bool, Option<&str>) -> Result<()>,
) -> Result<()> {
    let _guard = if let Some(id) = &call_id {
        let current = CALL.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, audible)) = current.as_ref().filter(|(active, _)| active == id) else {
            return Ok(());
        };
        if !audible {
            sound = None;
        }
        Some(current)
    } else {
        None
    };
    post(sound == Some(Tone::System), call_id.as_deref())?;
    if let Some(tone) = sound {
        play(tone, call_id);
    }
    Ok(())
}

pub(crate) fn dismiss_call(id: &str) {
    let mut current = CALL.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|(active, _)| active == id) {
        *current = None;
    }
    silence(id);
    #[cfg(windows)]
    crate::windows_integration::dismiss_call(id);
    #[cfg(not(windows))]
    rune_notify::remove(&[&format!("call-{id}")]);
}

pub(crate) fn stop_ringing(id: &str) {
    let mut current = CALL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((active, audible)) = current.as_mut()
        && active == id
        && *audible
    {
        *audible = false;
        silence(id);
    }
}

pub(crate) fn preview_sound(tone: Tone) {
    play(tone, None);
}

enum Audio {
    Play(Tone, Option<String>),
    Stop(String),
}

static AUDIO: OnceLock<mpsc::Sender<Audio>> = OnceLock::new();

fn play(tone: Tone, call: Option<String>) {
    if matches!(tone, Tone::System | Tone::Silent) {
        return;
    }
    let sender = AUDIO.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        if let Err(error) = std::thread::Builder::new()
            .name("notification-audio".into())
            .spawn(move || audio_worker(receiver))
        {
            log::warn!("Could not start notification audio: {error}");
        }
        sender
    });
    let _ = sender.send(Audio::Play(tone, call));
}

fn silence(id: &str) {
    if let Some(sender) = AUDIO.get() {
        let _ = sender.send(Audio::Stop(id.to_owned()));
    }
}

/// Only one stream at a time. Short previews and message tones never interrupt
/// a call. Drop the stream promptly on pickup, including on another device.
fn audio_worker(receiver: mpsc::Receiver<Audio>) {
    procwatch::alloc::tag_thread("notification audio");
    let mut active: Option<(cpal::Stream, Option<String>, Instant)> = None;
    loop {
        let event = match &active {
            None => match receiver.recv() {
                Ok(event) => event,
                Err(_) => break,
            },
            Some((_, _, deadline)) => {
                match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(event) => event,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        active = None;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        };
        match event {
            Audio::Stop(id) => {
                if active
                    .as_ref()
                    .is_some_and(|(_, call, _)| call.as_ref() == Some(&id))
                {
                    active = None;
                }
            }
            Audio::Play(tone, call) => {
                if call.is_none() && matches!(active, Some((_, Some(_), _))) {
                    continue;
                }
                active = None;
                match stream(tone, call.is_some()) {
                    Ok(stream) => {
                        let duration = Duration::from_secs(if call.is_some() { 60 } else { 2 });
                        active = Some((stream, call, Instant::now() + duration));
                    }
                    Err(error) => log::warn!("Could not play notification tone: {error:#}"),
                }
            }
        }
    }
}

fn stream(tone: Tone, repeat: bool) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .context("No audio output")?;
    let format = device.default_output_config()?;
    let config = format.config();
    let samples = melody(tone, config.sample_rate);
    let stream = match format.sample_format() {
        SampleFormat::F32 => output::<f32>,
        SampleFormat::F64 => output::<f64>,
        SampleFormat::I8 => output::<i8>,
        SampleFormat::I16 => output::<i16>,
        SampleFormat::I32 => output::<i32>,
        SampleFormat::U8 => output::<u8>,
        SampleFormat::U16 => output::<u16>,
        SampleFormat::U32 => output::<u32>,
        _ => anyhow::bail!("Unsupported audio output format"),
    }(&device, config, samples, repeat)?;
    stream.play()?;
    Ok(stream)
}

fn output<T: SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    samples: Vec<f32>,
    repeat: bool,
) -> Result<cpal::Stream> {
    let channels = usize::from(config.channels);
    let interval = config.sample_rate as usize * 3;
    let mut cursor = 0;
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            for frame in data.chunks_exact_mut(channels) {
                frame.fill(T::from_sample(samples.get(cursor).copied().unwrap_or(0.0)));
                cursor += 1;
                if repeat && cursor == interval {
                    cursor = 0;
                }
            }
        },
        |error| log::warn!("Notification audio stopped: {error}"),
        None,
    )?)
}

/// Short notes (start, duration in ms, frequency in Hz), rendered once off
/// the audio thread. Soft attacks and a tapered decay avoid clicks.
fn melody(tone: Tone, rate: u32) -> Vec<f32> {
    let notes: &[(usize, usize, f32)] = match tone {
        Tone::System | Tone::Silent => &[],
        Tone::Chime => &[(0, 340, 783.99), (110, 440, 1174.66)],
        Tone::Pop => &[(0, 115, 523.25), (39, 145, 783.99)],
        Tone::Bell => &[(0, 780, 1046.5), (0, 410, 1568.0), (0, 190, 2093.0)],
        Tone::VoiceCall => &[
            (0, 270, 440.0),
            (0, 270, 480.0),
            (370, 270, 440.0),
            (370, 270, 480.0),
        ],
        Tone::VideoCall => &[
            (0, 340, 523.25),
            (120, 340, 659.25),
            (240, 340, 783.99),
            (360, 540, 1046.5),
        ],
    };
    let mut samples = Vec::new();
    for &(start, duration, frequency) in notes {
        let start = start * rate as usize / 1000;
        let len = duration * rate as usize / 1000;
        samples.resize(samples.len().max(start + len), 0.0);
        for (index, sample) in samples[start..start + len].iter_mut().enumerate() {
            let seconds = index as f32 / rate as f32;
            let attack = (seconds * 150.0).min(1.0);
            let decay = (1.0 - index as f32 / len as f32).powi(2);
            *sample += 0.18 * attack * decay * (std::f32::consts::TAU * frequency * seconds).sin();
        }
    }
    samples
}
