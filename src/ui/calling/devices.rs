//! Choosing and checking the devices for calls: shared by Settings and the
//! call itself. A check opens devices only while its page is on screen.
use super::{MIC, VIDEO};
use crate::{
    calling::{
        CallStatus, DeviceStatus, PreviewFrame, VideoFlow, devices::Devices, media::Audio,
        video::Video,
    },
    settings::{CallSettings, DeviceChoice},
    ui::{Command, Event, State, UiWake, emit, locale, preferences, view::*},
};
use rune::{Color, El, Icon, Pixels, Tx, col, el, icon, row};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

const SPEAKER: Icon = Icon {
    name: "call-speaker",
    view: 24.0,
    body: r#"<path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4Zm11.5-1a5 5 0 0 1 0 7m2.8-9.8a9 9 0 0 1 0 12.6" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) const DEVICES: Icon = Icon {
    name: "call-devices",
    view: 24.0,
    body: r#"<path d="M4 7h9m4 0h3M4 17h3m4 0h9" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><g fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/></g>"#,
};
const WARNING: Color = Color {
    r: 0.96,
    g: 0.69,
    b: 0.32,
    a: 1.0,
};
/// While a list is on screen, look for plugged and unplugged devices this often.
const REFRESH: f64 = 5.0;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Microphone,
    Speaker,
    Camera,
}
impl Kind {
    const ALL: [Self; 3] = [Self::Microphone, Self::Speaker, Self::Camera];
    fn name(self) -> &'static str {
        match self {
            Self::Microphone => "Microphone",
            Self::Speaker => "Speaker",
            Self::Camera => "Camera",
        }
    }
    /// The call can be on top of the settings page, so each has its own menus.
    fn menu(self, in_call: bool) -> &'static str {
        match (self, in_call) {
            (Self::Microphone, false) => "call-microphone",
            (Self::Speaker, false) => "call-speaker",
            (Self::Camera, false) => "call-camera",
            (Self::Microphone, true) => "live-call-microphone",
            (Self::Speaker, true) => "live-call-speaker",
            (Self::Camera, true) => "live-call-camera",
        }
    }
    fn icon(self) -> &'static Icon {
        match self {
            Self::Microphone => &MIC,
            Self::Speaker => &SPEAKER,
            Self::Camera => &VIDEO,
        }
    }
    /// Cameras have no system default: the first one that works is used.
    fn default_label(self) -> &'static str {
        if self == Self::Camera {
            "Automatic"
        } else {
            "System default"
        }
    }
    fn missing(self) -> &'static str {
        match self {
            Self::Microphone => "No microphone available",
            Self::Speaker => "No speaker available",
            Self::Camera => "No camera available. It turns on by itself when one is connected.",
        }
    }
    fn listed(self, devices: &Devices) -> &[DeviceChoice] {
        match self {
            Self::Microphone => &devices.microphones,
            Self::Speaker => &devices.speakers,
            Self::Camera => &devices.cameras,
        }
    }
    fn choice(self, settings: &mut CallSettings) -> &mut Option<DeviceChoice> {
        match self {
            Self::Microphone => &mut settings.microphone,
            Self::Speaker => &mut settings.speaker,
            Self::Camera => &mut settings.camera,
        }
    }
    fn status(self, status: &CallStatus) -> Option<&DeviceStatus> {
        match self {
            Self::Microphone => status.microphone.as_ref(),
            Self::Speaker => status.speaker.as_ref(),
            Self::Camera => status.camera.as_ref(),
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::ui) struct Check {
    audio: bool,
    camera: bool,
    settings: CallSettings,
}
pub(in crate::ui) enum CheckCommand {
    Run(Check),
    Tone,
}
pub(in crate::ui) struct CheckReport {
    status: CallStatus,
    error: Option<String>,
    picture: Option<PreviewFrame>,
}

#[derive(Default)]
pub(in crate::ui) struct DevicePanel {
    list: Option<Devices>,
    listing: bool,
    next_list: f64,
    check: Check,
    status: CallStatus,
    error: Option<String>,
    picture: Pixels,
}

/// Owns the devices of a check, apart from the worker's other requests.
pub(in crate::ui) async fn run_checks(
    mut commands: tokio::sync::mpsc::UnboundedReceiver<CheckCommand>,
    demo: bool,
    events: mpsc::Sender<Event>,
    wake: Arc<std::sync::Mutex<UiWake>>,
) {
    let mut want = Check::default();
    let (mut audio, mut video) = (None::<Audio>, None::<Video>);
    let mut error = None;
    let mut sequence = 0;
    // At most one unread report, even while the window is not drawing.
    let pending = Arc::new(AtomicBool::new(false));
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                None => return,
                Some(CheckCommand::Tone) => {
                    if let Some(audio) = &audio {
                        audio.tone();
                    }
                }
                Some(CheckCommand::Run(next)) => {
                    want = next;
                    error = None;
                    if !want.audio {
                        audio = None;
                    } else if let Some(audio) = &audio {
                        audio.select(&want.settings);
                    } else if !demo {
                        match Audio::start(&want.settings).await {
                            Ok(opened) => audio = Some(opened),
                            Err(e) => {
                                log::warn!("Audio check failed: {e:#}");
                                error = Some("Microphone or speaker unavailable. Check audio devices and permissions.".into());
                            }
                        }
                    }
                    if !want.camera {
                        video = None;
                    } else if let Some(video) = &video {
                        video.select(&want.settings.camera);
                    } else {
                        match Video::start(demo, want.settings.camera.clone()).await {
                            Ok(opened) => video = Some(opened),
                            Err(e) => {
                                log::warn!("Camera check failed: {e:#}");
                                error = Some("Could not open camera".into());
                            }
                        }
                    }
                }
            },
            _ = tick.tick(), if want.audio || want.camera => {
                if pending.swap(true, Ordering::AcqRel) {
                    continue;
                }
                let status = if demo {
                    let mut status = CallStatus::demo(&want.settings, want.camera);
                    if !want.audio {
                        status.microphone = None;
                        status.speaker = None;
                    }
                    status
                } else {
                    CallStatus::read(audio.as_ref(), video.as_ref())
                };
                let picture = video.as_ref().and_then(|v| v.preview(true, sequence));
                if let Some(picture) = &picture {
                    sequence = picture.sequence;
                }
                emit(&events, &wake, Event::DeviceCheck(
                    Box::new(CheckReport { status, error: error.clone(), picture }),
                    pending.clone(),
                ));
            }
        }
    }
}

