//! Native camera capture and H.264. Only the latest picture of each side is
//! retained, at the size it was sent; encoded queues are bounded and request an
//! IDR after backpressure.
use super::{
    DeviceStatus, PreviewFrame, VideoFlow,
    devices::{camera_turn, cameras},
};
use crate::settings::DeviceChoice;
use anyhow::{Context, Result, ensure};
use image::{RgbaImage, imageops};
use nokhwa::{
    Camera,
    pixel_format::RgbAFormat,
    utils::{
        CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
    },
};
use openh264::{
    Timestamp,
    decoder::Decoder,
    encoder::{
        BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
    },
    formats::{RgbaSliceU8, YUVBuffer, YUVSource},
};
use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use whatsapp_rust::{
    async_channel::{self, Receiver, Sender},
    voip::{TimedVideoFrame, VideoFrame, VideoSource},
};

const FPS: u32 = 30;
/// Black video only keeps the call's picture alive.
const BLACK_FPS: u32 = 15;
/// Encoded pictures waiting for the decoder. Every one is needed to decode the
/// next, so a short stall must not overflow this.
pub(crate) const QUEUE: usize = 64;
/// Sizes and bit rates to send at, from a struggling connection to a good one.
/// WhatsApp's own clients stay at or below 720p and about 2 Mbit/s.
const TIERS: [(u32, u32, u32); 3] = [
    (640, 360, 600_000),
    (960, 540, 1_200_000),
    (1280, 720, 2_000_000),
];
/// This many keyframe requests within the window mean pictures are being lost.
const TROUBLE: usize = 3;
const TROUBLE_WINDOW: Duration = Duration::from_secs(10);
/// Try a better picture after this long without trouble, waiting longer each
/// time it did not last.
const PATIENCE: Duration = Duration::from_secs(20);
const PATIENCE_LONGEST: Duration = Duration::from_secs(160);

/// Signaled whenever either side of a call has a new picture.
static NEW_PICTURE: tokio::sync::Notify = tokio::sync::Notify::const_new();
pub(crate) async fn new_picture() {
    NEW_PICTURE.notified().await;
}

/// Counts pictures over whole seconds.
#[derive(Default)]
struct Flow {
    shown: VideoFlow,
    since: Option<Instant>,
    count: u32,
}
impl Flow {
    fn add(&mut self, width: u32, height: u32) {
        let since = *self.since.get_or_insert_with(Instant::now);
        self.count += 1;
        (self.shown.width, self.shown.height) = (width, height);
        let elapsed = since.elapsed();
        if elapsed >= Duration::from_secs(1) {
            self.shown.fps = (self.count as f32 / elapsed.as_secs_f32()).round() as u32;
            self.since = Some(Instant::now());
            self.count = 0;
        }
    }
    fn read(&self) -> Option<VideoFlow> {
        let since = self.since?;
        Some(VideoFlow {
            // Nothing arrived for a while.
            fps: if since.elapsed() > Duration::from_secs(3) {
                0
            } else {
                self.shown.fps
            },
            ..self.shown
        })
    }
}

