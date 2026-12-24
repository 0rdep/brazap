//! Native camera capture and H.264. Only the latest small preview is retained;
//! encoded queues are bounded and request an IDR after backpressure.
use super::{
    DeviceStatus, PreviewFrame,
    devices::{camera_turn, cameras},
};
use crate::settings::DeviceChoice;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{RgbImage, imageops};
use nokhwa::{
    Camera,
    pixel_format::RgbFormat,
    utils::{
        CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
    },
};
use openh264::{
    decoder::Decoder,
    encoder::{
        BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
    },
    formats::{RgbSliceU8, YUVBuffer, YUVSource},
};
use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use whatsapp_rust::{
    async_channel::{self, Receiver, Sender},
    voip::{TimedVideoFrame, VideoFrame, VideoSource},
};

const FPS: u32 = 15;
/// Previews keep the picture's own shape within this many pixels per side.
const PREVIEW: u32 = 960;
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
    lost: AtomicBool,
    /// Granted by the system, possibly after the call started.
    allowed: AtomicBool,
    choice: Mutex<Option<DeviceChoice>>,
    choice_changed: AtomicBool,
    camera: Mutex<DeviceStatus>,
    error: Mutex<Option<String>>,
    local: Mutex<PreviewFrame>,
    remote: Mutex<PreviewFrame>,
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
        let (sink, received) = async_channel::bounded(2);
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
    pub fn keyframe(&self) {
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
fn fit(frame: &RgbImage, width: u32, height: u32) -> Cow<'_, RgbImage> {
    let (w, h) = frame.dimensions();
    let scale = (f64::from(width) / f64::from(w)).min(f64::from(height) / f64::from(h));
    if scale >= 1.0 {
        return Cow::Borrowed(frame);
    }
    let side = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
    Cow::Owned(imageops::thumbnail(frame, side(w), side(h)))
}

fn preview(frame: &RgbImage, target: &Mutex<PreviewFrame>) -> Result<()> {
    let small = fit(frame, PREVIEW, PREVIEW);
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 75).encode(
        small.as_raw(),
        small.width(),
        small.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    let mut target = target.lock().unwrap_or_else(|e| e.into_inner());
    static NEXT_FRAME: AtomicU64 = AtomicU64::new(1);
    target.sequence = NEXT_FRAME.fetch_add(1, Ordering::Relaxed);
    target.jpeg = STANDARD.encode(bytes);
    Ok(())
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
    let format = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(
        CameraFormat::new(Resolution::new(640, 480), CAPTURE_FORMAT, 30),
    ));
    let mut camera = Camera::new(index.clone(), format).or_else(|_| {
        Camera::new(
            index.clone(),
            RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
        )
    })?;
    let mut formats = camera.compatible_camera_formats()?;
    formats.retain(|f| {
        f.width() <= 1280
            && f.height() <= 720
            && f.frame_rate() >= FPS
            && f.frame_rate() <= 30
            && (cfg!(not(target_os = "macos")) || f.format() == FrameFormat::YUYV)
    });
    formats.sort_by_key(|f| {
        (
            f.width().abs_diff(640) + f.height().abs_diff(480),
            f.frame_rate().abs_diff(30),
        )
    });
    ensure!(
        !formats.is_empty(),
        "No supported camera format at 720p or below"
    );
    if let Some(format) = formats.first() {
        camera.set_camera_requset(RequestedFormat::new::<RgbFormat>(
            RequestedFormatType::Exact(*format),
        ))?;
    }
    if let Err(error) = camera.open_stream() {
        close_camera(camera);
        return Err(error.into());
    }
    Ok(camera)
}

