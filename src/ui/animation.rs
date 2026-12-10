//! Animated WebP stickers share one sleeping decoder worker and reuse pixel slots.
use libwebp_sys::{
    WebPAnimDecoder, WebPAnimDecoderDelete, WebPAnimDecoderGetInfo, WebPAnimDecoderGetNext,
    WebPAnimDecoderHasMoreFrames, WebPAnimDecoderNew, WebPAnimDecoderReset, WebPAnimInfo, WebPData,
    WebPGetInfo,
};
use rune::Pixels;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ptr::{self, NonNull},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MAX_ITEMS: usize = 32;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const DISPLAY_SIDE: u32 = 512;
#[derive(Default)]
struct Stats {
    frames: AtomicU64,
    active: AtomicUsize,
    bytes: AtomicUsize,
}
static STATS: OnceLock<Arc<Stats>> = OnceLock::new();
pub(super) fn report() -> Value {
    let Some(stats) = STATS.get() else {
        return json!({});
    };
    json!({
        "frames": stats.frames.load(Ordering::Relaxed),
        "active": stats.active.load(Ordering::Relaxed),
        "estimated_bytes": stats.bytes.load(Ordering::Relaxed)
    })
}

// VP8X bit 1 is the animation flag (image-webp's extended-header parser).
pub(super) fn is_animated(bytes: &[u8]) -> bool {
    crate::assets::animated_webp(bytes)
}
enum Command {
    Load(String, Arc<[u8]>, Pixels, (u32, u32)),
    Active(Vec<String>),
    Remove(String),
    /// Show the animation from its first frame again.
    Restart(String),
    Stop,
}
struct Handle {
    pixels: Pixels,
    retained_bytes: usize,
}
pub(super) struct Player {
    tx: mpsc::Sender<Command>,
    handles: HashMap<String, Handle>,
    order: VecDeque<String>,
    active: Vec<String>,
}
impl Default for Player {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let stats = STATS.get_or_init(|| Arc::new(Stats::default())).clone();
        std::thread::Builder::new()
            .name("brazap-stickers".into())
            .stack_size(512 * 1024)
            .spawn(move || worker(rx, stats))
            .expect("Sticker decoder worker");
        Self {
            tx,
            handles: HashMap::new(),
            order: VecDeque::new(),
            active: Vec::new(),
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
    }
}
impl Player {
    /// Plays `key` from its first frame, as a sticker's sound starts over.
    pub(super) fn restart(&self, key: &str) {
        if self.handles.contains_key(key) {
            let _ = self.tx.send(Command::Restart(key.to_owned()));
        }
    }
    pub(super) fn contains(&self, key: &str) -> bool {
        self.handles.contains_key(key)
    }
    pub(super) fn pixels(&self, key: &str) -> Option<&Pixels> {
        self.handles.get(key).map(|h| &h.pixels)
    }
    pub(super) fn load(&mut self, key: String, bytes: Arc<[u8]>) -> bool {
        if self.contains(&key) {
            return true;
        }
        if bytes.len() > 8 * 1024 * 1024 || !is_animated(&bytes) {
            return false;
        }
        let (mut w, mut h) = (0, 0);
        // SAFETY: the slice remains valid for the call and both outputs are writable.
        let valid = unsafe { WebPGetInfo(bytes.as_ptr(), bytes.len(), &mut w, &mut h) };
        if valid == 0 || !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
            return false;
        }
        let (w, h) = (w as u32, h as u32);
        let pixels = Pixels::new();
        self.handles.insert(
            key.clone(),
            Handle {
                pixels: pixels.clone(),
                retained_bytes: bytes.len()
                    + (w.min(DISPLAY_SIDE) * h.min(DISPLAY_SIDE) * 4) as usize,
            },
        );
        self.order.push_back(key.clone());
        let _ = self.tx.send(Command::Load(key, bytes, pixels, (w, h)));
        while self.handles.len() > MAX_ITEMS
            || self
                .handles
                .values()
                .map(|h| h.retained_bytes)
                .sum::<usize>()
                > MAX_BYTES
        {
            let index = self
                .order
                .iter()
                .position(|k| !self.active.contains(k))
                .unwrap_or(0);
            let Some(key) = self.order.remove(index) else {
                break;
            };
            self.handles.remove(&key);
            let _ = self.tx.send(Command::Remove(key));
        }
        true
    }
    pub(super) fn activate(&mut self, keys: Vec<String>) {
        // The view chooses visible animations. Keep the cache bounded, but do not
        // leave later chat rows frozen just because earlier rows fill the viewport.
        let mut seen = HashSet::new();
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|k| self.handles.contains_key(k) && seen.insert(k.clone()))
            .collect();
        if keys != self.active {
            self.active = keys.clone();
            let _ = self.tx.send(Command::Active(keys));
        }
    }
    pub(super) fn clear(&mut self) {
        for (key, _) in self.handles.drain() {
            let _ = self.tx.send(Command::Remove(key));
        }
        self.order.clear();
        self.active.clear();
        let _ = self.tx.send(Command::Active(Vec::new()));
    }
}