/// Chooses the size to send, stepping down when the peer keeps losing pictures
/// or this computer cannot keep up.
struct Quality {
    tier: usize,
    best: usize,
    since: Instant,
    patience: Duration,
    trouble: Vec<Instant>,
    /// Smoothed time to scale and encode one picture.
    work: f32,
}
impl Quality {
    fn new() -> Self {
        Self {
            tier: TIERS.len() - 1,
            best: TIERS.len() - 1,
            since: Instant::now(),
            patience: PATIENCE,
            trouble: Vec::new(),
            work: 0.0,
        }
    }
    fn choose(&mut self, tier: usize) {
        self.tier = tier;
        self.since = Instant::now();
        self.trouble.clear();
        self.work = 0.0;
    }
    /// Returns whether the size changed.
    fn update(&mut self, requests: u32, work: Duration) -> bool {
        self.work = if self.work == 0.0 {
            work.as_secs_f32()
        } else {
            self.work * 0.95 + work.as_secs_f32() * 0.05
        };
        // A new size starts with a keyframe the peer may still be asking for.
        if self.since.elapsed() < Duration::from_secs(3) {
            return false;
        }
        let now = Instant::now();
        self.trouble
            .extend(std::iter::repeat_n(now, requests as usize));
        self.trouble
            .retain(|at| now.duration_since(*at) < TROUBLE_WINDOW);
        if self.work > 0.8 / FPS as f32 && self.tier > 0 {
            self.best = self.tier - 1;
            self.choose(self.best);
            return true;
        }
        if self.trouble.len() >= TROUBLE && self.tier > 0 {
            self.patience = (self.patience * 2).min(PATIENCE_LONGEST);
            self.choose(self.tier - 1);
            return true;
        }
        if self.tier < self.best && self.trouble.is_empty() && self.since.elapsed() > self.patience
        {
            self.choose(self.tier + 1);
            return true;
        }
        false
    }
}
/// Look for a camera this often while sending black video, slowing down while
/// the ones found cannot be opened.
const SEARCH: Duration = Duration::from_secs(2);
const SEARCH_SLOWEST: Duration = Duration::from_secs(10);
#[derive(Default)]
struct Control {
    stop: AtomicBool,
    black: AtomicBool,
    capture_stop: AtomicBool,
    capture_done: AtomicBool,
    keyframe: AtomicBool,
    /// Keyframes the peer asked for since the encoder last looked.
    requests: AtomicU32,
    lost: AtomicBool,
    /// Granted by the system, possibly after the call started.
    allowed: AtomicBool,
    choice: Mutex<Option<DeviceChoice>>,
    choice_changed: AtomicBool,
    camera: Mutex<DeviceStatus>,
    error: Mutex<Option<String>>,
    local: Mutex<PreviewFrame>,
    remote: Mutex<PreviewFrame>,
    sent: Mutex<Flow>,
    received: Mutex<Flow>,
}
#[derive(Clone)]
pub(crate) struct Source {
    timed: Receiver<TimedVideoFrame>,
    legacy: Receiver<Vec<u8>>,
}
impl VideoSource for Source {
    fn frames(&self) -> Receiver<Vec<u8>> {
        self.legacy.clone()
    }
    fn timed_frames(&self) -> Option<Receiver<TimedVideoFrame>> {
        Some(self.timed.clone())
    }
    fn rtp_timestamp_stride(&self) -> u32 {
        90_000 / FPS
    }
}
pub(crate) struct Video {
    control: Arc<Control>,
    source: Source,
    sink: Sender<VideoFrame>,
}
impl Drop for Video {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        // Wakes the decoder, which waits for the next picture.
        self.sink.close();
    }
}
impl Video {
    pub async fn start(demo: bool, camera: Option<DeviceChoice>) -> Result<Self> {
        let control = Arc::new(Control {
            choice: Mutex::new(camera),
            ..Default::default()
        });
        let allowed = control.clone();
        if !demo {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let tx = Arc::new(Mutex::new(Some(tx)));
            let answered = control.clone();
            nokhwa::nokhwa_initialize(move |allowed| {
                answered.allowed.store(allowed, Ordering::Release);
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(allowed);
                }
            });
            if !matches!(
                tokio::time::timeout(Duration::from_secs(8), rx).await,
                Ok(Ok(true))
            ) {
                log::warn!("Camera permission unavailable; using black video");
            }
        }
        match Self::start_capture(control, demo).await {
            Err(error) if allowed.allowed.load(Ordering::Acquire) => {
                // A camera that hangs its driver must not prevent the call.
                log::warn!("Camera startup failed; using black video: {error:#}");
                Self::start_capture(Default::default(), demo).await
            }
            result => result,
        }
    }
    async fn start_capture(control: Arc<Control>, demo: bool) -> Result<Self> {
        let (source_tx, timed) = async_channel::bounded(2);
        let (_unused, legacy) = async_channel::bounded(1);
        let (sink, received) = async_channel::bounded(QUEUE);
        let (ready, wait) = tokio::sync::oneshot::channel();
        let device = Self {
            control: control.clone(),
            source: Source { timed, legacy },
            sink,
        };
        let capture = control.clone();
        let loopback = demo.then(|| device.sink.clone());
        std::thread::Builder::new()
            .name("brazap-call-camera".into())
            .spawn(move || {
                procwatch::alloc::tag_thread("call camera");
                let result = capture_frames(&capture, source_tx, ready, loopback);
                capture.capture_done.store(true, Ordering::Release);
                if let Err(e) = result {
                    log::warn!("Call camera failed: {e:#}");
                    *capture.error.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some("Could not encode the call video.".into());
                }
            })?;
        {
            let decode = control.clone();
            std::thread::Builder::new()
                .name("brazap-call-video".into())
                .spawn(move || {
                    procwatch::alloc::tag_thread("call video decoder");
                    if let Err(e) = decode_frames(&decode, received) {
                        log::warn!("Call video decoder failed: {e:#}");
                        *decode.error.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some("Could not decode the call video.".into());
                    }
                })?;
        }
        tokio::time::timeout(Duration::from_secs(12), wait)
            .await
            .context("Camera took too long to open")?
            .context("Could not open camera")??;
        Ok(device)
    }
    pub fn is_black(&self) -> bool {
        self.control.black.load(Ordering::Acquire)
    }
    /// Switches cameras while the call keeps sending.
    pub fn select(&self, camera: &Option<DeviceChoice>) {
        let mut choice = self
            .control
            .choice
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *choice != *camera {
            choice.clone_from(camera);
            self.control.choice_changed.store(true, Ordering::Release);
        }
    }
    pub fn status(&self) -> DeviceStatus {
        self.control
            .camera
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn source(&self) -> Source {
        self.source.clone()
    }
    pub fn sink(&self) -> Sender<VideoFrame> {
        self.sink.clone()
    }
    pub fn camera_stopped(&self) -> bool {
        self.control.capture_done.load(Ordering::Acquire)
    }
    pub fn stop_camera(&self) {
        self.control.capture_stop.store(true, Ordering::Release);
        *self.control.local.lock().unwrap_or_else(|e| e.into_inner()) = PreviewFrame::default();
    }
    /// Queues a peer picture without holding back the call.
    pub fn deliver(&self, frame: VideoFrame) {
        if self.sink.try_send(frame).is_err() {
            self.control.lost.store(true, Ordering::Relaxed);
        }
    }
    /// The size and rate of the pictures sent or received, once there are any.
    pub fn flow(&self, sent: bool) -> Option<VideoFlow> {
        let flow = if sent {
            &self.control.sent
        } else {
            &self.control.received
        };
        flow.lock().unwrap_or_else(|e| e.into_inner()).read()
    }
    /// The peer needs a picture it can start from.
    pub fn keyframe(&self) {
        self.control.requests.fetch_add(1, Ordering::Relaxed);
        self.control.keyframe.store(true, Ordering::Relaxed);
    }
    pub fn needs_keyframe(&self) -> bool {
        self.control.lost.swap(false, Ordering::Relaxed)
    }
    pub fn error(&self) -> Option<String> {
        self.control
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn preview(&self, local: bool, after: u64) -> Option<PreviewFrame> {
        let frame = if local {
            &self.control.local
        } else {
            &self.control.remote
        };
        let frame = frame.lock().unwrap_or_else(|e| e.into_inner());
        (frame.sequence > after).then(|| frame.clone())
    }
}

/// Shrinks a picture to fit the given bounds, never changing its proportions.
/// Sides stay even, as H.264 needs.
fn fit<'a>(
    frame: &'a RgbaImage,
    (width, height): (u32, u32),
    resizer: &mut fast_image_resize::Resizer,
) -> Result<Cow<'a, RgbaImage>> {
    use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions};
    let (w, h) = frame.dimensions();
    let scale = (f64::from(width) / f64::from(w)).min(f64::from(height) / f64::from(h));
    if scale >= 1.0 {
        return Ok(Cow::Borrowed(frame));
    }
    let side = |n: u32| ((f64::from(n) * scale / 2.0).round() as u32 * 2).max(2);
    let mut small = RgbaImage::new(side(w), side(h));
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
        .use_alpha(false);
    resizer.resize(frame, &mut small, &options)?;
    Ok(Cow::Owned(small))
}

