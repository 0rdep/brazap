use super::{Command, State, locale, view::*};
use crate::settings::{DesktopSettings, Settings};
use rune::{Color, El, Icon, ScrollSpec, Transition, Tx, col, el, icon, row, tok::motion};
use rune_kit::{
    Switch, glyphs,
    headless::{RadioGroup, RadioItem},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

mod about;
mod appearance;
mod navigation;
mod shortcuts;

const MINUS: Icon = Icon {
    name: "minus",
    view: 24.0,
    body: r#"<path d="M5 12h14" stroke="currentColor" stroke-width="1.8"/>"#,
};
pub(super) const SETTINGS: Icon = Icon {
    name: "settings-gear",
    view: 24.0,
    // Eight even teeth around the centre.
    body: r#"<path d="M10.15 4.84 10.42 2.53A9.6 9.6 0 0 1 13.58 2.53L13.85 4.84A7.4 7.4 0 0 1 15.76 5.62L17.57 4.18A9.6 9.6 0 0 1 19.82 6.43L18.38 8.24A7.4 7.4 0 0 1 19.16 10.15L21.47 10.42A9.6 9.6 0 0 1 21.47 13.58L19.16 13.85A7.4 7.4 0 0 1 18.38 15.76L19.82 17.57A9.6 9.6 0 0 1 17.57 19.82L15.76 18.38A7.4 7.4 0 0 1 13.85 19.16L13.58 21.47A9.6 9.6 0 0 1 10.42 21.47L10.15 19.16A7.4 7.4 0 0 1 8.24 18.38L6.43 19.82A9.6 9.6 0 0 1 4.18 17.57L5.62 15.76A7.4 7.4 0 0 1 4.84 13.85L2.53 13.58A9.6 9.6 0 0 1 2.53 10.42L4.84 10.15A7.4 7.4 0 0 1 5.62 8.24L4.18 6.43A9.6 9.6 0 0 1 6.43 4.18L8.24 5.62A7.4 7.4 0 0 1 10.15 4.84Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" stroke-width="1.6"/>"#,
};
pub(super) const LOGOUT: Icon = Icon {
    name: "logout",
    view: 24.0,
    body: r#"<path d="M9 4H4v16h5m5-13 5 5-5 5m-6-5h11" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Page {
    #[default]
    Appearance,
    Notifications,
    Privacy,
    Transcription,
    Storage,
    Shortcuts,
    Mcp,
    Connection,
    Devices,
    Debug,
    About,
}
impl Page {
    pub(super) const ALL: [Self; 11] = [
        Self::Appearance,
        Self::Notifications,
        Self::Privacy,
        Self::Transcription,
        Self::Storage,
        Self::Shortcuts,
        Self::Mcp,
        Self::Connection,
        Self::Devices,
        Self::Debug,
        Self::About,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Privacy => "Privacy",
            Self::Transcription => "Transcription",
            Self::Storage => "Storage",
            Self::Shortcuts => "Shortcuts",
            Self::Mcp => "MCP",
            Self::Connection => "Connection mode",
            Self::Devices => "Sync devices",
            Self::Debug => "Debug",
            Self::About => "About",
        }
    }
}
#[derive(Default)]
pub(super) struct Panel {
    pub open: bool,
    pub page: Page,
    pub value: Settings,
    pub loading: bool,
    pub saving: bool,
    save_value: Option<Settings>,
    device: Option<DesktopSettings>,
    legacy_defaults: Option<DesktopSettings>,
    pub settings_revision: u64,
    pub report: Value,
    pub privacy: BTreeMap<String, String>,
    pub privacy_pending: bool,
    pub error: Option<String>,
    pub logout: bool,
    pub logging_out: bool,
    pub confirm_cache: bool,
    retention_menu: Option<&'static str>,
    /// The speech model whose Delete was pressed once and awaits confirmation.
    pub speech_delete: Option<&'static str>,
    /// `BRAZAP_MCP` override reported by the running service.
    pub mcp_override: Option<bool>,
    devices: Vec<String>,
    current_device: Option<String>,
    invitation: Option<(String, std::time::Instant)>,
    device_pending: bool,
}
impl State {
    pub(super) fn open_preferences(&mut self, tx: &mut Tx) {
        if !self.preferences.open {
            tx.instant();
        }
        self.close_search();
        self.preferences.open = true;
        self.preferences.retention_menu = None;
        tx.focus(self.preferences.page.tab_key(), tx.focus_visible());
        self.chat_filter_open = false;
        self.preferences.speech_delete = None;
        if !self.preferences.saving {
            self.preferences.value = self.snapshot.settings.clone();
        }
        self.sync_density_layout();
        self.preferences.loading = true;
        self.preferences.error = None;
        self.close_viewer();
        self.details = false;
        self.contact = None;
        self.stop_voice();
        self.request_preference("get", json!({}));
        if self.preferences.page == Page::Connection {
            self.connection = ConnectionPanel::new(&self.config);
        }
        if self.preferences.page == Page::Devices {
            self.preferences_page(Page::Devices);
        }
    }
    fn request_preference(&self, action: &'static str, args: Value) {
        let _ = self.tx.send(Command::Preferences(action, args));
    }

    fn begin_logout(&mut self) {
        if self.preferences.logging_out {
            return;
        }
        self.cancel_recording();
        self.cancel_attachments();
        self.stop_voice();
        self.close_viewer();
        self.preferences.logging_out = true;
        self.preferences.logout = false;
        self.preferences.open = false;
        self.preferences.confirm_cache = false;
        self.preferences.error = None;
        self.authenticated = false;
        self.selected = None;
        self.forwarding = None;
        self.clear_timeline();
        self.loading_chat = false;
        self.history_generation = self.history_generation.wrapping_add(1);
        self.history_focus = false;
        self.loading_older = false;
        self.loading_newer = false;
        self.reply = None;
        self.details = false;
        self.contact = None;
        self.diagnostics.open = false;
        self.picker.open = false;
        self.chat_search.clear();
        self.chat_search.open = false;
        self.qr = None;
        self.qr_payload = None;
        self.phone_mode = false;
        self.startup_error = None;
        self.error = None;
        self.chat_actions.clear();
        self.snapshot = crate::model::Snapshot {
            settings: self.preferences.value.clone(),
            ..Default::default()
        };
        // request_asset skips avatars whose version is recorded as loaded, so
        // the versions go with the images or a new pairing never loads them.
        self.avatars.clear();
        self.avatar_versions.clear();
        self.images.clear();
        self.image_order.clear();
        self.image_failures.clear();
        self.animations.clear();
        self.update_viewing();
        self.request_preference("logout", json!({}));
    }
    pub(super) fn merge_device_settings(&mut self, snapshot: &mut crate::model::Snapshot) {
        if self.config.connect.is_none() {
            return;
        }
        let settings = &mut snapshot.settings;
        if snapshot.revision < self.preferences.settings_revision {
            *settings = self.snapshot.settings.clone();
            return;
        }
        let defaults = DesktopSettings::from_settings(settings);
        self.preferences.legacy_defaults = Some(defaults.clone());
        if self.preferences.device.is_none() {
            match DesktopSettings::load(&self.config) {
                Ok(local) => self.preferences.device = local,
                Err(error) => {
                    log::warn!("Read desktop preferences: {error:#}");
                    return;
                }
            }
        }
        let mut local = self.preferences.device.clone().unwrap_or(defaults);
        local.channel = settings.update_channel;
        if self.preferences.device.as_ref() != Some(&local) {
            if let Err(error) = local.save(&self.config) {
                log::warn!("Save desktop preferences: {error:#}");
                self.preferences.error = Some("Could not save settings.".into());
            }
            self.preferences.device = Some(local.clone());
        }
        local.overlay(settings);
    }

