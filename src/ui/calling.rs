mod devices;
mod floating;
use super::{Command, State, locale, media, view::*};
use crate::calling::{CallStatus, LiveCall, PreviewFrame, video};
pub(super) use devices::{
    CheckCommand, CheckReport, DevicePanel, run_checks, settings as device_settings,
};
pub(super) use floating::Floating;
use rune::{Color, El, Icon, Pixels, Tx, col, el, icon, row};
use rune_kit::glyphs;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

pub(super) const VIDEO: Icon = Icon {
    name: "start-video-call",
    view: 24.0,
    body: r#"<rect x="3" y="5" width="12" height="14" rx="3" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="m15 10 6-4v12l-6-4" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};
const MIC: Icon = Icon {
    name: "call-microphone",
    view: 24.0,
    body: r#"<rect x="9" y="3" width="6" height="12" rx="3" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M6 10v2a6 6 0 0 0 12 0v-2M12 18v3m-4 0h8" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};
const HANGUP: Icon = Icon {
    name: "hang-up-call",
    view: 24.0,
    body: r#"<path d="M3 15v-4c4-5 14-5 18 0v4l-5-1v-3a11 11 0 0 0-8 0v3l-5 1Z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
};
const MINIMIZE: Icon = Icon {
    name: "minimize-call",
    view: 24.0,
    body: r#"<path d="M5 12h14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
pub(super) const ROTATE: Icon = Icon {
    name: "rotate-call-video",
    view: 24.0,
    body: r#"<path d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) const EXPAND: Icon = Icon {
    name: "expand-call",
    view: 24.0,
    body: r#"<path d="M9 4H4v5m0-5 7 7m4 9h5v-5m0 5-7-7" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
/// Quarter turns (clockwise) the viewer adds to the peer's video, for peers
/// whose rotation metadata is missing or wrong. Reset for every call.
static REMOTE_ROTATION: AtomicU8 = AtomicU8::new(0);
pub(super) fn remote_rotation() -> u8 {
    REMOTE_ROTATION.load(Ordering::Relaxed) % 4
}
const RED: Color = Color {
    r: 0.76,
    g: 0.075,
    b: 0.12,
    a: 1.0,
};

/// Hands each side's newest picture to the interface as it is decoded. While the
/// last one is still being drawn it waits, so frames never pile up.
pub(super) async fn show_pictures(
    call: tokio::sync::watch::Receiver<Option<LiveCall>>,
    read: impl Fn(&str, bool, u64) -> Option<PreviewFrame>,
    pending: [Arc<AtomicBool>; 2],
    show: impl Fn(super::Event),
) {
    let mut sequences = [0; 2];
    let mut waiting = false;
    loop {
        let retry = std::time::Duration::from_millis(if waiting { 4 } else { 100 });
        let _ = tokio::time::timeout(retry, video::new_picture()).await;
        waiting = false;
        let Some(call) = call.borrow().clone() else {
            if call.has_changed().is_err() {
                return;
            }
            continue;
        };
        for (index, local) in [false, true].into_iter().enumerate() {
            if !(if local { call.camera } else { call.peer_camera }) {
                continue;
            }
            if pending[index].load(Ordering::Acquire) {
                waiting = true;
                continue;
            }
            // Sequences are process-wide, so they need no reset between calls.
            let Some(frame) = read(&call.id, local, sequences[index]) else {
                continue;
            };
            sequences[index] = frame.sequence;
            let frame = if local { frame } else { rotated(frame) };
            pending[index].store(true, Ordering::Release);
            show(super::Event::CallFrame(
                call.id.clone(),
                local,
                frame,
                pending[index].clone(),
            ));
        }
    }
}

/// Applies the viewer's own rotation.
pub(super) fn rotated(frame: PreviewFrame) -> PreviewFrame {
    use image::{ImageBuffer, Rgba, imageops};
    let turns = remote_rotation();
    if turns == 0 {
        return frame;
    }
    let Some(picture) =
        ImageBuffer::<Rgba<u8>, _>::from_raw(frame.width, frame.height, &frame.rgba[..])
    else {
        return frame;
    };
    let turned = match turns {
        1 => imageops::rotate90(&picture),
        2 => imageops::rotate180(&picture),
        _ => imageops::rotate270(&picture),
    };
    PreviewFrame {
        sequence: frame.sequence,
        width: turned.width(),
        height: turned.height(),
        rgba: turned.into_raw().into(),
    }
}

/// The rate at which the peer's pictures reach the screen.
#[derive(Default)]
pub(super) struct Shown {
    since: Option<std::time::Instant>,
    count: u32,
    fps: u32,
}
impl Shown {
    pub(super) fn add(&mut self) {
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        self.count += 1;
        let elapsed = since.elapsed().as_secs_f32();
        if elapsed >= 1.0 {
            self.fps = (self.count as f32 / elapsed).round() as u32;
            self.since = Some(std::time::Instant::now());
            self.count = 0;
        }
    }
    fn fps(&self) -> u32 {
        self.fps
    }
}

#[derive(Default)]
pub(super) struct Panel {
    pub minimized: bool,
    pub pending: bool,
    pub error: Option<String>,
    pub local: Pixels,
    pub remote: Pixels,
    pub status: Option<CallStatus>,
    pub shown: Shown,
    pub devices_open: bool,
    pub next_tick: f64,
}

impl State {
    /// The worker also runs this while the main window is asleep in the tray.
    /// Check the current snapshot again so a timer cannot hide an answered call.
    pub(super) fn expire_call(&mut self) -> bool {
        let Some(previous) = self.snapshot.live_call.take_if(|call| call.expired()) else {
            return false;
        };
        self.update_call(Some(&previous), None);
        self.sync_floating();
        true
    }

    pub(super) fn start_call(&mut self, video: bool) {
        if self.snapshot.live_call.as_ref().is_some_and(|c| !c.ended()) {
            self.call.minimized = false;
            return;
        }
        if self.recording.is_some() {
            self.error =
                Some("Finish or discard your voice recording before starting a call.".into());
            return;
        }
        let Some(chat) = self.selected.clone() else {
            return;
        };
        self.stop_voice();
        self.close_viewer();
        self.call.minimized = false;
        self.call_action("start_call", json!({"chat":chat,"video":video}));
    }
    pub(super) fn call_action(&mut self, action: &'static str, args: Value) {
        if self.call.pending && !matches!(action, "end_call" | "dismiss_call") {
            return;
        }
        if action == "answer_call" && self.recording.is_some() {
            self.error =
                Some("Finish or discard your voice recording before answering a call.".into());
            return;
        }
        if action == "answer_call" {
            self.stop_voice();
            self.close_viewer();
        }
        self.call.pending = true;
        self.call.error = None;
        let _ = self.tx.send(Command::Call(action, args));
        self.sync_floating();
    }
    pub(super) fn minimize_call(&mut self) {
        self.call.minimized = true;
        if let Some(id) = self
            .snapshot
            .live_call
            .as_ref()
            .filter(|c| c.ended())
            .map(|c| c.id.clone())
        {
            self.call_action("dismiss_call", json!({"id":id}));
        }
        self.sync_floating();
    }
    pub(super) fn expand_call(&mut self) {
        self.call.minimized = false;
        self.sync_floating();
    }
    pub(super) fn rotate_remote_video(&mut self) {
        REMOTE_ROTATION.store((remote_rotation() + 1) % 4, Ordering::Relaxed);
    }
    pub(super) fn update_call(&mut self, before: Option<&LiveCall>, after: Option<&LiveCall>) {
        if before.map(|c| &c.id) != after.map(|c| &c.id) {
            self.call = Panel::default();
            REMOTE_ROTATION.store(0, Ordering::Relaxed);
        }
        if let Some(call) = after {
            if !call.camera {
                self.call.local = Pixels::new();
            }
            if !call.peer_camera {
                self.call.remote = Pixels::new();
            }
            if before.is_none_or(|old| old.id != call.id) {
                self.request_avatar(&call.chat, call.photo_version);
            }
            if call.ended() {
                self.call.local = Pixels::new();
                self.call.remote = Pixels::new();
            }
        }
    }
}

fn status(call: &LiveCall) -> String {
    if let Some(error) = &call.error {
        return locale::tr(if locale::has_key(error) {
            error
        } else {
            "Could not connect the call. Please try again."
        });
    }
    if let Some(started) = call.connected_at {
        let seconds = call
            .ended_at
            .unwrap_or_else(crate::model::now)
            .saturating_sub(started);
        let duration = format!("{}:{:02}", seconds / 60, seconds % 60);
        return if call.ended() {
            locale::format("Call ended · {duration}", &[("duration", duration)])
        } else {
            duration
        };
    }
    locale::tr(match call.phase.as_str() {
        "ringing" => {
            if call.video {
                "Incoming video call"
            } else {
                "Incoming voice call"
            }
        }
        "preparing" => "Preparing call…",
        "calling" => "Calling…",
        "connecting" => "Connecting call…",
        "ended" => "Call ended",
        "failed" => "Call failed",
        _ => "Connected",
    })
}

fn control(
    glyph: &'static Icon,
    label_text: &str,
    selected: bool,
    danger: bool,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let color = if danger {
        RED
    } else if selected {
        MINT
    } else {
        Color::WHITE.alpha(0.07)
    };
    col()
        .gap(9.0)
        .items_center()
        .child(
            el().size(58.0, 58.0)
                .radius(29.0)
                .fill(color)
                .border(1.0, Color::WHITE.alpha(0.08))
                .center()
                .role("button")
                .label(locale::tr(label_text))
                .disabled(!enabled)
                .press_on_return()
                .press(Color::BLACK.alpha(0.16))
                .hover(Color::WHITE.alpha(0.08))
                .on_press_tx(move |s: &mut State, tx| {
                    if enabled && (danger || !s.call.pending) {
                        action(s, tx);
                    }
                })
                .child(icon(glyph, 24.0).color(if enabled {
                    if selected { Color::BLACK } else { INK }
                } else {
                    MUTED
                })),
        )
        .child(label(locale::tr(label_text), 11.0, INK))
}

fn small_control(
    glyph: &'static Icon,
    label_text: &str,
    selected: bool,
    danger: bool,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let fill = if danger {
        RED
    } else if selected {
        MINT
    } else {
        Color::WHITE.alpha(0.07)
    };
    el().size(36.0, 36.0)
        .radius(18.0)
        .fill(fill)
        .center()
        .role("button")
        .label(locale::tr(label_text))
        .help(locale::tr(label_text))
        .help_above()
        .press_on_return()
        .disabled(!enabled)
        .press(Color::BLACK.alpha(0.16))
        .hover(Color::WHITE.alpha(0.08))
        .on_press_tx(move |s: &mut State, tx| {
            if enabled && (danger || !s.call.pending) {
                action(s, tx);
            }
        })
        .child(icon(glyph, 18.0).color(if !enabled {
            MUTED
        } else if selected {
            Color::BLACK
        } else {
            INK
        }))
}

/// A round button laid over the video.
fn video_button(
    glyph: &'static Icon,
    name: &str,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    el().size(32.0, 32.0)
        .radius(16.0)
        .center()
        .fill(Color::BLACK.alpha(0.45))
        .role("button")
        .label(locale::tr(name))
        .help(locale::tr(name))
        .press_on_return()
        .press(Color::BLACK.alpha(0.24))
        .hover(Color::BLACK.alpha(0.6))
        .on_press_tx(action)
        .child(icon(glyph, 16.0).color(Color::WHITE))
}

fn has_video(call: &LiveCall) -> bool {
    !call.ended() && (call.camera || (call.phase == "active" && call.peer_camera))
}

/// Width over height of the picture on screen, or of what usually comes before it.
fn aspect(pixels: &Pixels, before: f32) -> f32 {
    let (width, height) = pixels.size();
    if width == 0 || height == 0 {
        return before;
    }
    (width as f32 / height as f32).clamp(0.4, 2.5)
}

/// Phones hold calls upright; a computer's camera is wide.
const PHONE_SHAPE: f32 = 3.0 / 4.0;
const CAMERA_SHAPE: f32 = 16.0 / 9.0;
const TILE_GAP: f32 = 12.0;

/// Widths of the peer's tile and yours at one height, each in its picture's own
/// proportions, as large as the given space allows.
fn tile_sizes(s: &State, call: &LiveCall, width: f32, height: f32) -> (f32, f32, f32) {
    let peer = if call.peer_camera {
        aspect(&s.call.remote, PHONE_SHAPE)
    } else {
        PHONE_SHAPE
    };
    let (own, gap) = if call.camera {
        (aspect(&s.call.local, CAMERA_SHAPE), TILE_GAP)
    } else {
        (0.0, 0.0)
    };
    let height = height.min((width - gap) / (peer + own));
    (peer * height, own * height, height)
}

fn tile(width: f32, height: f32, compact: bool) -> El {
    let radius = if compact { 14.0 } else { 18.0 };
    el().w(width)
        .h(height)
        .radius(radius)
        .clip_rounded(radius)
        .fill(Color::BLACK.alpha(if compact { 0.9 } else { 0.4 }))
        .center()
}

/// The peer's video (or their avatar). The full view puts your own camera
/// beside it at the same size; the picture-in-picture shows only the peer.
fn video_tiles(
    s: &State,
    call: &LiveCall,
    (peer_width, own_width, height): (f32, f32, f32),
    compact: bool,
) -> El {
    let mut peer = tile(peer_width, height, compact);
    let remote = call.peer_camera && s.call.remote.size().0 > 0;
    if remote {
        peer = peer
            .pixels_fit(&s.call.remote, rune::SurfaceFit::Fit)
            .child(
                video_button(&ROTATE, "Rotate video", |s, _| s.rotate_remote_video()).pin(
                    Some(8.0),
                    Some(8.0),
                    None,
                    None,
                ),
            );
    } else {
        let mut placeholder = col().gap(10.0).items_center().child(media::avatar(
            s,
            &call.chat,
            &call.name,
            call.photo_version,
            if compact { 54.0 } else { 78.0 },
        ));
        if !compact {
            placeholder = placeholder.child(label(
                locale::tr(if call.peer_camera {
                    "Waiting for video…"
                } else {
                    "Camera is off"
                }),
                12.0,
                MUTED,
            ));
        }
        peer = peer.child(placeholder);
    }
    let mut tiles = row().w_full().center().gap(TILE_GAP).child(peer);
    if !compact && call.camera {
        let mut own = tile(own_width, height, false);
        if s.call.local.size().0 > 0 {
            own = own.pixels_fit(&s.call.local, rune::SurfaceFit::Fit);
        }
        tiles = tiles.child(own.child(label(locale::tr("You"), 11.0, INK).pin(
            Some(12.0),
            None,
            None,
            Some(10.0),
        )));
    }
    tiles
}

/// The minimized video call: a small window inside the app that
/// leaves every other control usable.
fn picture_in_picture(s: &State, call: &LiveCall, caption: String) -> El {
    let id = call.id.clone();
    let mic_id = id.clone();
    let camera_id = id.clone();
    let muted = call.muted;
    let camera = call.camera;
    let active = call.phase == "active";
    let shape = if call.peer_camera {
        aspect(&s.call.remote, PHONE_SHAPE)
    } else {
        PHONE_SHAPE
    };
    let height = (216.0 / shape).clamp(110.0, 320.0);
    let canvas = video_tiles(s, call, (216.0, 0.0, height), true).child(
        video_button(&EXPAND, "Expand call", |s, _| s.expand_call()).pin(
            None,
            Some(8.0),
            Some(8.0),
            None,
        ),
    );
    col()
        .key("call-picture-in-picture")
        .pin(None, Some(84.0), Some(24.0), None)
        .w(232.0)
        .padding(8.0)
        .gap(8.0)
        .radius(22.0)
        .fill(PANEL)
        .border(1.0, MINT.alpha(0.3))
        .backdrop_blur(18.0)
        .on_press(|_: &mut State| {})
        .child(canvas)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .padding(2.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(title(&call.name, 12.0).truncate())
                        .child(label(caption, 10.0, MUTED).truncate()),
                )
                .child(small_control(
                    &MIC,
                    if muted { "Unmute" } else { "Mute" },
                    muted,
                    false,
                    active,
                    move |s, _| s.call_action("mute_call", json!({"id":mic_id,"muted":!muted})),
                ))
                .child(small_control(
                    &VIDEO,
                    if camera {
                        "Turn camera off"
                    } else {
                        "Turn camera on"
                    },
                    camera,
                    false,
                    active,
                    move |s, _| {
                        s.call_action("camera_call", json!({"id":camera_id,"enabled":!camera}))
                    },
                ))
                .child(small_control(
                    &HANGUP,
                    "End call",
                    false,
                    true,
                    true,
                    move |s, _| s.call_action("end_call", json!({"id":id})),
                )),
        )
}

pub(super) fn overlay(s: &State, layer: &mut Vec<El>) -> Option<El> {
    let call = s.snapshot.live_call.as_ref()?;
    if call.phase == "elsewhere" {
        return Some(
            row()
                .pin(None, Some(84.0), Some(24.0), None)
                .center_y()
                .gap(10.0)
                .padding(14.0)
                .radius(18.0)
                .fill(PANEL)
                .border(1.0, MINT.alpha(0.3))
                .backdrop_blur(18.0)
                .child(icon(&PHONE, 18.0).color(MINT))
                .child(label(locale::tr("Call on another device"), 13.0, MUTED)),
        );
    }
    let id = call.id.clone();
    let caption = status(call);
    if s.call.minimized {
        if call.ended() {
            return None;
        }
        if has_video(call) {
            return Some(picture_in_picture(s, call, caption));
        }
        return Some(
            row()
                .key("current-call-bar")
                .pin(None, Some(98.0), Some(30.0), None)
                .w(310.0)
                .padding(14.0)
                .gap(12.0)
                .center_y()
                .radius(22.0)
                .fill(PANEL)
                .border(1.0, MINT.alpha(0.3))
                .backdrop_blur(18.0)
                .role("button")
                .label(locale::tr("Show current call"))
                .on_press(|s: &mut State| s.expand_call())
                .child(icon(&PHONE, 20.0).color(MINT))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(5.0)
                        .child(title(&call.name, 13.0).truncate())
                        .child(label(caption, 11.0, MUTED)),
                )
                .child(icon_button(&HANGUP, "End call", move |s, _| {
                    s.call_action("end_call", json!({"id":id}))
                })),
        );
    }
    let has_video = has_video(call);
    let devices_open = s.call.devices_open && !call.ended() && call.phase != "ringing";
    // Video takes the window's height; the rest of the card (header, name,
    // controls and any device choices) needs about this many points.
    let reserved = if devices_open { 660.0 } else { 372.0 };
    let video_height = (s.viewport[1] - 48.0 - reserved).clamp(200.0, 900.0);
    let widest = (s.viewport[0] - 48.0).clamp(380.0, 1500.0);
    let tiles = tile_sizes(s, call, widest - 48.0, video_height);
    let width = if has_video {
        let gap = if call.camera { TILE_GAP } else { 0.0 };
        (tiles.0 + tiles.1 + gap + 48.0).clamp(if devices_open { 560.0 } else { 440.0 }, widest)
    } else {
        (s.chat_bounds[2] + 150.0).clamp(380.0, 760.0)
    };
    let mut card = col()
        .key("call-card")
        .w(width)
        .max_w(width)
        .padding(24.0)
        .gap(18.0)
        .radius(28.0)
        .fill(PANEL)
        .border(1.0, Color::WHITE.alpha(0.10))
        .on_press(|_: &mut State| {});
    // As with the media viewer, avoid full-window blur on every camera frame.
    card = if has_video {
        card.fill(PANEL.alpha(1.0))
    } else {
        card.backdrop_blur(18.0)
    };
    // A short window scrolls everything but the call controls (about 100 points
    // with their gap), so hanging up is always in reach.
    let mut body = col()
        .key("call-details")
        .w_full()
        .gap(18.0)
        .max_h((s.viewport[1] - 48.0 - 48.0 - 100.0).max(120.0))
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    body = body.child(
        row()
            .w_full()
            .center_y()
            .child(label(
                locale::tr(if call.video {
                    "Video call"
                } else {
                    "Voice call"
                }),
                12.0,
                MUTED,
            ))
            .child(el().grow(1.0))
            .child(icon_button(
                if call.ended() {
                    &glyphs::CLOSE
                } else {
                    &MINIMIZE
                },
                if call.ended() {
                    "Close call"
                } else {
                    "Minimize call"
                },
                |s, _| s.minimize_call(),
            )),
    );
    if has_video {
        body = body.child(video_tiles(s, call, tiles, false));
    } else {
        body = body.child(el().w_full().h(123.0).center().child(media::avatar(
            s,
            &call.chat,
            &call.name,
            call.photo_version,
            106.0,
        )));
    }
    let mut identity = col()
        .w_full()
        .items_center()
        .gap(7.0)
        .child(title(&call.name, 22.0).truncate());
    if !call.phone.is_empty() {
        identity = identity.child(label(&call.phone, 12.0, MUTED));
    }
    body = body.child(
        identity
            .key("call-identity")
            .child(label(caption, 13.0, MUTED).wrap()),
    );
    // The device panel below says the same, per device.
    if call.camera_fallback && !call.ended() && !devices_open {
        body = body.child(
            label(
                locale::tr("Camera unavailable · sending black video"),
                12.0,
                MUTED,
            )
            .wrap()
            .key("call-camera-fallback"),
        );
    }
    if call.phase == "active"
        && !devices_open
        && let Some(status) = &s.call.status
    {
        body = body.child(devices::levels(status).key("call-levels"));
    }
    if devices_open {
        body = body.child(devices::call_panel(s, layer).key("call-devices"));
    }
    if let Some(error) = &s.call.error {
        body = body.child(
            label(
                locale::tr(error),
                12.0,
                Color {
                    r: 0.95,
                    g: 0.50,
                    b: 0.55,
                    a: 1.0,
                },
            )
            .wrap()
            .key("call-error"),
        );
    }
    let mut controls = row().w_full().gap(24.0).center();
    if call.ended() {
        let chat = call.chat.clone();
        let video = call.video;
        controls = controls.child(control(
            &PHONE,
            "Call again",
            true,
            false,
            true,
            move |s, _| {
                s.select(chat.clone());
                s.start_call(video);
            },
        ));
    } else if call.incoming && call.phase == "ringing" {
        let voice_id = id.clone();
        controls = controls
            .child(control(
                &HANGUP,
                "Decline",
                false,
                true,
                true,
                move |s, _| s.call_action("end_call", json!({"id":id})),
            ))
            .child(control(
                &PHONE,
                if call.video {
                    "Answer with audio"
                } else {
                    "Answer"
                },
                true,
                false,
                true,
                move |s, _| s.call_action("answer_call", json!({"id":voice_id,"video":false})),
            ));
        if call.video {
            let id = call.id.clone();
            controls = controls.child(control(
                &VIDEO,
                "Answer with video",
                true,
                false,
                true,
                move |s, _| s.call_action("answer_call", json!({"id":id,"video":true})),
            ));
        }
    } else {
        let mic_id = id.clone();
        let camera_id = id.clone();
        let muted = call.muted;
        let camera = call.camera;
        controls = controls
            .child(control(
                &MIC,
                if muted { "Unmute" } else { "Mute" },
                muted,
                false,
                call.phase == "active",
                move |s, _| s.call_action("mute_call", json!({"id":mic_id,"muted":!muted})),
            ))
            .child(control(
                &VIDEO,
                if call.video_requested {
                    "Accept video"
                } else if camera && call.camera_fallback {
                    "Stop video"
                } else if camera {
                    "Turn camera off"
                } else {
                    "Turn camera on"
                },
                camera,
                false,
                call.phase == "active",
                move |s, _| s.call_action("camera_call", json!({"id":camera_id,"enabled":!camera})),
            ))
            .child(control(
                &devices::DEVICES,
                "Devices",
                s.call.devices_open,
                false,
                true,
                |s, _| {
                    s.call.devices_open = !s.call.devices_open;
                    s.preferences.select_menu = None;
                },
            ))
            .child(control(
                &HANGUP,
                "End call",
                false,
                true,
                true,
                move |s, _| s.call_action("end_call", json!({"id":id})),
            ));
    }
    Some(
        el().key("live-call-modal")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(24.0)
            .center()
            .fill(Color::BLACK.alpha(0.68))
            .role("dialog")
            .label(locale::tr("Current call"))
            .modal(false, State::minimize_call)
            .on_press(|s: &mut State| s.minimize_call())
            .child(dialog_entrance(card.child(body).child(controls))),
    )
}
