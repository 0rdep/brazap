//! One player per open viewer. Originals stay in SQLite; the temporary playback
//! file belongs to the player and is removed when its decoder closes.

#[cfg(target_os = "linux")]
mod linux;
mod voice;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::Arc;

pub(crate) use voice::prepare as prepare_audio;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub(crate) struct Status {
    pub loading: bool,
    pub has_frame: bool,
    pub playing: bool,
    pub ended: bool,
    pub muted: bool,
    pub volume: f64,
    pub position: f64,
    pub duration: Option<f64>,
    pub error: Option<String>,
    pub rate: f64,
    pub dimensions: Option<[u32; 2]>,
}

#[cfg(target_os = "linux")]
pub(crate) use linux::Player;
#[cfg(target_os = "windows")]
pub(crate) use windows::Player;

static POSTER_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// A poster frame for an archived video WhatsApp sent without a thumbnail, as PNG bytes.
pub(crate) async fn poster(bytes: Vec<u8>) -> anyhow::Result<Option<Vec<u8>>> {
    let _permit = POSTER_SLOTS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        // Windows decodes every format it supports; the bundled H.264 decoder covers the
        // other platforms, and any video Windows cannot open.
        #[cfg(target_os = "windows")]
        match windows::poster(bytes.clone()) {
            Ok(png) => return Ok(Some(png)),
            Err(error) => log::debug!("Windows could not decode a video poster: {error:#}"),
        }
        match crate::media_convert::first_frame_png(&bytes, 360) {
            Ok(png) => Ok(Some(png)),
            Err(error) => {
                log::debug!("Could not decode a video poster: {error:#}");
                Ok(None)
            }
        }
    })
    .await?
}

/// The first frame of a local playback file. Playback can start while this is decoding.
pub(crate) async fn loaded_video_poster(
    file: Arc<tempfile::TempPath>,
) -> anyhow::Result<image::RgbaImage> {
    let _permit = POSTER_SLOTS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        const MAX_SIDE: u32 = 4096;
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            let frames = rune::Thumbnails::request(file.to_path_buf())
                .at(0.0)
                .max_size(MAX_SIDE)
                .start();
            frames.wait();
            if let Some(frame) = frames.frame(0)
                && let Some((width, height)) = frame.size()
                && let Some(image) =
                    image::RgbaImage::from_raw(width, height, frame.pixels().rgba())
            {
                return Ok(image);
            }
        }
        let source = std::fs::File::open(file.as_ref())?;
        let length = source.metadata()?.len();
        crate::media_convert::first_frame(std::io::BufReader::new(source), length, MAX_SIDE)
    })
    .await?
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub(crate) struct Player {
    clip: rune::Player,
    _file: Arc<tempfile::TempPath>,
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
impl Player {
    pub fn new(file: Arc<tempfile::TempPath>, waker: rune::Waker) -> Self {
        let clip = rune::Player::file(file.as_ref());
        clip.set_waker(waker);
        clip.set_muted(false);
        clip.play();
        Self { clip, _file: file }
    }

    pub fn new_audio(file: tempfile::TempPath, waker: rune::Waker) -> Self {
        let clip = rune::Player::audio(file.to_path_buf());
        clip.set_waker(waker);
        clip.play();
        Self {
            clip,
            _file: Arc::new(file),
        }
    }

    pub fn status(&self) -> Status {
        let state = self.clip.state();
        Status {
            loading: matches!(state, rune::PlayerState::Loading),
            has_frame: self.clip.presented_time().is_some(),
            playing: self.clip.is_playing(),
            ended: matches!(state, rune::PlayerState::Ended),
            muted: self.clip.muted(),
            volume: if self.clip.muted() { 0.0 } else { 1.0 },
            position: (self.clip.time() * 10.0).floor() / 10.0,
            duration: self.clip.duration(),
            error: match state {
                rune::PlayerState::Failed(error) => Some(error),
                _ => None,
            },
            rate: self.clip.rate() as f64,
            dimensions: self.clip.natural_size().map(|(w, h)| [w, h]),
        }
    }

    pub fn view(&self) -> rune::El {
        rune::el()
            .w_full()
            .h_full()
            .video(&self.clip, rune::SurfaceFit::Fit)
    }

    pub fn toggle(&self) {
        if self.clip.is_playing() {
            self.clip.pause();
        } else {
            self.clip.play();
        }
    }

    pub fn seek(&self, time: f64) {
        self.clip.seek(time);
    }
    pub fn set_rate(&self, rate: f64) {
        self.clip.set_rate(rate as f32);
    }

    pub fn toggle_mute(&self) {
        self.clip.set_muted(!self.clip.muted());
    }
}