    pub(super) fn edit_preferences(&mut self, change: impl FnOnce(&mut Settings)) {
        let previous = self.preferences.value.clone();
        change(&mut self.preferences.value);
        if previous == self.preferences.value {
            return;
        }
        self.preferences.error = None;
        if self.config.connect.is_some() {
            let mut local = DesktopSettings::from_settings(&self.preferences.value);
            local.channel = self.snapshot.settings.update_channel;
            if self.preferences.device.as_ref() != Some(&local) {
                if let Err(error) = local.save(&self.config) {
                    log::warn!("Save desktop preferences: {error:#}");
                    self.preferences.error = Some("Could not save settings.".into());
                    self.preferences.value = previous;
                    return;
                }
                local.overlay(&mut self.snapshot.settings);
                self.preferences.device = Some(local);
            }
        }
        self.sync_density_layout();
        self.sync_floating();
        if !self.preferences.saving {
            self.save_preferences();
        }
    }
    fn save_preferences(&mut self) {
        let mut value = self.preferences.value.clone();
        let (action, args) = if self.config.connect.is_some() {
            let patch = self.snapshot.settings.changes(&value);
            if patch == json!({}) {
                self.notice = Some(("Settings saved".into(), None));
                return;
            }
            if self.snapshot.updates.server_ready.is_some() {
                ("patch", patch)
            } else {
                if let Some(defaults) = &self.preferences.legacy_defaults {
                    defaults.overlay(&mut value);
                }
                ("save", json!(value))
            }
        } else {
            ("save", json!(value))
        };
        self.preferences.saving = true;
        self.preferences.save_value = Some(self.preferences.value.clone());
        self.request_preference(action, args);
    }
    pub(super) fn preferences_page(&mut self, page: Page) {
        if page == Page::Connection {
            self.connection = ConnectionPanel::new(&self.config);
        }
        self.preferences.page = page;
        self.preferences.retention_menu = None;
        self.preferences.invitation = None;
        self.sync_edit = rune::TextEdit::new("");
        if page == Page::Devices {
            self.request_preference("devices", json!({"action":"devices"}));
        }
        self.preferences.speech_delete = None;
        self.preferences.error = None;
        if page == Page::Privacy {
            self.preferences.privacy_pending = true;
            self.request_preference("privacy", json!({}));
        }
        if page == Page::Mcp {
            // The server may have restarted with a different OAuth origin.
            self.mcp.refresh_status();
        }
        if matches!(page, Page::Debug | Page::Storage) {
            self.request_preference("get", json!({}));
        }
    }
    pub(super) fn receive_preferences(&mut self, action: &str, result: Result<Value, String>) {
        if matches!(action, "devices" | "invite" | "revoke" | "approve") {
            self.preferences.device_pending = false;
            if !self.preferences.open || self.preferences.page != Page::Devices {
                return;
            }
            self.preferences.error = None;
            match result {
                Err(error) => self.preferences.error = Some(error),
                Ok(data) if action == "devices" => {
                    self.preferences.current_device = data["current"].as_str().map(str::to_owned);
                    self.preferences.devices =
                        serde_json::from_value(data["devices"].clone()).unwrap_or_default()
                }
                Ok(data) if action == "invite" => {
                    self.preferences.invitation = data["code"]
                        .as_str()
                        .map(|v| (v.into(), std::time::Instant::now()))
                }
                Ok(_) => self.preferences_page(Page::Devices),
            }
            return;
        }
        if action == "logout" {
            self.preferences.logging_out = false;
            if let Err(error) = result {
                self.error = Some(error);
            }
            // The background worker has cleared its selected chat as well.
            // Keep any QR that arrived while logout was finishing.
            let _ = self.tx.send(Command::Refresh);
            return;
        }
        if matches!(action, "save" | "patch") {
            self.preferences.saving = false;
            let Some(saved) = self.preferences.save_value.take() else {
                return;
            };
            let newer = self.preferences.value != saved;
            match result {
                Ok(value) => {
                    self.preferences.settings_revision = self
                        .preferences
                        .settings_revision
                        .max(value["revision"].as_u64().unwrap_or(0));
                    let mut accepted = serde_json::from_value(value["settings"].clone())
                        .unwrap_or_else(|_| saved.clone());
                    if let Some(local) = &self.preferences.device {
                        if self.snapshot.revision > self.preferences.settings_revision {
                            accepted = self.snapshot.settings.clone();
                        }
                        local.overlay(&mut accepted);
                        let pending = saved.changes(&self.preferences.value);
                        self.preferences.value = accepted
                            .patched(&pending)
                            .unwrap_or_else(|_| accepted.clone());
                    }
                    self.snapshot.settings = accepted;
                    if !newer {
                        self.notice = Some(("Settings saved".into(), None));
                    }
                }
                Err(error) => {
                    self.preferences.error = Some(error);
                    if !newer {
                        self.preferences.value = self.snapshot.settings.clone();
                    }
                }
            }
            self.sync_density_layout();
            if newer {
                self.save_preferences();
            }
            self.sync_floating();
            return;
        }
        if action == "speech_model" {
            match result {
                // The next snapshot shows the download or the new selection.
                Ok(_) => {
                    let _ = self.tx.send(Command::Refresh);
                }
                Err(error) => self.preferences.error = Some(error),
            }
            return;
        }
        match action {
            "get" => self.preferences.loading = false,
            "privacy" | "privacy_set" => self.preferences.privacy_pending = false,
            _ => {}
        }
        match result {
            Err(e) => {
                self.preferences.error = Some(e);
            }
            Ok(value) => match action {
                "get" => {
                    self.preferences.report = value["storage"].clone();
                    self.preferences.mcp_override = value["mcp"]["override"].as_bool();
                    // Remote preferences arrive on the revisioned snapshot stream.
                    if self.config.connect.is_none()
                        && !self.preferences.saving
                        && value["revision"].as_u64().unwrap_or(0)
                            >= self.preferences.settings_revision
                    {
                        if let Ok(settings) = serde_json::from_value(value["settings"].clone()) {
                            self.preferences.value = settings;
                            self.sync_density_layout();
                        }
                    }
                }
                "privacy" | "privacy_set" => {
                    if let Ok(p) = serde_json::from_value(value) {
                        self.preferences.privacy = p;
                    }
                    if action == "privacy_set" {
                        self.notice = Some(("Settings saved".into(), None));
                    }
                }
                "clear" => {
                    self.images.clear();
                    self.animations.clear();
                    self.avatars.clear();
                    self.avatar_versions.clear();
                    self.image_order.clear();
                    self.image_failures.clear();
                    self.preferences.confirm_cache = false;
                    self.notice = Some((
                        "Cache cleared. Saved messages and original attachments were kept.".into(),
                        None,
                    ));
                    self.request_preference("get", json!({}));
                }
                _ => {}
            },
        }
    }
}