/// The native decoder borrows the encoded bytes and owns the reconstructed canvas.
/// Only the animation worker creates and accesses it.
struct Decoder {
    handle: NonNull<WebPAnimDecoder>,
    _data: Arc<[u8]>,
    frame_len: usize,
    timestamp: i32,
}

impl Decoder {
    fn new(bytes: Arc<[u8]>, size: (u32, u32)) -> Option<Self> {
        let input = WebPData {
            bytes: bytes.as_ptr(),
            size: bytes.len(),
        };
        // SAFETY: libwebp's demuxer borrows the bitstream, which the returned
        // decoder keeps alive. Null options select straight-alpha RGBA output.
        let handle = NonNull::new(unsafe { WebPAnimDecoderNew(&input, ptr::null()) })?;
        let decoder = Self {
            handle,
            _data: bytes,
            frame_len: (size.0 * size.1 * 4) as usize,
            timestamp: 0,
        };
        let mut info = std::mem::MaybeUninit::<WebPAnimInfo>::uninit();
        // SAFETY: handle is live and libwebp initializes the info on success.
        let info = unsafe {
            if WebPAnimDecoderGetInfo(handle.as_ptr(), info.as_mut_ptr()) == 0 {
                return None;
            }
            info.assume_init()
        };
        ((info.canvas_width, info.canvas_height) == size).then_some(decoder)
    }