fn show(frame: RgbaImage, target: &Mutex<PreviewFrame>) {
    static NEXT_FRAME: AtomicU64 = AtomicU64::new(1);
    let (width, height) = frame.dimensions();
    let frame = PreviewFrame {
        sequence: NEXT_FRAME.fetch_add(1, Ordering::Relaxed),
        width,
        height,
        rgba: frame.into_raw().into(),
    };
    *target.lock().unwrap_or_else(|e| e.into_inner()) = frame;
    NEW_PICTURE.notify_one();
}

/// AVFoundation delivers decoded frames: asking its video output for JPEG is an
/// invalid pixel format there and raises an Objective-C exception, which aborts
/// the process. macOS captures YUYV (`yuvs`), which nokhwa converts itself.
#[cfg(target_os = "macos")]
const CAPTURE_FORMAT: FrameFormat = FrameFormat::YUYV;
#[cfg(not(target_os = "macos"))]
const CAPTURE_FORMAT: FrameFormat = FrameFormat::MJPEG;

/// Stops and drops a camera. nokhwa's AVFoundation delegate holds an uncounted
/// pointer to the frame channel and releases it when a late frame finds the
/// receiver gone, so on macOS the device stays alive until in-flight frame
/// callbacks have drained.
fn release_camera(camera: Camera) {
    let _turn = camera_turn();
    close_camera(camera);
}
fn close_camera(mut camera: Camera) {
    let _ = camera.stop_stream();
    #[cfg(target_os = "macos")]
    std::thread::sleep(Duration::from_millis(500));
    drop(camera);
}