/// The selected model's loading state or error, under the model picker.
fn transcription_status(s: &State) -> Option<String> {
    if !s.preferences.value.transcription.enabled {
        return None;
    }
    let engine = &s.snapshot.transcription;
    let selected =
        crate::transcription::SpeechModel::find(&s.preferences.value.transcription.model);
    // Settings saved a moment ago reach the snapshot on the next poll.
    if engine.status != "unsupported" && engine.model != selected.id {
        return None;
    }
    let model = || ("model", selected.title.to_owned());
    Some(match engine.status.as_str() {
        "loading" => super::locale::format("Loading {model}…", &[model()]),
        "error" | "unsupported" => super::locale::tr(
            engine
                .error
                .as_deref()
                .unwrap_or("Voice transcription is unavailable."),
        ),
        "idle" if !engine.downloaded && engine.progress.is_none() => super::locale::format(
            "{model} downloads the first time a voice message is transcribed.",
            &[model()],
        ),
        _ => return None,
    })
}

pub(super) struct ConnectionPanel {
    pub open: bool,
    remote: bool,
    address: rune::TextEdit,
    error: Option<&'static str>,
}

impl ConnectionPanel {
    pub(super) fn new(config: &crate::config::Config) -> Self {
        let server = config
            .connect
            .as_deref()
            .filter(|host| host.starts_with("wss://"));
        Self {
            remote: config.connect.is_some(),
            address: rune::TextEdit::new(server.unwrap_or_default()),
            open: false,
            error: None,
        }
    }
}

pub(super) fn connection_button(s: &State) -> El {
    let name = if s.config.connect.is_some() {
        "Connection mode"
    } else {
        "Connect to server"
    };
    choice(name, |s| {
        s.connection = ConnectionPanel::new(&s.config);
        s.connection.open = true;
        s.connection.remote = s.config.connect.is_none();
    })
    .pin(None, Some(18.0), Some(20.0), None)
}

pub(super) fn connection_view(s: &State) -> El {
    let p = &s.connection;
    let mut body =
        col()
            .gap(16.0)
            .child(section(
                "Connection mode",
                "Local is the default. Switching restarts Brazap and keeps each profile separate.",
            ))
            .child(
                choices("Connection mode")
                    .selected(usize::from(p.remote))
                    .items(["Local", "Remote server"].into_iter().enumerate().map(
                        |(index, name)| {
                            RadioItem::new(name, locale::tr(name))
                                .visual(option(name, p.remote == (index == 1)))
                        },
                    ))
                    .on_select(|s: &mut State, index, _| {
                        s.connection.remote = index == 1;
                        s.connection.error = None;
                    })
                    .build(),
            );
    if p.remote {
        body=body.child(label(super::locale::tr("Enter the server hostname or WSS address. New devices need an invitation or approval."),12.0,MUTED).wrap())
            .child(rune_kit::TextInput::new(&p.address)
                .width(None).placeholder("wss://brazap.example.org")
                .on_edit(|s:&mut State|&mut s.connection.address)
                .on_change(|s:&mut State,_|s.connection.error=None).build(kit()));
    } else {
        body = body.child(
            label(
                super::locale::tr("Run WhatsApp and store your history on this computer."),
                12.0,
                MUTED,
            )
            .wrap(),
        );
    }
    if let Some(error) = p.error {
        body = body.child(label(super::locale::tr(error), 12.0, DANGER).wrap());
    }
    let mut controls = row()
        .gap(12.0)
        .center_y()
        .child(button("Apply and restart", |s, tx| {
            let p = &mut s.connection;
            let host = if p.remote {
                let text = &p.address.text;
                let Ok(host) = crate::config::Config::wss_address(text) else {
                    p.error = Some("Enter a valid server address.");
                    return;
                };
                Some(host)
            } else {
                None
            };
            match s.config.switch_desktop(host.as_deref()) {
                Ok(true) => tx.quit(),
                Ok(false) => {
                    p.open = false;
                    s.notice = Some(("Settings saved".into(), None));
                }
                Err(e) => {
                    log::warn!("Could not switch desktop profile: {e}");
                    p.error = Some("Could not switch connection mode.");
                }
            }
        }));
    if p.open {
        controls = controls.child(choice("Cancel", |s| s.connection.open = false));
    }
    let panel = card(body.child(controls));
    if p.open {
        col()
            .w_full()
            .h_full()
            .center()
            .child(col().w(460.0).child(panel))
    } else {
        panel
    }
}

fn code_input(s: &State, placeholder: &str) -> El {
    rune_kit::TextInput::new(&s.sync_edit)
        .width(None)
        .placeholder(super::locale::tr(placeholder))
        .on_edit(|s: &mut State| &mut s.sync_edit)
        .build(kit())
}

fn copy_code(code: &str) -> El {
    let copy = code.to_owned();
    row()
        .w_full()
        .center_y()
        .gap(12.0)
        .child(label(code, 13.0, MINT).grow(1.0).min_w(0.0).wrap_anywhere())
        .child(icon_button(&glyphs::COPY, "Copy", move |_, tx| {
            tx.copy_rich(rune::ClipboardContent::new(copy.clone()))
        }))
}