impl State {
    fn device_page(&self) -> bool {
        self.preferences.open && self.preferences.page == preferences::Page::Calls
    }

    /// Runs on every poll: refreshes the list while it is shown, and releases
    /// the microphone and camera as soon as the check is out of sight or a call
    /// needs them.
    pub(in crate::ui) fn poll_devices(&mut self, elapsed: f64, tx: &mut Tx) {
        let calling = self
            .snapshot
            .live_call
            .as_ref()
            .is_some_and(|c| !c.ended() && c.phase != "elsewhere" && c.phase != "ringing");
        if calling || !self.device_page() || !self.window_visible {
            self.stop_device_check();
        }
        let shown = self.device_page() || (calling && self.call.devices_open);
        if !shown || !self.window_visible {
            self.devices.next_list = 0.0;
            return;
        }
        if elapsed >= self.devices.next_list && !self.devices.listing {
            self.devices.listing = true;
            self.devices.next_list = elapsed + REFRESH;
            let _ = self.tx.send(Command::ListDevices);
        }
        tx.wake_after(Duration::from_secs_f64(REFRESH));
    }

    pub(in crate::ui) fn receive_devices(&mut self, list: Option<Devices>) -> bool {
        self.devices.listing = false;
        let Some(list) = list else {
            return false;
        };
        let changed = self.devices.list.as_ref() != Some(&list);
        self.devices.list = Some(list);
        changed
    }

    pub(in crate::ui) fn receive_device_check(
        &mut self,
        report: CheckReport,
        pending: &AtomicBool,
    ) -> bool {
        pending.store(false, Ordering::Release);
        let panel = &mut self.devices;
        // A report sent just before the check stopped.
        if !panel.check.audio && !panel.check.camera {
            return false;
        }
        let mut changed = panel.status != report.status || panel.error != report.error;
        panel.status = report.status;
        panel.error = report.error;
        if panel.check.camera
            && let Some(picture) = report.picture
        {
            changed |= panel.picture.size() != (picture.width, picture.height);
            panel
                .picture
                .set_shared(picture.width, picture.height, picture.rgba);
        }
        changed
    }

    pub(in crate::ui) fn receive_call_status(&mut self, id: &str, status: CallStatus) -> bool {
        let Some(call) = self
            .snapshot
            .live_call
            .as_mut()
            .filter(|c| c.id == id && !c.ended())
        else {
            return false;
        };
        // Black video follows the camera itself, not the next snapshot.
        if let Some(camera) = &status.camera {
            call.camera_fallback = call.camera && camera.missing;
        }
        let changed = self.call.status.as_ref() != Some(&status);
        self.call.status = Some(status);
        changed
    }

    pub(in crate::ui) fn device_choices_changed(&mut self) {
        let settings = self.preferences.value.calls.clone();
        let _ = self.tx.send(Command::CallDevices(settings));
        if self.devices.check.audio || self.devices.check.camera {
            self.run_device_check(|_| {});
        }
    }