    fn next_frame(&mut self) -> Option<(&[u8], Duration)> {
        let (mut rgba, mut timestamp) = (ptr::null_mut(), 0);
        // SAFETY: all calls use our live decoder. GetNext returns a complete
        // RGBA canvas valid until another mutable operation on this decoder.
        unsafe {
            if WebPAnimDecoderHasMoreFrames(self.handle.as_ptr()) == 0 {
                WebPAnimDecoderReset(self.handle.as_ptr());
                self.timestamp = 0;
            }
            if WebPAnimDecoderGetNext(self.handle.as_ptr(), &mut rgba, &mut timestamp) == 0
                || rgba.is_null()
            {
                return None;
            }
            let delay_ms = timestamp.saturating_sub(self.timestamp).clamp(20, 10_000);
            self.timestamp = timestamp;
            Some((
                std::slice::from_raw_parts(rgba, self.frame_len),
                Duration::from_millis(delay_ms as u64),
            ))
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: this handle is uniquely owned and the bitstream is still alive.
        unsafe { WebPAnimDecoderDelete(self.handle.as_ptr()) };
    }
}

struct Entry {
    bytes: Arc<[u8]>,
    pixels: Pixels,
    frames: Option<Decoder>,
    next: Instant,
    size: (u32, u32),
    active: bool,
    failed: bool,
}
impl Entry {
    fn frame(&mut self, stats: &Stats) {
        if self.failed {
            return;
        }
        let started = Instant::now();
        if self.frames.is_none() {
            self.frames = Decoder::new(self.bytes.clone(), self.size);
        }
        let Some((rgba, delay)) = self.frames.as_mut().and_then(Decoder::next_frame) else {
            self.failed = true;
            self.frames = None;
            return;
        };
        // Stay on the WebP's clock instead of adding decode time to every frame.
        self.next = (self.next + delay).max(started);
        let (w, h) = self.size;
        if w.max(h) <= DISPLAY_SIDE {
            // Rune already fits the texture to the tile. Normal sticker canvases
            // don't need to be resized on the CPU for every animation frame.
            self.pixels.set(w, h, rgba.to_vec());
        } else if let Some(image) = image::RgbaImage::from_raw(w, h, rgba.to_vec()) {
            let preview = image::imageops::thumbnail(&image, DISPLAY_SIDE, DISPLAY_SIDE);
            self.pixels
                .set(preview.width(), preview.height(), preview.into_raw());
        }
        stats.frames.fetch_add(1, Ordering::Relaxed);
        if !self.active {
            self.frames = None;
        }
    }
}
fn worker(rx: mpsc::Receiver<Command>, stats: Arc<Stats>) {
    procwatch::alloc::tag_thread("sticker animations");
    let mut entries = HashMap::<String, Entry>::new();
    let mut active = HashSet::<String>::new();
    loop {
        let next = entries
            .values()
            .filter(|e| e.active && !e.failed)
            .map(|e| e.next)
            .min();
        let result = match next {
            Some(next) => rx
                .recv_timeout(next.saturating_duration_since(Instant::now()))
                .map(Some),
            None => rx
                .recv()
                .map(Some)
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        let command = match result {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => break,
        };
        match command {
            Some(Command::Stop) => break,
            Some(Command::Remove(key)) => {
                entries.remove(&key);
            }
            Some(Command::Restart(key)) => {
                if let Some(entry) = entries.get_mut(&key) {
                    entry.frames = None;
                    entry.failed = false;
                    entry.next = Instant::now();
                }
            }
            Some(Command::Active(keys)) => {
                active = keys.into_iter().collect();
                for (key, entry) in &mut entries {
                    let is_active = active.contains(key);
                    if entry.active == is_active {
                        continue;
                    }
                    entry.active = is_active;
                    if !entry.active {
                        entry.frames = None;
                    } else {
                        entry.next = Instant::now();
                    }
                }
            }
            Some(Command::Load(key, bytes, pixels, size)) => {
                let mut entry = Entry {
                    bytes,
                    pixels,
                    frames: None,
                    next: Instant::now(),
                    size,
                    active: active.contains(&key),
                    failed: false,
                };
                entry.frame(&stats);
                entries.insert(key, entry);
            }
            None => {}
        }
        for entry in entries
            .values_mut()
            .filter(|e| e.active && !e.failed && e.next <= Instant::now())
        {
            entry.frame(&stats);
        }
        stats.active.store(
            entries.values().filter(|e| e.active && !e.failed).count(),
            Ordering::Relaxed,
        );
        stats.bytes.store(
            entries
                .values()
                .map(|e| {
                    let (w, h) = e.pixels.size();
                    e.bytes.len()
                        + w as usize * h as usize * 4
                        + if e.frames.is_some() {
                            e.size.0 as usize * e.size.1 as usize * 8
                        } else {
                            0
                        }
                })
                .sum(),
            Ordering::Relaxed,
        );
    }
    stats.active.store(0, Ordering::Relaxed);
    stats.bytes.store(0, Ordering::Relaxed);
}

impl super::State {
    pub(super) fn update_animations(&mut self) {
        let keys = if self.preferences.open
            || self.section != super::Section::Messages
            || !self.authenticated
        {
            Vec::new()
        } else if let Some(message) = &self.viewer {
            vec![
                crate::assets::AssetRequest::Image {
                    chat: message.chat.clone(),
                    sender: message.sender.clone(),
                    id: message.id.clone(),
                }
                .key(),
            ]
        } else if self.picker.open {
            self.picker
                .animation_keys
                .iter()
                .filter(|key| self.animations.contains(key))
                .take(4)
                .cloned()
                .collect()
        } else if self.details {
            self.gallery
                .iter()
                .take(9)
                .map(super::media::thumbnail_key)
                .collect()
        } else {
            self.timeline
                .iter()
                .filter(|m| {
                    m.kind == "sticker"
                        && self
                            .visible_media
                            .iter()
                            .any(|(sender, id)| *sender == m.sender && *id == m.id)
                })
                .filter_map(|m| super::media::animated_thumbnail_key(self, m))
                .collect()
        };
        self.animations.activate(keys);
    }
}