pub(super) fn link_device(s: &State, id: &str) -> El {
    let mut panel=col().w(440.0).gap(16.0).padding(24.0).radius(20.0).fill(PANEL).border(1.0,BORDER)
        .child(title(super::locale::tr("Sync devices"),22.0))
        .child(label(s.config.connect.as_deref().unwrap_or_default(),13.0,MINT).wrap_anywhere())
        .child(label(super::locale::tr("Enter an invitation from the server or a linked device."),13.0,INK).wrap())
        .child(code_input(s,"Invitation code"))
        .child(label(super::locale::tr("Or approve this device code in Settings → Sync devices, then connect without an invitation."),12.0,MUTED).wrap())
        .child(copy_code(id));
    if let Some(error) = &s.startup_error {
        panel = panel.child(label(super::locale::tr(error), 12.0, DANGER).wrap());
    }
    col().w_full().h_full().center().child(
        panel.child(
            button("Connect to server", |s, _| {
                s.linking = true;
                let _ =
                    s.tx.send(Command::LinkDevice(s.sync_edit.text.trim().to_owned()));
            })
            .disabled(s.linking),
        ),
    )
}

fn devices(s: &State, body: El) -> El {
    let p = &s.preferences;
    let mut invite = col()
        .gap(12.0)
        .child(
            label(
                super::locale::tr(
                    "Invitations work once for five minutes. A new code replaces the previous one.",
                ),
                12.0,
                MUTED,
            )
            .wrap(),
        )
        .child(
            button("Generate invitation", |s, _| {
                s.preferences.device_pending = true;
                s.request_preference("invite", json!({"action":"invite"}));
            })
            .disabled(p.device_pending)
            .opacity(if p.device_pending { 0.5 } else { 1.0 }),
        );
    if let Some((code, at)) = &p.invitation
        && at.elapsed().as_secs() < 300
    {
        invite = invite.child(copy_code(code));
    }
    let disabled = p.device_pending || s.sync_edit.text.trim().len() != 64;
    let approval = col()
        .gap(12.0)
        .child(title(locale::tr("Device code"), 13.0))
        .child(code_input(s, "Device code"))
        .child(
            secondary("Approve device", |s| {
                s.preferences.device_pending = true;
                s.request_preference(
                    "approve",
                    json!({"action":"approve","id":s.sync_edit.text.trim()}),
                );
            })
            .disabled(disabled)
            .opacity(if disabled { 0.5 } else { 1.0 }),
        );
    let mut body = body
        .child(section("Sync devices", "Linked devices have full access to this server, including messages and device management."))
        .child(card(invite))
        .child(card(approval));
    for id in &p.devices {
        let target = id.clone();
        body = body.child(card(
            row()
                .center_y()
                .gap(12.0)
                .child(label(id, 12.0, INK).min_w(0.0).grow(1.0).wrap_anywhere())
                .child(if p.current_device.as_ref() == Some(id) {
                    label(super::locale::tr("This device"), 12.0, MINT)
                } else {
                    secondary("Revoke", move |s| {
                        s.preferences.device_pending = true;
                        s.request_preference("revoke", json!({"action":"revoke","id":target}));
                    })
                    .color(DANGER)
                    .disabled(p.device_pending)
                    .opacity(if p.device_pending { 0.5 } else { 1.0 })
                }),
        ));
    }
    body
}

pub(super) fn section(name: &str, description: &str) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(title(super::locale::tr(name), 22.0).wrap_anywhere())
        .child(label(super::locale::tr(description), 12.0, MUTED).wrap())
}
pub(super) fn card(body: El) -> El {
    body.w_full()
        .padding(16.0)
        .radius(14.0)
        .fill(Color::WHITE.alpha(0.025))
        .border(1.0, BORDER)
}
pub(super) fn toggle(
    name: &str,
    description: &str,
    on: bool,
    change: impl Fn(&mut Settings) + 'static,
) -> El {
    card(toggle_row(name, description, on, change))
}

fn group(rows: impl IntoIterator<Item = El>) -> El {
    let mut list = col().gap(16.0);
    for (index, row) in rows.into_iter().enumerate() {
        if index != 0 {
            list = list.child(el().w_full().h(1.0).fill(BORDER));
        }
        list = list.child(row);
    }
    card(list)
}

fn toggle_row(
    name: &str,
    description: &str,
    on: bool,
    change: impl Fn(&mut Settings) + 'static,
) -> El {
    row()
        .w_full()
        .gap(18.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(title(locale::tr(name), 13.0).wrap_anywhere())
                .child(label(locale::tr(description), 12.0, MUTED).wrap()),
        )
        .child(
            Switch::new(on)
                .label(super::locale::tr(name))
                .hide_label()
                .on_toggle(move |s: &mut State| s.edit_preferences(&change))
                .build(kit())
                .description(locale::tr(description))
                .min_h(32.0)
                .px(4.0),
        )
}
fn secondary(name: &str, action: impl Fn(&mut State) + 'static) -> El {
    choice(name, action)
        .font(locale::style(13.0, 560.0))
        .min_h(38.0)
        .wrap()
}

fn choices(name: &str) -> RadioGroup {
    RadioGroup::new(format!("settings-options-{name}"))
        .label(locale::tr(name))
        .container(row().w_full().gap(8.0).flex_wrap())
}

fn option_surface(body: El, selected: bool) -> El {
    body.px(12.0)
        .py(10.0)
        .radius(9.0)
        .fill(if selected {
            MINT.alpha(0.1)
        } else {
            Color::WHITE.alpha(0.025)
        })
        .border(
            1.0,
            if selected {
                MINT.alpha(0.44)
            } else {
                CONTROL_BORDER
            },
        )
        .cursor(rune::Cursor::Pointer)
        .focus_ring(1.5, -1.5, MINT)
        .hover(if selected {
            MINT.alpha(0.16)
        } else {
            Color::WHITE.alpha(0.06)
        })
        .press(Color::WHITE.alpha(0.10))
        .motion(motion::SNAP)
}

fn option(name: &str, selected: bool) -> El {
    option_surface(
        label(locale::tr(name), 12.0, if selected { MINT } else { INK }),
        selected,
    )
}

fn choice(name: &str, action: impl Fn(&mut State) + 'static) -> El {
    option(name, false)
        .role("button")
        .label(locale::tr(name))
        .focusable(true)
        .press_on_return()
        .on_press(action)
}

const TRASH: Icon = Icon {
    name: "speech-model-delete",
    view: 24.0,
    body: r#"<path d="M4 7h16M10 11v6m4-6v6M6 7l1 13h10l1-13M9 7V4h6v3" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const DOWNLOAD: Icon = Icon {
    name: "speech-model-download",
    view: 24.0,
    body: r#"<path d="M12 4v11m-5-5 5 5 5-5M5 20h14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const DANGER: Color = Color {
    r: 0.95,
    g: 0.33,
    b: 0.33,
    a: 1.0,
};