    fn run_device_check(&mut self, change: impl FnOnce(&mut Check)) {
        let check = &mut self.devices.check;
        change(check);
        check.settings = self.preferences.value.calls.clone();
        let _ = self
            .tx
            .send(Command::DeviceCheck(CheckCommand::Run(check.clone())));
        if !check.audio {
            self.devices.status.microphone = None;
            self.devices.status.speaker = None;
        }
        if !check.camera {
            self.devices.status.camera = None;
            self.devices.picture = Pixels::new();
        }
        self.devices.error = None;
    }

    pub(in crate::ui) fn stop_device_check(&mut self) {
        if self.devices.check.audio || self.devices.check.camera {
            self.run_device_check(|check| {
                check.audio = false;
                check.camera = false;
            });
        }
    }
}

/// A segmented level meter. The last segments warn about clipping.
fn meter(level: u8, segments: u8, name: String) -> El {
    let mut bar = row()
        .grow(1.0)
        .min_w(0.0)
        .h(6.0)
        .gap(2.0)
        .role("img")
        .label(name);
    for index in 0..segments {
        let at = f32::from(index) / f32::from(segments);
        let lit = f32::from(level) / 100.0 > at;
        bar = bar.child(el().grow(1.0).h(6.0).radius(2.0).fill(if !lit {
            Color::WHITE.alpha(0.08)
        } else if at >= 0.88 {
            WARNING
        } else {
            MINT
        }));
    }
    bar
}

fn level_name(kind: Kind, level: u8) -> String {
    locale::format(
        "{device} level: {percent}%",
        &[
            ("device", locale::tr(kind.name())),
            ("percent", level.to_string()),
        ],
    )
}

/// Your microphone and the other person's voice, always visible in a call.
pub(super) fn levels(status: &CallStatus) -> El {
    let mut line = row().w_full().gap(22.0).center();
    for kind in [Kind::Microphone, Kind::Speaker] {
        let Some(device) = kind.status(status) else {
            continue;
        };
        line = line.child(
            row()
                .w(132.0)
                .gap(8.0)
                .center_y()
                .help(if device.missing {
                    locale::tr(kind.missing())
                } else {
                    device.name.clone()
                })
                .child(
                    icon(kind.icon(), 15.0)
                        .color(if device.missing { WARNING } else { MUTED })
                        .a11y_hidden(),
                )
                .child(meter(device.level, 14, level_name(kind, device.level))),
        );
    }
    line
}

fn device_row(
    s: &State,
    kind: Kind,
    in_call: bool,
    status: Option<&CallStatus>,
    layer: &mut Vec<El>,
) -> El {
    let menu = kind.menu(in_call);
    let mut settings = s.preferences.value.calls.clone();
    let current = kind.choice(&mut settings).take();
    let listed = s
        .devices
        .list
        .as_ref()
        .map(|list| kind.listed(list).to_vec())
        .unwrap_or_default();
    let mut options = vec![rune_kit::SelectOption::new(
        "default",
        locale::tr(kind.default_label()),
    )];
    options.extend(
        listed
            .iter()
            .map(|d| rune_kit::SelectOption::new(d.id.clone(), d.name.clone())),
    );
    if let Some(choice) = &current
        && s.devices.list.is_some()
        && !listed.iter().any(|d| d.id == choice.id)
    {
        options.push(
            rune_kit::SelectOption::new(choice.id.clone(), choice.name.clone())
                .detail(locale::tr("Disconnected")),
        );
    }
    let label_now = current
        .as_ref()
        .map_or_else(|| locale::tr(kind.default_label()), |c| c.name.clone());
    let kept = current.clone();
    let select = rune_kit::Select::options(format!("select-{menu}"), options)
        .label(locale::tr(kind.name()))
        .appearance(rune_kit::SelectAppearance::Field)
        .control_size(rune_kit::ControlSize::ExtraLarge)
        .open(s.preferences.select_menu == Some(menu))
        .on_toggle(move |s: &mut State| {
            s.preferences.select_menu = (s.preferences.select_menu != Some(menu)).then_some(menu);
        })
        .on_close(|s: &mut State| s.preferences.select_menu = None)
        .on_choose(move |s: &mut State, id, _| {
            s.preferences.select_menu = None;
            let choice = listed.iter().chain(&kept).find(|d| d.id == id).cloned();
            s.edit_preferences(|p| *kind.choice(&mut p.calls) = choice);
        })
        .current(Some(current.as_ref().map_or("default", |c| c.id.as_str())))
        .current_label(Some(label_now))
        .width(locale::scale(270.0))
        .menu_width(locale::scale(330.0))
        .build(kit(), layer);
    let mut body = col().w_full().gap(10.0).child(
        row()
            .center_y()
            .flex_wrap()
            .gap(12.0)
            .child(
                row()
                    .grow(1.0)
                    .gap(10.0)
                    .center_y()
                    .child(icon(kind.icon(), 18.0).color(MUTED).a11y_hidden())
                    .child(title(locale::tr(kind.name()), 13.0)),
            )
            .child(select),
    );
    if let Some(device) = status.and_then(|status| kind.status(status)) {
        if kind != Kind::Camera {
            body = body.child(row().w_full().child(meter(
                device.level,
                36,
                level_name(kind, device.level),
            )));
        }
        let named = |text| locale::format(text, &[("device", device.name.clone())]);
        let (text, color) = if device.missing {
            (locale::tr(kind.missing()), WARNING)
        } else if device.fallback {
            (
                named("Your choice is unavailable. Using {device}."),
                WARNING,
            )
        } else {
            (named("In use: {device}"), MUTED)
        };
        body = body.child(label(text, 11.0, color).wrap());
    }
    body
}