fn open_camera(index: &CameraIndex) -> Result<Camera> {
    let _turn = camera_turn();
    let format = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Closest(
        CameraFormat::new(Resolution::new(1280, 720), CAPTURE_FORMAT, FPS),
    ));
    let mut camera = Camera::new(index.clone(), format).or_else(|_| {
        Camera::new(
            index.clone(),
            RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
        )
    })?;
    let mut formats = camera.compatible_camera_formats()?;
    formats.retain(|f| {
        f.width() <= 1280
            && f.height() <= 720
            && f.frame_rate() >= 15
            && f.frame_rate() <= FPS
            && (cfg!(not(target_os = "macos")) || f.format() == FrameFormat::YUYV)
    });
    formats.sort_by_key(|f| {
        // Smooth motion first: many webcams offer 720p at 30 only as MJPEG.
        (
            f.frame_rate() < 24,
            f.width().abs_diff(1280) + f.height().abs_diff(720),
            f.frame_rate().abs_diff(FPS),
            f.format() != CAPTURE_FORMAT,
        )
    });
    ensure!(
        !formats.is_empty(),
        "No supported camera format at 720p or below"
    );
    if let Some(format) = formats.first() {
        camera.set_camera_requset(RequestedFormat::new::<RgbAFormat>(
            RequestedFormatType::Exact(*format),
        ))?;
    }
    if let Err(error) = camera.open_stream() {
        close_camera(camera);
        return Err(error.into());
    }
    Ok(camera)
}

fn camera_frame(
    camera: &mut Camera,
    resizer: &mut fast_image_resize::Resizer,
) -> Result<RgbaImage> {
    let frame = camera.frame()?;
    let resolution = frame.resolution();
    ensure!(
        resolution.width() <= 4096 && resolution.height() <= 2160,
        "Camera resolution exceeds call limit"
    );
    let mut picture = frame.decode_image::<RgbAFormat>()?;
    if picture.width() > 1280 || picture.height() > 720 {
        picture = fit(&picture, (1280, 720), resizer)?.into_owned();
    }
    let (w, h) = (picture.width() & !1, picture.height() & !1);
    ensure!(w >= 2 && h >= 2, "Camera returned an empty frame");
    if picture.dimensions() != (w, h) {
        picture = imageops::crop_imm(&picture, 0, 0, w, h).to_image();
    }
    Ok(picture)
}

/// `BRAZAP_DEMO_VIDEO=1280x720@30` replaces a demo's black video with a moving
/// picture, to check motion and proportions without a camera.
struct DemoVideo {
    size: (u32, u32),
    fps: u32,
    next: Instant,
    step: u32,
}
impl DemoVideo {
    fn new() -> Option<Self> {
        let value = std::env::var("BRAZAP_DEMO_VIDEO").ok()?;
        let (size, fps) = value.split_once('@')?;
        let (width, height) = size.split_once('x')?;
        let side = |n: &str| Some(n.parse::<u32>().ok()?.clamp(64, 1280) & !1);
        Some(Self {
            size: (side(width)?, side(height)?),
            fps: fps.parse::<u32>().ok()?.clamp(1, 60),
            next: Instant::now(),
            step: 0,
        })
    }
    fn frame(&mut self) -> RgbaImage {
        if let Some(wait) = self.next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        self.next = self.next.max(Instant::now() - Duration::from_millis(100))
            + Duration::from_secs(1) / self.fps;
        self.step += 1;
        let (width, height) = self.size;
        // Bright sky above dark ground, with a square tile moving across.
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        let left = self.step * 4 % width;
        for y in 0..height {
            let base = if y < height / 2 {
                [70, 150, 230, 255]
            } else {
                [40, 90, 50, 255]
            };
            let start = pixels.len();
            pixels.extend(base.repeat(width as usize));
            if (height / 3..height / 3 + 100).contains(&y) {
                let from = start + left as usize * 4;
                let to = start + (left + 100).min(width) as usize * 4;
                pixels[from..to].fill(255);
            }
        }
        RgbaImage::from_raw(width, height, pixels).expect("sized buffer")
    }
}