/// A download size the way people read it: `85 MB`.
fn model_size(bytes: u64) -> String {
    format!("{} MB", (bytes as f64 / 1_000_000.0).round())
}

fn speech_action(s: &mut State, id: &'static str, action: &'static str) {
    s.preferences.speech_delete = None;
    s.preferences.error = None;
    s.request_preference(
        "speech_model",
        json!({"name": "speech_model", "arguments": {"id": id, "action": action}}),
    );
}

/// A small text button in a model row.
fn model_button(name: String, color: Color, action: impl Fn(&mut State) + 'static) -> El {
    row()
        .h(28.0)
        .px(11.0)
        .gap(5.0)
        .center()
        .radius(8.0)
        .fill(Color::WHITE.alpha(0.04))
        .border(1.0, CONTROL_BORDER)
        .role("button")
        .label(name.clone())
        .hover(Color::WHITE.alpha(0.08))
        .press(Color::WHITE.alpha(0.12))
        .motion(rune::tok::motion::SNAPPY)
        .on_press(action)
        .child(label(name, 11.0, color).font(super::locale::style(11.0, 600.0)))
}

/// One catalog model: its name and role, size and languages, what it is
/// good at, and its state on the right: download, progress with cancel,
/// use and delete, or in use. Mirrors Hex's model picker list
/// (`rune_ui/picker/list.rs`), compacted for a settings card.
fn model_row(s: &State, model: &'static crate::transcription::SpeechModel, width: f32) -> El {
    let engine = &s.snapshot.transcription;
    let state = engine.models.iter().find(|m| m.id == model.id);
    let downloaded = state.is_some_and(|m| m.downloaded);
    let progress = state.and_then(|m| m.progress);
    let selected = s.preferences.value.transcription.model == model.id;
    let size = model_size(model.bytes);
    let languages = if model.id == "parakeet-v3" {
        super::locale::format(
            "{count} European languages",
            &[("count", model.languages.to_string())],
        )
    } else {
        super::locale::format(
            "{count} languages",
            &[("count", model.languages.to_string())],
        )
    };
    let mut copy = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(3.0)
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .center_y()
                .child(title(model.title, 13.0).wrap())
                .child(
                    label(
                        super::locale::tr(model.role),
                        11.0,
                        if selected { MINT } else { MUTED },
                    )
                    .wrap(),
                ),
        )
        .child(label(format!("{size} · {languages}"), 11.0, MUTED).wrap())
        .child(label(super::locale::tr(model.detail), 11.0, INK.alpha(0.7)).wrap());
    if let Some(credit) = model.attribution {
        copy = copy.child(label(super::locale::tr(credit), 10.0, MUTED).wrap());
    }
    if let Some(error) = state.and_then(|m| m.error.as_deref()) {
        copy = copy.child(label(super::locale::tr(error), 11.0, DANGER).wrap());
    }
    let id = model.id;
    let mut actions = row().gap(8.0).center_y().flex_wrap();
    if let Some(percent) = progress {
        let fraction = percent.min(100) as f32 / 100.0;
        actions = actions
            .child(
                col()
                    .w(locale::scale(120.0))
                    .gap(5.0)
                    .child(
                        row()
                            .gap(4.0)
                            .child(label(format!("{percent}%"), 11.0, INK))
                            .child(label(
                                super::locale::format("of {size}", &[("size", size.clone())]),
                                11.0,
                                MUTED,
                            )),
                    )
                    .child(
                        el().w_full()
                            .h(5.0)
                            .radius(999.0)
                            .fill(Color::WHITE.alpha(0.08))
                            .child(
                                el().w_frac(fraction)
                                    .h_full()
                                    .radius(999.0)
                                    .fill(MINT)
                                    .motion(rune::tok::motion::SNAPPY),
                            ),
                    ),
            )
            .child(
                el().size(26.0, 26.0)
                    .center()
                    .radius(8.0)
                    .role("button")
                    .label(super::locale::tr("Cancel download"))
                    .help(super::locale::tr("Cancel download"))
                    .hover(Color::WHITE.alpha(0.08))
                    .on_press(move |s: &mut State| speech_action(s, id, "cancel"))
                    .child(icon(&glyphs::CLOSE, 14.0).color(MUTED)),
            );
    } else if selected {
        // The selected model downloads with the first voice message, so it never
        // needs a download button of its own.
        let mut status = row()
            .gap(7.0)
            .center_y()
            .child(
                el().size(7.0, 7.0)
                    .radius(4.0)
                    .fill(if downloaded { MINT } else { MUTED }),
            )
            .child(label(super::locale::tr("In use"), 12.0, INK));
        if !downloaded {
            status = status.help(super::locale::tr(
                "Downloads with the first voice message to transcribe",
            ));
        }
        actions = actions.child(status);
    } else if downloaded {
        if s.preferences.speech_delete == Some(id) {
            actions = actions.child(model_button(
                super::locale::format("Delete {size}?", &[("size", size.clone())]),
                DANGER,
                move |s: &mut State| speech_action(s, id, "delete"),
            ));
        } else {
            actions = actions.child(
                el().size(28.0, 28.0)
                    .center()
                    .radius(8.0)
                    .role("button")
                    .label(super::locale::tr("Delete"))
                    .help(locale::tr(if s.config.connect.is_some() {
                        "Delete this model from the server"
                    } else {
                        "Delete this model from this computer"
                    }))
                    .hover(Color::WHITE.alpha(0.08))
                    .on_press(move |s: &mut State| s.preferences.speech_delete = Some(id))
                    .child(icon(&TRASH, 15.0).color(MUTED)),
            );
        }
        actions = actions.child(model_button(
            super::locale::tr("Use"),
            MINT,
            move |s: &mut State| speech_action(s, id, "choose"),
        ));
    } else {
        let name = super::locale::format("Download {size}", &[("size", size.clone())]);
        actions = actions.child(
            row()
                .h(28.0)
                .px(11.0)
                .gap(5.0)
                .center()
                .radius(8.0)
                .fill(Color::WHITE.alpha(0.04))
                .border(1.0, CONTROL_BORDER)
                .role("button")
                .label(name.clone())
                .hover(Color::WHITE.alpha(0.08))
                .press(Color::WHITE.alpha(0.12))
                .motion(rune::tok::motion::SNAPPY)
                .on_press(move |s: &mut State| speech_action(s, id, "choose"))
                .child(icon(&DOWNLOAD, 13.0).color(MINT))
                .child(label(name, 11.0, MINT).font(super::locale::style(11.0, 600.0))),
        );
    }
    let layout = if width < locale::scale(470.0) {
        col().gap(10.0)
    } else {
        row().gap(14.0).center_y()
    };
    layout
        .key(format!("speech-model-{id}"))
        .w_full()
        .py(12.0)
        .child(copy)
        .child(actions)
}