/// The device choices inside a call.
pub(super) fn call_panel(s: &State, layer: &mut Vec<El>) -> El {
    let mut rows = col().gap(14.0);
    let status = s.call.status.as_ref();
    let receiving = status.and_then(|status| status.receiving);
    let sending = status.and_then(|status| status.sending);
    if receiving.is_some() || sending.is_some() {
        let mut flows = col().w_full().gap(5.0);
        if let Some(flow) = receiving {
            flows = flows.child(flow_line(
                "Receiving {size} · {fps} fps · {shown} on screen",
                flow,
                s.call.shown.fps(),
            ));
        }
        if let Some(flow) = sending {
            flows = flows.child(flow_line("Sending {size} · {fps} fps", flow, 0));
        }
        rows = rows.child(flows.key("call-video-flow"));
    }
    for kind in Kind::ALL {
        rows = rows.child(device_row(s, kind, true, s.call.status.as_ref(), layer));
    }
    preferences::card(rows.child(hint()))
}

fn flow_line(text: &str, flow: VideoFlow, shown: u32) -> El {
    label(
        locale::format(
            text,
            &[
                ("size", format!("{}×{}", flow.width, flow.height)),
                ("fps", flow.fps.to_string()),
                ("shown", shown.to_string()),
            ],
        ),
        11.0,
        MUTED,
    )
    .wrap()
}

fn hint() -> El {
    label(
        locale::tr(
            "If the speaker level moves but you hear nothing, choose another speaker or raise the system volume.",
        ),
        11.0,
        MUTED,
    )
    .wrap()
}

pub(in crate::ui) fn settings(s: &State, mut body: El, layer: &mut Vec<El>) -> El {
    let panel = &s.devices;
    let live = s
        .snapshot
        .live_call
        .as_ref()
        .is_some_and(|c| !c.ended() && c.phase != "elsewhere");
    let status = if live {
        s.call.status.as_ref()
    } else {
        Some(&panel.status)
    };
    body = body
        .child(preferences::section(
            "Calls",
            "Choose the devices for calls on this computer. Changes also apply to a call in progress.",
        ))
        .child(preferences::group(Kind::ALL.map(|kind| {
            preferences::search::target(s, kind.name(), device_row(s, kind, false, status, layer))
        })));
    if live {
        return body.child(hint());
    }
    let Check { audio, camera, .. } = panel.check;
    body = body.child(preferences::search::target(
        s,
        "Test microphone and speaker",
        row()
            .flex_wrap()
            .gap(8.0)
            .child(secondary(
                if audio {
                    "Stop audio test"
                } else {
                    "Test microphone and speaker"
                },
                move |s| s.run_device_check(|check| check.audio = !audio),
            ))
            .child(secondary("Play test sound", move |s| {
                if !s.devices.check.audio {
                    s.run_device_check(|check| check.audio = true);
                }
                let _ = s.tx.send(Command::DeviceCheck(CheckCommand::Tone));
            }))
            .child(secondary(
                if camera {
                    "Stop camera test"
                } else {
                    "Test camera"
                },
                move |s| s.run_device_check(|check| check.camera = !camera),
            )),
    ));
    if let Some(error) = &panel.error {
        body = body.child(label(locale::tr(error), 12.0, WARNING).wrap());
    }
    if camera {
        let (width, height) = panel.picture.size();
        let aspect = super::aspect(&panel.picture, 16.0 / 9.0);
        let mut picture = el()
            .w(260.0 * aspect)
            .h(260.0)
            .radius(14.0)
            .clip_rounded(14.0)
            .fill(Color::BLACK.alpha(0.6))
            .center();
        picture = if width > 0 && height > 0 {
            picture.pixels_fit(&panel.picture, rune::SurfaceFit::Fit)
        } else {
            picture.child(label(locale::tr("Waiting for video…"), 12.0, MUTED))
        };
        body = body.child(picture);
    }
    body.child(hint())
}