fn encoder((_, _, bitrate): (u32, u32, u32)) -> Result<Encoder> {
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(bitrate))
        .max_frame_rate(FrameRate::from_hz(FPS as f32))
        .profile(Profile::Baseline)
        .rate_control_mode(RateControlMode::Bitrate)
        .intra_frame_period(IntraFramePeriod::from_num_frames(FPS * 3))
        .num_threads(1);
    Ok(Encoder::with_api_config(
        openh264::OpenH264API::from_source(),
        config,
    )?)
}

/// Finds and opens the camera to use. Listing runs on its own thread, so a slow
/// driver never holds back the video being sent.
struct Finder {
    listing: Option<mpsc::Receiver<Vec<(DeviceChoice, CameraIndex)>>>,
    next: Instant,
    delay: Duration,
    current: Option<String>,
}
impl Finder {
    fn new() -> Self {
        Self {
            listing: None,
            next: Instant::now(),
            delay: SEARCH,
            current: None,
        }
    }

    fn list(&mut self) -> Option<Vec<(DeviceChoice, CameraIndex)>> {
        if let Some(listing) = &self.listing {
            match listing.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return None,
                result => {
                    self.listing = None;
                    self.next = Instant::now() + self.delay;
                    return result.ok();
                }
            }
        }
        if Instant::now() >= self.next {
            let (send, receive) = mpsc::channel();
            self.listing = Some(receive);
            let _ = std::thread::Builder::new()
                .name("brazap-call-devices".into())
                .spawn(move || match cameras() {
                    Ok(found) => {
                        let _ = send.send(found);
                    }
                    Err(error) => log::debug!("Could not list cameras: {error:#}"),
                });
        }
        None
    }

    /// Opens the chosen camera, or the first that works while it is missing.
    /// With no choice, a working camera is kept when others are plugged in.
    /// Returns whether the picture source changed.
    fn update(&mut self, control: &Control, camera: &mut Option<Camera>) -> bool {
        if !control.allowed.load(Ordering::Acquire) {
            return false;
        }
        let changed = control.choice_changed.swap(false, Ordering::AcqRel);
        let choice = control
            .choice
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if changed {
            self.next = Instant::now();
            self.delay = SEARCH;
            if choice.is_none() {
                // Back to the default: reconsider the first camera.
                self.current = None;
            }
        }
        let settled = camera.is_some()
            && self.current.is_some()
            && choice
                .as_ref()
                .is_none_or(|c| self.current.as_ref() == Some(&c.id));
        if settled {
            return false;
        }
        let Some(found) = self.list() else {
            return false;
        };
        self.adopt(control, camera, choice.as_ref(), found)
    }

    fn adopt(
        &mut self,
        control: &Control,
        camera: &mut Option<Camera>,
        choice: Option<&DeviceChoice>,
        mut found: Vec<(DeviceChoice, CameraIndex)>,
    ) -> bool {
        let chosen = choice.is_some_and(|c| found.iter().any(|(d, _)| d.id == c.id));
        if let Some(choice) = choice.filter(|_| chosen) {
            found.retain(|(device, _)| device.id == choice.id);
        } else if camera.is_some() && self.current.is_some() {
            // The chosen camera is still missing: keep the replacement.
            control
                .camera
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .fallback = choice.is_some();
            return false;
        }
        if found.is_empty() {
            return false;
        }
        let mut released = false;
        for (device, index) in found {
            if let Some(old) = camera.take() {
                release_camera(old);
                released = true;
            }
            match open_camera(&index) {
                Ok(opened) => {
                    log::info!("Call camera opened");
                    *camera = Some(opened);
                    self.delay = SEARCH;
                    self.current = Some(device.id);
                    *control.camera.lock().unwrap_or_else(|e| e.into_inner()) = DeviceStatus {
                        name: device.name,
                        fallback: choice.is_some() && !chosen,
                        ..Default::default()
                    };
                    control.black.store(false, Ordering::Release);
                    return true;
                }
                Err(error) if self.delay == SEARCH => {
                    log::warn!("Camera unavailable; using black video: {error:#}");
                }
                Err(error) => log::debug!("Camera still unavailable: {error:#}"),
            }
        }
        self.delay = (self.delay * 2).min(SEARCH_SLOWEST);
        self.next = Instant::now() + self.delay;
        self.lost(control);
        released
    }

    fn lost(&mut self, control: &Control) {
        self.current = None;
        *control.local.lock().unwrap_or_else(|e| e.into_inner()) = PreviewFrame::default();
        *control.camera.lock().unwrap_or_else(|e| e.into_inner()) = DeviceStatus {
            missing: true,
            ..Default::default()
        };
        control.black.store(true, Ordering::Release);
    }
}