fn retention_label(days: u32) -> &'static str {
    match days {
        0 => "Never delete",
        1 => "1 day",
        3 => "3 days",
        7 => "1 week",
        14 => "2 weeks",
        30 => "1 month",
        90 => "3 months",
        _ => "Custom",
    }
}
fn set_retention(settings: &mut Settings, kind: &str, days: u32) {
    let retention = &mut settings.storage.retention;
    match kind {
        "Photos" => retention.photos = days,
        "Videos" => retention.videos = days,
        "Stickers" => retention.stickers = days,
        "Audio" => retention.audio = days,
        _ => {}
    }
}

pub(super) fn view(s: &State, width: f32, reduced_motion: bool, layer: &mut Vec<El>) -> El {
    let slim = width < locale::scale(610.0);
    let inset = if slim { 16.0 } else { 24.0 };
    let content_width = (width - navigation::width(slim)).min(740.0) - inset * 2.0;
    let p = &s.preferences.value;
    let mut body = col().w_full().max_w(740.0).padding(inset).gap(16.0);
    match s.preferences.page {
        Page::Appearance => body = appearance::view(s, body),
        Page::Notifications => {
            body = body
                .child(section(
                    "Notifications",
                    "Choose which notifications appear on this device.",
                ))
                .child(group([
                    toggle_row(
                        "Desktop notifications",
                        "Show new message notifications.",
                        p.notifications.enabled,
                        |p| p.notifications.enabled = !p.notifications.enabled,
                    ),
                    toggle_row(
                        "Notification sound",
                        "Play a sound when a notification arrives.",
                        p.notifications.sound,
                        |p| p.notifications.sound = !p.notifications.sound,
                    ),
                    toggle_row(
                        "Message previews",
                        "Include the sender and message content in notifications.",
                        p.notifications.preview,
                        |p| p.notifications.preview = !p.notifications.preview,
                    ),
                ]));
            #[cfg(target_os = "windows")]
            {
                body = body.child(
                    label(
                        super::locale::tr(
                            "Windows Focus Assist and system notification settings also apply.",
                        ),
                        11.0,
                        MUTED,
                    )
                    .wrap(),
                );
            }
        }
        Page::Privacy => {
            body = body
                .child(section(
                    "Privacy",
                    if s.config.connect.is_some() {
                        "These controls are shared by devices on this server. WhatsApp settings apply to your account."
                    } else {
                        "Local controls apply to this device. WhatsApp settings apply to your account."
                    },
                ))
                .child(group([
                    toggle_row(
                        "Keep deleted messages visible",
                        "Retain the content and mark messages deleted on WhatsApp.",
                        p.privacy.retain_deleted,
                        |p| p.privacy.retain_deleted = !p.privacy.retain_deleted,
                    ),
                    toggle_row(
                        "Send read receipts",
                        "Mark messages read on WhatsApp when opening a chat.",
                        p.privacy.send_read_receipts,
                        |p| p.privacy.send_read_receipts = !p.privacy.send_read_receipts,
                    ),
                    toggle_row(
                        "Send typing indicator",
                        "Let others know when you are writing.",
                        p.privacy.send_typing,
                        |p| p.privacy.send_typing = !p.privacy.send_typing,
                    ),
                    toggle_row(
                        "Announce online presence",
                        "Report this device as online while the app window is in use. WhatsApp only tells a device that is online when contacts are online or were last seen.",
                        p.privacy.show_online,
                        |p| p.privacy.show_online = !p.privacy.show_online,
                    ),
                ]));
            body = body.child(title(locale::tr("WhatsApp account"), 17.0).wrap());
            if !s.preferences.privacy_pending
                && s.preferences.privacy.is_empty()
                && s.preferences.error.is_none()
            {
                body = body.child(label(locale::tr("Account privacy settings are unavailable. You can manage them in WhatsApp on your phone."), 12.0, MUTED).wrap());
            }
            if s.preferences.privacy_pending {
                body = body.child(
                    label(locale::tr("Loading…"), 12.0, MUTED)
                        .key("privacy-loading")
                        .role("status")
                        .live_region(rune::LiveRegion::Polite),
                );
            }
            for (category, current) in &s.preferences.privacy {
                let (name, options): (&str, &[&str]) = match category.as_str() {
                    "last" => ("Last seen", &["all", "contacts", "none"]),
                    "online" => ("Online", &["all", "match_last_seen"]),
                    "profile" => ("Profile photo", &["all", "contacts", "none"]),
                    "status" => ("About", &["all", "contacts", "none"]),
                    "groupadd" => ("Who can add me to groups", &["all", "contacts", "none"]),
                    "readreceipts" => ("Account read receipts", &["all", "none"]),
                    "calladd" => ("Who can call me", &["all", "known", "contacts"]),
                    "messages" => ("Who can message me", &["all", "contacts"]),
                    "defense" => ("Strict account protection", &["off", "on_standard"]),
                    _ => continue,
                };
                let mut line = col()
                    .key(format!("privacy-{category}"))
                    .gap(10.0)
                    .child(title(locale::tr(name), 13.0).wrap());
                if current == "contact_blacklist" {
                    line = line.child(
                        label(
                            super::locale::tr(
                                "My contacts except… (manage exclusions on your phone)",
                            ),
                            11.0,
                            MUTED,
                        )
                        .wrap(),
                    );
                }
                let mut group = choices(name).selected_id(Some(current));
                for &value in options {
                    let display = match value {
                        "all" => "Everyone",
                        "contacts" => "My contacts",
                        "none" => "Nobody",
                        "match_last_seen" => "Same as last seen",
                        "known" => "Known contacts",
                        "off" => "Off",
                        "on_standard" => "On",
                        _ => value,
                    };
                    group = group.item(
                        RadioItem::new(value, locale::tr(display))
                            .visual(option(display, current == value)),
                    );
                }
                let category = category.clone();
                line = line.child(
                    group
                        .disabled(s.preferences.privacy_pending)
                        .on_select(move |s: &mut State, _, value| {
                            if s.preferences.privacy_pending {
                                return;
                            }
                            s.preferences.privacy_pending = true;
                            s.preferences.error = None;
                            s.request_preference(
                                "privacy_set",
                                json!({"category":category,"value":value}),
                            );
                        })
                        .build(),
                );
                body = body.child(card(line));
            }
        }
        Page::Transcription => {
            body = body
                .child(section(
                    "Transcription",
                    if s.config.connect.is_some() {
                        "Your Brazap server transcribes voice messages and stores the transcripts."
                    } else {
                        "Voice messages are converted to text on this computer. Audio never leaves your device."
                    },
                ))
                .child(toggle(
                    "Transcribe voice messages",
                    "Convert voice messages on screen and new ones you receive to text. The speech model downloads the first time.",
                    p.transcription.enabled,
                    |p| p.transcription.enabled = !p.transcription.enabled,
                ));
            if p.transcription.enabled {
                let mut models = col()
                    .gap(4.0)
                    .child(title(super::locale::tr("Speech model"), 13.0))
                    .child(
                        label(
                            super::locale::tr(if s.config.connect.is_some() {
                                "Only the selected model is kept on the server."
                            } else {
                                "Larger models understand more but transcribe more slowly. A model you choose downloads first; the current one keeps working until it is ready. Only the model in use is kept on this computer."
                            }),
                            11.0,
                            MUTED,
                        )
                        .wrap(),
                    );
                for (index, model) in crate::transcription::MODELS.iter().enumerate() {
                    if index > 0 {
                        models = models.child(el().w_full().h(1.0).fill(BORDER));
                    }
                    models = models.child(model_row(s, model, content_width));
                }
                if let Some(status) = transcription_status(s) {
                    models = models.child(label(status, 11.0, MUTED).wrap());
                }
                body = body.child(card(models)).child(toggle(
                    "Show re-transcribe button",
                    "Show a button on this device to transcribe a message again with the selected model.",
                    p.transcription.retranscribe,
                    |p| p.transcription.retranscribe = !p.transcription.retranscribe,
                ));
            }
        }
        Page::Storage => {
            body = body.child(section(
                "Storage",
                if s.config.connect.is_some() {
                    "Choose how long downloaded media stays on the server after you last opened it."
                } else {
                    "Choose how long downloaded media stays on this device after you last opened it."
                },
            ));
            let retention = &p.storage.retention;
            let rows = [
                ("Photos", retention.photos, &MEDIA),
                ("Videos", retention.videos, &super::calling::VIDEO),
                ("Stickers", retention.stickers, &STICKER),
                ("Audio", retention.audio, &glyphs::MIC),
            ]
            .map(|(name, days, glyph)| {
                let options = crate::settings::RETENTION_CHOICES.map(|value| {
                    rune_kit::SelectOption::new(
                        value.to_string(),
                        locale::tr(retention_label(value)),
                    )
                });
                let select = rune_kit::Select::options(format!("retention-{name}"), options)
                    .label(locale::tr(name))
                    .current(Some(&days.to_string()))
                    .current_label(Some(locale::tr(retention_label(days))))
                    .appearance(rune_kit::SelectAppearance::Field)
                    .width(locale::scale(144.0))
                    .control_size(rune_kit::ControlSize::ExtraLarge)
                    .open(s.preferences.retention_menu == Some(name))
                    .on_toggle(move |s: &mut State| {
                        s.preferences.retention_menu =
                            (s.preferences.retention_menu != Some(name)).then_some(name);
                    })
                    .on_close(|s: &mut State| s.preferences.retention_menu = None)
                    .on_choose(move |s: &mut State, id, _| {
                        s.preferences.retention_menu = None;
                        if let Ok(days) = id.parse() {
                            s.edit_preferences(|p| set_retention(p, name, days));
                        }
                    })
                    .build(kit(), layer);
                row()
                    .center_y()
                    .flex_wrap()
                    .gap(12.0)
                    .child(
                        row()
                            .grow(1.0)
                            .gap(10.0)
                            .center_y()
                            .child(icon(glyph, 18.0).color(MUTED).a11y_hidden())
                            .child(title(locale::tr(name), 13.0)),
                    )
                    .child(select)
            });
            body = body.child(group(rows));
            body = body.child(
                label(
                    super::locale::tr("Messages, chat history and their original data are always kept. Removed media is downloaded again when you open it, as long as WhatsApp or your phone still has it. Files are not kept on this device: you choose where to save each one when you download it."),
                    11.0,
                    MUTED,
                )
                .wrap(),
            );
            let report = &s.preferences.report;
            body = body.child(
                label(
                    super::locale::format(
                        "Database {size} · {free} can be released",
                        &[
                            (
                                "size",
                                bytes(report["database_bytes"].as_u64().unwrap_or(0)),
                            ),
                            (
                                "free",
                                bytes(report["reclaimable_bytes"].as_u64().unwrap_or(0)),
                            ),
                        ],
                    ),
                    11.0,
                    MUTED,
                )
                .wrap(),
            );
        }
        Page::Shortcuts => {
            body = shortcuts::view(body);
        }
        Page::Mcp => {
            body = super::mcp::view(s, body);
        }
        Page::Devices => body = devices(s, body),
        Page::Connection => body = body.child(connection_view(s)),
        Page::Debug => {
            body = body
                .child(section(
                    "Debug",
                    "Storage, local files, and live memory diagnostics.",
                ))
                .child(button("Open memory diagnostics", |s, _| {
                    s.diagnostics.open = true;
                    s.diagnostics.next_sample = 0.0;
                }));
            let report = &s.preferences.report;
            if let Some(items) = report["items"].as_array().filter(|items| !items.is_empty()) {
                body = body.child(
                    group(items.iter().map(|item| {
                        let kind = item["kind"].as_str().unwrap_or("Other");
                        row()
                            .center_y()
                            .flex_wrap()
                            .gap(8.0)
                            .child(title(locale::tr(kind), 13.0).grow(1.0).wrap())
                            .child(label(
                                match item["count"].as_u64().unwrap_or(0) {
                                    0 => bytes(item["bytes"].as_u64().unwrap_or(0)),
                                    count => format!(
                                        "{count} · {}",
                                        bytes(item["bytes"].as_u64().unwrap_or(0))
                                    ),
                                },
                                12.0,
                                MUTED,
                            ))
                    }))
                    .key("diagnostics-storage"),
                );
            }
            body = body.child(label(
                format!(
                    "SQLite {} · WAL {}",
                    bytes(report["database_bytes"].as_u64().unwrap_or(0)),
                    bytes(report["wal_bytes"].as_u64().unwrap_or(0))
                ),
                12.0,
                MUTED,
            ));
            let mut folders = row().flex_wrap().gap(8.0);
            for (key, name) in [
                ("data_dir", "Open data folder"),
                ("logs_dir", "Open logs folder"),
                ("cache_dir", "Open cache folder"),
            ] {
                let path = report[key].as_str().unwrap_or("").to_owned();
                let missing = path.is_empty();
                folders = folders.child(
                    secondary(name, move |s| {
                        if let Err(e) = open_folder(&path) {
                            s.preferences.error = Some(e.to_string());
                        }
                    })
                    .disabled(missing)
                    .opacity(if missing { 0.5 } else { 1.0 }),
                );
            }
            body = body.child(folders)
                .child(secondary("Refresh storage", |s| s.request_preference("get", json!({}))))
                .child(el().w_full().h(1.0).fill(BORDER))
                .child(label(locale::tr("Clears thumbnails and avatars. Saved messages and original media stay in SQLite."), 12.0, MUTED).wrap())
                .child(secondary("Clear cache", |s| s.preferences.confirm_cache = true).color(DANGER));
        }
        Page::About => body = body.child(about::view(s, content_width)),
    }
    let page = s.preferences.page;
    let transition = if reduced_motion {
        Transition::identity()
    } else {
        Transition::offset(0.0, 6.0).combined(Transition::opacity())
    };
    // Swap one scroll viewport. Retiring the previous page immediately keeps
    // its text and controls from showing through the new page during a switch.
    let content = col()
        .key("settings-content")
        .role("tabpanel")
        .labelled_by(page.tab_key())
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(
            col()
                .key(format!("settings-{}", page.name()))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .transition(transition)
                .transition_motion(motion::SNAP, rune::Anim::INSTANT)
                .enter_in_instant()
                .child(body),
        );
    let mut header = row()
        .min_h(64.0)
        .px(inset)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], BORDER)
        .child(
            title(locale::tr("Settings"), 19.0)
                .min_w(0.0)
                .grow(1.0)
                .truncate(),
        );
    let saved = s
        .notice
        .as_ref()
        .is_some_and(|(notice, _)| notice == "Settings saved");
    if s.preferences.error.is_none() && (s.preferences.saving || saved || s.preferences.loading) {
        let status = if s.preferences.saving {
            "Saving…"
        } else if saved {
            "Settings saved"
        } else {
            "Loading…"
        };
        let mut feedback = row()
            .key("settings-progress")
            .center_y()
            .gap(6.0)
            .role("status")
            .live_region(rune::LiveRegion::Polite)
            .label(locale::tr(status));
        if status == "Settings saved" {
            feedback = feedback.child(icon(&glyphs::CHECK, 16.0).color(MINT));
        } else if width < locale::scale(380.0) {
            feedback = feedback.child(icon(&CLOCK, 16.0).color(MUTED).help(locale::tr(status)));
        }
        if width >= locale::scale(380.0) {
            feedback = feedback.child(label(locale::tr(status), 12.0, MUTED));
        }
        header = header.child(feedback);
    }
    let mut root = col().w_full().h_full().child(
        header.child(
            icon_button(&glyphs::CLOSE, "Close settings", |s, tx| {
                s.preferences.open = false;
                tx.focus("settings", false);
                tx.instant();
            })
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, -1.0, MINT),
        ),
    );
    if let Some(error) = &s.preferences.error {
        root = root.child(
            row()
                .key("settings-error")
                .w_full()
                .px(inset)
                .py(8.0)
                .center_y()
                .gap(12.0)
                .fill(DANGER.alpha(0.08))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .max_h(96.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(
                            label(locale::tr(error), 13.0, DANGER)
                                .wrap_anywhere()
                                .role("alert")
                                .live_region(rune::LiveRegion::Assertive),
                        ),
                )
                .child(icon_button(&glyphs::CLOSE, "Dismiss error", |s, _| {
                    s.preferences.error = None
                })),
        );
    }
    root.child(
        row()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .key("settings-workspace")
            .child(navigation::view(s, slim))
            .child(content),
    )
}
fn bytes(n: u64) -> String {
    format!("{:.1} MiB", n as f64 / 1048576.0)
}
fn open_folder(path: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!path.is_empty(), "Folder is not available yet");
    std::fs::create_dir_all(path)?;
    #[cfg(target_os = "windows")]
    let program = "explorer.exe";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(path).spawn()?;
    Ok(())
}
fn dismiss_confirmation(s: &mut State) {
    if !s.preferences.logging_out {
        s.preferences.logout = false;
        s.preferences.confirm_cache = false;
    }
}