fn camera_frame(camera: &mut Camera) -> Result<RgbImage> {
    let frame = camera.frame()?;
    let resolution = frame.resolution();
    ensure!(
        resolution.width() <= 4096 && resolution.height() <= 2160,
        "Camera resolution exceeds call limit"
    );
    let mut rgb = frame.decode_image::<RgbFormat>()?;
    if rgb.width() > 1280 || rgb.height() > 720 {
        rgb = fit(&rgb, 1280, 720).into_owned();
    }
    let (w, h) = (rgb.width() & !1, rgb.height() & !1);
    ensure!(w >= 2 && h >= 2, "Camera returned an empty frame");
    if rgb.dimensions() != (w, h) {
        rgb = imageops::crop_imm(&rgb, 0, 0, w, h).to_image();
    }
    Ok(rgb)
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
    let black = RgbImage::new(640, 360);
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(700_000))
        .max_frame_rate(FrameRate::from_hz(FPS as f32))
        .profile(Profile::Baseline)
        .rate_control_mode(RateControlMode::Bitrate)
        .intra_frame_period(IntraFramePeriod::from_num_frames(FPS * 3))
        .num_threads(1);
    let mut encoder = Encoder::with_api_config(openh264::OpenH264API::from_source(), config)?;
    let mut ready = Some(ready);
    let started = Instant::now();
    let mut last_preview = Instant::now() - Duration::from_secs(1);
    let mut yuv = None;
    while !control.stop.load(Ordering::Acquire) && !control.capture_stop.load(Ordering::Acquire) {
        let frame_start = Instant::now();
        if finder.update(control, &mut camera) {
            control.keyframe.store(true, Ordering::Relaxed);
        }
        let actual = if let Some(device) = camera.as_mut() {
            match camera_frame(device) {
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
        let rgb = actual.as_ref().unwrap_or(&black);
        let (w, h) = rgb.dimensions();
        if last_preview.elapsed() >= Duration::from_millis(100)
            && (actual.is_some()
                || control
                    .local
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .sequence
                    == 0)
        {
            preview(rgb, &control.local)?;
            last_preview = Instant::now();
        }
        {
            let yuv = yuv.get_or_insert_with(|| YUVBuffer::new(w as usize, h as usize));
            if yuv.dimensions() != (w as usize, h as usize) {
                *yuv = YUVBuffer::new(w as usize, h as usize);
            }
            yuv.read_rgb8(RgbSliceU8::new(rgb.as_raw(), (w as usize, h as usize)));
            if control.keyframe.swap(false, Ordering::Relaxed) {
                encoder.force_intra_frame();
            }
            let bytes = encoder.encode(yuv)?.to_vec();
            if !bytes.is_empty() {
                let timestamp =
                    (started.elapsed().as_micros().saturating_mul(90_000) / 1_000_000) as u32;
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
                }
            }
        }
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        if let Some(delay) =
            Duration::from_secs_f64(1.0 / FPS as f64).checked_sub(frame_start.elapsed())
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
fn upright(frame: RgbImage, orientation: u8) -> RgbImage {
    match orientation & 3 {
        1 => imageops::rotate270(&frame),
        2 => imageops::rotate180(&frame),
        3 => imageops::rotate90(&frame),
        _ => frame,
    }
}

fn decode_frames(control: &Control, receive: Receiver<VideoFrame>) -> Result<()> {
    let mut decoder = Decoder::new()?;
    let mut last_preview = Instant::now() - Duration::from_secs(1);
    let mut orientation = None;
    while !control.stop.load(Ordering::Acquire) {
        let frame = match receive.try_recv() {
            Ok(f) => f,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
        };
        if frame.data.len() > 4 * 1024 * 1024 {
            control.lost.store(true, Ordering::Relaxed);
            continue;
        }
        let decoded = match decoder.decode(&frame.data) {
            Ok(Some(frame)) => frame,
            Ok(None) => continue,
            Err(_) => {
                control.lost.store(true, Ordering::Relaxed);
                continue;
            }
        };
        if last_preview.elapsed() < Duration::from_millis(100) {
            continue;
        }
        let (w, h) = decoded.dimensions();
        ensure!(
            w <= 4096 && h <= 2160 && w > 0 && h > 0,
            "Peer video exceeds call limit"
        );
        let mut rgb = vec![0; decoded.rgb8_len()];
        decoded.write_rgb8(&mut rgb);
        let rgb =
            RgbImage::from_raw(w as u32, h as u32, rgb).context("Invalid call video dimensions")?;
        if orientation != Some((frame.orientation, w, h)) {
            // Kept in the log at the default level: rotation reports need it.
            log::warn!(
                "Peer video: {w}x{h}, orientation {} (keyframe {})",
                frame.orientation,
                frame.keyframe
            );
            orientation = Some((frame.orientation, w, h));
        }
        preview(&upright(rgb, frame.orientation), &control.remote)?;
        last_preview = Instant::now();
    }
    Ok(())
}