fn capture_frames(
    control: &Control,
    send: Sender<TimedVideoFrame>,
    ready: tokio::sync::oneshot::Sender<Result<()>>,
    loopback: Option<Sender<VideoFrame>>,
) -> Result<()> {
    let mut finder = Finder::new();
    let mut camera = None;
    finder.lost(control);
    if control.allowed.load(Ordering::Acquire) {
        // Start with the camera when there is one, instead of a black flash.
        let choice = control
            .choice
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match cameras() {
            Ok(found) => {
                finder.adopt(control, &mut camera, choice.as_ref(), found);
            }
            Err(error) => log::warn!("Could not list cameras: {error:#}"),
        }
    }
    let black = RgbaImage::from_pixel(640, 360, image::Rgba([0, 0, 0, 255]));
    let mut quality = Quality::new();
    let mut encoder = encoder(TIERS[quality.tier])?;
    let mut resizer = fast_image_resize::Resizer::new();
    let mut ready = Some(ready);
    let mut demo_video = loopback.as_ref().and_then(|_| DemoVideo::new());
    let started = Instant::now();
    let mut yuv = YUVBuffer::new(640, 360);
    while !control.stop.load(Ordering::Acquire) && !control.capture_stop.load(Ordering::Acquire) {
        let frame_start = Instant::now();
        if finder.update(control, &mut camera) {
            control.keyframe.store(true, Ordering::Relaxed);
        }
        let actual = if let Some(demo) = &mut demo_video {
            Some(demo.frame())
        } else if let Some(device) = camera.as_mut() {
            match camera_frame(device, &mut resizer) {
                Ok(frame) => Some(frame),
                Err(error) => {
                    log::warn!("Camera capture stopped; using black video: {error:#}");
                    if let Some(device) = camera.take() {
                        release_camera(device);
                    }
                    finder.lost(control);
                    encoder.force_intra_frame();
                    None
                }
            }
        } else {
            None
        };
        let working = Instant::now();
        let elapsed = started.elapsed();
        {
            let (width, height, _) = TIERS[quality.tier];
            let picture = fit(
                actual.as_ref().unwrap_or(&black),
                (width, height),
                &mut resizer,
            )?;
            let (w, h) = picture.dimensions();
            let size = (w as usize, h as usize);
            if yuv.dimensions() != size {
                yuv = YUVBuffer::new(size.0, size.1);
            }
            yuv.read_rgba8(RgbaSliceU8::new(picture.as_raw(), size));
            if control.keyframe.swap(false, Ordering::Relaxed) {
                encoder.force_intra_frame();
            }
            let bytes = encoder
                .encode_at(&yuv, Timestamp::from_millis(elapsed.as_millis() as u64))?
                .to_vec();
            if !bytes.is_empty() {
                let timestamp = (elapsed.as_micros().saturating_mul(90_000) / 1_000_000) as u32;
                let dropped = if let Some(loopback) = &loopback {
                    loopback
                        .try_send(
                            VideoFrame::builder()
                                .data(bytes)
                                .keyframe(true)
                                .orientation(0)
                                .timestamp(timestamp)
                                .generation(0)
                                .build(),
                        )
                        .is_err()
                } else {
                    let frame = TimedVideoFrame::builder()
                        .data(bytes)
                        .timestamp(timestamp)
                        .captured_at(whatsapp_rust::wacore::time::Instant::now())
                        .build();
                    send.try_send(frame).is_err()
                };
                if dropped {
                    control.keyframe.store(true, Ordering::Relaxed);
                } else {
                    let mut sent = control.sent.lock().unwrap_or_else(|e| e.into_inner());
                    sent.add(w, h);
                }
            }
        }
        let requests = control.requests.swap(0, Ordering::Relaxed);
        let live = actual.is_some();
        if live && quality.update(requests, working.elapsed()) {
            let tier = TIERS[quality.tier];
            log::warn!("Call video now sent at up to {}x{}", tier.0, tier.1);
            encoder = self::encoder(tier)?;
        }
        if let Some(picture) = actual {
            show(picture, &control.local);
        } else if control
            .local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sequence
            == 0
        {
            show(black.clone(), &control.local);
        }
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        // A camera sets its own pace: waiting here as well would miss pictures.
        if !live
            && let Some(delay) = Duration::from_secs_f64(1.0 / f64::from(BLACK_FPS))
                .checked_sub(frame_start.elapsed())
        {
            std::thread::sleep(delay);
        }
    }
    if let Some(camera) = camera {
        release_camera(camera);
    }
    Ok(())
}