pub(super) fn confirmation(s: &State) -> Option<El> {
    let logout = s.preferences.logout;
    if !logout && !s.preferences.confirm_cache {
        return None;
    }
    let busy = s.preferences.logging_out;
    let content = col()
        .w(410.0)
        .padding(26.0)
        .gap(18.0)
        .child(title(
            super::locale::tr(if logout { "Log out?" } else { "Clear cache?" }),
            22.0,
        ))
        .child(
            label(
                super::locale::tr(if logout && s.config.connect.is_some() {
                    "Unlink the server from WhatsApp. Your saved history stays on the server."
                } else if logout {
                    "Unlink this device from WhatsApp. Your saved history stays on this computer."
                } else {
                    "Remove cached avatars and previews? They will download again when needed."
                }),
                13.0,
                MUTED,
            )
            .wrap(),
        )
        .child(
            row()
                .flex_wrap()
                .justify_end()
                .gap(12.0)
                .child(
                    secondary("Cancel", dismiss_confirmation)
                        .key("settings-cancel")
                        .tab_always(true)
                        .autofocus(),
                )
                .child(
                    secondary(
                        if busy {
                            "Logging out…"
                        } else if logout {
                            "Log out"
                        } else {
                            "Clear cache"
                        },
                        move |s| {
                            if s.preferences.logging_out {
                                return;
                            }
                            if logout {
                                s.begin_logout();
                            } else {
                                s.preferences.confirm_cache = false;
                                s.request_preference("clear", json!({}));
                            }
                        },
                    )
                    .key("settings-confirm")
                    .tab_always(true)
                    .disabled(busy)
                    .color(DANGER)
                    .fill(DANGER.alpha(0.1))
                    .border(1.0, DANGER.alpha(0.35))
                    .hover(DANGER.alpha(0.18)),
                ),
        )
        .children(
            s.preferences
                .error
                .as_ref()
                .map(|e| label(locale::tr(e), 12.0, DANGER).wrap_anywhere()),
        )
        .on_press(|_: &mut State| {});
    Some(
        el().key("settings-confirmation")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .fill(Color::BLACK.alpha(0.72))
            .role("dialog")
            .label(super::locale::tr(
                &(if logout { "Log out" } else { "Clear cache" }),
            ))
            .modal(false, dismiss_confirmation)
            .on_press(dismiss_confirmation)
            .child(glass(content)),
    )
}