/// Undoes the rotation a phone stamps on its frames. The bits count quarter
/// turns counterclockwise: WhatsApp writes `Rotate90` as 3 and `Rotate270` as 1
/// (`VideoOrientation` in whatsapp-rust's `voip_control/ports.rs`).
fn upright(frame: RgbaImage, orientation: u8) -> RgbaImage {
    match orientation & 3 {
        1 => imageops::rotate270(&frame),
        2 => imageops::rotate180(&frame),
        3 => imageops::rotate90(&frame),
        _ => frame,
    }
}

fn decode_frames(control: &Control, receive: Receiver<VideoFrame>) -> Result<()> {
    let mut decoder = Decoder::new()?;
    let mut last_shown = Instant::now() - Duration::from_secs(1);
    let mut orientation = None;
    let started = Instant::now();
    let (mut pictures, mut shown, mut broken) = (0u32, 0u32, 0u32);
    while let Ok(frame) = receive.recv_blocking() {
        if control.stop.load(Ordering::Acquire) {
            break;
        }
        if frame.data.len() > 4 * 1024 * 1024 {
            control.lost.store(true, Ordering::Relaxed);
            continue;
        }
        let decoded = match decoder.decode(&frame.data) {
            Ok(Some(frame)) => frame,
            Ok(None) => continue,
            Err(_) => {
                broken += 1;
                control.lost.store(true, Ordering::Relaxed);
                continue;
            }
        };
        let (w, h) = decoded.dimensions();
        ensure!(
            w <= 4096 && h <= 4096 && w > 0 && h > 0,
            "Peer video exceeds call limit"
        );
        pictures += 1;
        {
            let mut received = control.received.lock().unwrap_or_else(|e| e.into_inner());
            if frame.orientation & 1 == 1 {
                received.add(h as u32, w as u32);
            } else {
                received.add(w as u32, h as u32);
            }
        }
        // Behind after a stall: decode everything, but only draw now and then
        // until the newest picture.
        if !receive.is_empty() && last_shown.elapsed() < Duration::from_millis(50) {
            continue;
        }
        let mut rgba = vec![0; decoded.rgba8_len()];
        decoded.write_rgba8(&mut rgba);
        let picture = RgbaImage::from_raw(w as u32, h as u32, rgba)
            .context("Invalid call video dimensions")?;
        if orientation != Some((frame.orientation, w, h)) {
            // Kept in the log at the default level: rotation reports need it.
            log::warn!(
                "Peer video: {w}x{h}, orientation {} (keyframe {})",
                frame.orientation,
                frame.keyframe
            );
            orientation = Some((frame.orientation, w, h));
        }
        show(upright(picture, frame.orientation), &control.remote);
        shown += 1;
        last_shown = Instant::now();
    }
    if pictures > 0 {
        log::warn!(
            "Peer video ended: {pictures} pictures in {} s, {shown} shown, {broken} broken",
            started.elapsed().as_secs()
        );
    }
    Ok(())
}
