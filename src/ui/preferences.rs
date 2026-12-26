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
mod devices;
pub(super) use devices::{device_modal, link_device};
mod appearance;
mod navigation;
pub(super) mod notifications;
pub(super) mod search;
use search::target;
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
    Calls,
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
    pub(super) const ALL: [Self; 12] = [
        Self::Appearance,
        Self::Notifications,
        Self::Calls,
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
            Self::Calls => "Calls",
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
    search: search::Search,
    pub page: Page,
    pub value: Settings,
    pub loading: bool,
    pub saving: bool,
    save_value: Option<Settings>,
    device: Option<DesktopSettings>,
    legacy_defaults: Option<DesktopSettings>,
    pub settings_revision: u64,
    /// Storage sizes. `items` is null until the itemized sizes arrive.
    report: Value,
    usage_pending: bool,
    /// The sizes being read may predate a later refresh.
    usage_stale: bool,
    pub privacy: BTreeMap<String, String>,
    pub privacy_pending: bool,
    pub error: Option<String>,
    pub logout: bool,
    pub logging_out: bool,
    pub confirm_cache: bool,
    pub(super) select_menu: Option<&'static str>,
    /// `BRAZAP_MCP` override reported by the running service.
    pub mcp_override: Option<bool>,
    devices: Vec<String>,
    names: BTreeMap<String, String>,
    invitation_open: bool,
    show_id: bool,
    pub decision_error: bool,
    deciding: bool,
    pub tools_open: bool,
    pub tool_collapsed: [bool; 2],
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
        self.preferences.search = Default::default();
        self.preferences.open = true;
        self.preferences.select_menu = None;
        tx.focus(self.preferences.page.tab_key(), tx.focus_visible());
        self.chat_filter_open = false;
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
        self.request_settings();
        if self.preferences.page == Page::Connection {
            self.connection = ConnectionPanel::new(&self.config);
        }
        if self.preferences.page == Page::Devices {
            self.preferences_page(Page::Devices);
        }
    }
    fn request_settings(&self) {
        self.request_preference("get", json!({"usage": false}));
    }
    /// Itemized sizes, shown on the Debug page. Read them once in advance, then
    /// only while that page is open. One request at a time: it can take seconds
    /// and holds one of a remote desktop's few channels.
    fn request_usage(&mut self) {
        let shown = self.preferences.open && self.preferences.page == Page::Debug;
        if !shown && listed_items(&self.preferences.report).is_some() {
            return;
        }
        if self.preferences.usage_pending {
            self.preferences.usage_stale = true;
            return;
        }
        self.preferences.usage_pending = true;
        self.preferences.usage_stale = false;
        self.request_preference("usage", json!({"usage": true}));
    }
    fn receive_report(&mut self, mut report: Value) {
        // Keep the listed sizes on screen until the new ones arrive. Servers up
        // to 0.1.37 send them with every reply.
        let itemized = report["items"].is_array();
        if !itemized && let Some(items) = listed_items(&self.preferences.report) {
            report["items"] = json!(items);
        }
        self.preferences.report = report;
        if !itemized {
            self.request_usage();
        }
    }
    fn request_preference(&self, action: &'static str, args: Value) {
        let _ = self.tx.send(Command::Preferences(action, args));
    }

    fn begin_logout(&mut self) {
        if self.preferences.logging_out {
            return;
        }
        self.clear_delivery_state();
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
        // Keep the server's values only for legacy whole-object saves. New
        // desktops use the same per-device defaults as the alert worker.
        self.preferences.legacy_defaults = Some(DesktopSettings::from_settings(settings));
        if self.preferences.device.is_none() {
            match DesktopSettings::load(&self.config) {
                Ok(local) => self.preferences.device = local,
                Err(error) => {
                    log::warn!("Read desktop preferences: {error:#}");
                    DesktopSettings::default().overlay(settings);
                    settings.notifications.preview = false;
                    return;
                }
            }
        }
        let mut local = self.preferences.device.clone().unwrap_or_default();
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
        let value = &self.preferences.value;
        if value.notifications != previous.notifications
            || value.appearance.language != previous.appearance.language
        {
            let _ = self.tx.send(Command::NotificationSettings(
                value.notifications.clone(),
                value.appearance.language.clone(),
            ));
        }
        if value.calls != previous.calls {
            self.device_choices_changed();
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
            // The saved list has only part of the settings; never write them back whole.
            if self.offline || self.snapshot.updates.server_ready.is_some() {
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
    pub(super) fn reset_settings_search(&mut self) -> bool {
        if self.preferences.search.edit.text.is_empty() {
            return false;
        }
        self.preferences.search = Default::default();
        true
    }
    pub(super) fn preferences_page(&mut self, page: Page) {
        if page == Page::Connection {
            self.connection = ConnectionPanel::new(&self.config);
        }
        self.preferences.search = Default::default();
        self.preferences.page = page;
        self.preferences.select_menu = None;
        self.preferences.invitation = None;
        self.sync_edit = rune::TextEdit::new("");
        if page == Page::Devices {
            self.request_preference("devices", json!({"action":"devices"}));
        }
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
            self.request_settings();
        }
    }
    pub(super) fn receive_preferences(&mut self, action: &str, result: Result<Value, String>) {
        if action == "device_decide" {
            self.preferences.deciding = false;
            self.preferences.decision_error = result.is_err();
            if self.preferences.open && self.preferences.page == Page::Devices {
                self.request_preference("devices", json!({"action":"devices"}));
            }
            let _ = self.tx.send(Command::Refresh);
            return;
        }
        if matches!(action, "devices" | "invite" | "revoke") {
            self.preferences.device_pending = false;
            if !self.preferences.open || self.preferences.page != Page::Devices {
                return;
            }
            self.preferences.error = None;
            match result {
                Err(error) => self.preferences.error = Some(error),
                Ok(data) if action == "devices" => {
                    self.preferences.current_device = data["current"].as_str().map(str::to_owned);
                    self.preferences.names =
                        serde_json::from_value(data["names"].clone()).unwrap_or_default();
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
                    let transcription_changed = self.snapshot.settings.transcription.enabled
                        != accepted.transcription.enabled;
                    self.snapshot.settings = accepted;
                    if transcription_changed {
                        self.refresh_transcription();
                    }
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
        match action {
            "get" => self.preferences.loading = false,
            "usage" => self.preferences.usage_pending = false,
            "privacy" | "privacy_set" => self.preferences.privacy_pending = false,
            _ => {}
        }
        match result {
            Err(e) => {
                self.preferences.error = Some(e);
                if matches!(action, "get" | "usage")
                    && listed_items(&self.preferences.report).is_none()
                {
                    // An empty list ends the loading state.
                    self.preferences.report["items"] = json!([]);
                }
            }
            Ok(value) => match action {
                "usage" => {
                    self.receive_report(value["storage"].clone());
                    if self.preferences.usage_stale {
                        self.request_usage();
                    }
                }
                "get" => {
                    self.receive_report(value["storage"].clone());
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
                    self.request_settings();
                }
                _ => {}
            },
        }
    }
}

fn listed_items(report: &Value) -> Option<&Vec<Value>> {
    report["items"].as_array().filter(|items| !items.is_empty())
}

/// Show progress and failures without a separate model manager.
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
        "downloading" => locale::format(
            "Downloading speech model… {percent}%",
            &[("percent", engine.progress.unwrap_or(0).to_string())],
        ),
        "loading" => super::locale::format("Loading {model}…", &[model()]),
        "error" | "unsupported" => super::locale::tr(
            engine
                .error
                .as_deref()
                .unwrap_or("Voice transcription is unavailable."),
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

pub(super) fn edit_connection(s: &mut State) {
    s.connection = ConnectionPanel::new(&s.config);
    s.connection.open = true;
    s.connection.remote = true;
}

pub(super) fn connection_button(s: &State) -> El {
    let name = if s.config.connect.is_some() {
        "Connection mode"
    } else {
        "Connect to server"
    };
    choice(name, edit_connection).pin(None, Some(18.0), Some(20.0), None)
}

pub(super) fn connection_view(s: &State) -> El {
    let p = &s.connection;
    let options = RadioGroup::new("settings-connection-mode")
        .label(locale::tr("Connection mode"))
        .container(col().w_full().gap(8.0))
        .selected(usize::from(p.remote))
        .items(
            [
                (
                    "Local",
                    Page::Appearance.icon(),
                    "Run WhatsApp and store your history on this computer.",
                ),
                (
                    "Remote server",
                    Page::Connection.icon(),
                    "Use the WhatsApp session and history on your server.",
                ),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (name, glyph, description))| {
                let selected = p.remote == (index == 1);
                let mut line = row()
                    .w_full()
                    .center_y()
                    .gap(12.0)
                    .child(icon(glyph, 19.0).color(if selected { MINT } else { MUTED }))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(4.0)
                            .child(title(locale::tr(name), 14.0).wrap())
                            .child(label(locale::tr(description), 12.0, MUTED).wrap()),
                    );
                if selected {
                    line = line.child(icon(&glyphs::CHECK, 16.0).color(MINT));
                }
                RadioItem::new(name, locale::tr(name))
                    .description(locale::tr(description))
                    .visual(target(s, name, option_surface(line, selected)))
            }),
        )
        .on_select(|s: &mut State, index, _| {
            s.connection.remote = index == 1;
            s.connection.error = None;
        })
        .build();
    let mut body = col()
        .w_full()
        .gap(16.0)
        .child(section(
            "Connection mode",
            "Local is the default. Switching restarts Brazap and keeps each profile separate.",
        ))
        .child(options);
    if p.remote {
        let field = col()
            .gap(9.0)
            .child(title(locale::tr("Server address"), 13.0))
            .child(
                rune_kit::TextInput::new(&p.address)
                    .width(None)
                    .height(38.0)
                    .placeholder("wss://brazap.example.org")
                    .on_edit(|s: &mut State| &mut s.connection.address)
                    .on_change(|s: &mut State, _| s.connection.error = None)
                    .build(kit()),
            )
            .child(
                label(
                    locale::tr(
                        "Check the code on a linked device when connecting for the first time.",
                    ),
                    12.0,
                    MUTED,
                )
                .wrap(),
            );
        body = body.child(card(field));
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
    let panel = body.child(controls.flex_wrap());
    if p.open {
        col()
            .w_full()
            .h_full()
            .center()
            .padding(18.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(glass(panel.max_w(490.0).padding(22.0)).radius(20.0))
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
    s: &State,
    name: &str,
    description: &str,
    on: bool,
    change: impl Fn(&mut Settings) + 'static,
) -> El {
    target(
        s,
        name,
        card(toggle_contents(name, description, on, change)),
    )
}

pub(super) fn group(rows: impl IntoIterator<Item = El>) -> El {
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
    s: &State,
    name: &str,
    description: &str,
    on: bool,
    change: impl Fn(&mut Settings) + 'static,
) -> El {
    target(s, name, toggle_contents(name, description, on, change))
}

fn toggle_contents(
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
fn choices(name: &str) -> RadioGroup {
    RadioGroup::new(format!("settings-options-{name}"))
        .label(locale::tr(name))
        .container(row().w_full().gap(8.0).flex_wrap())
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

const DANGER: Color = Color {
    r: 0.95,
    g: 0.33,
    b: 0.33,
    a: 1.0,
};

fn setting_select(
    s: &State,
    name: &'static str,
    options: impl IntoIterator<Item = rune_kit::SelectOption>,
    change: impl Fn(&mut Settings, &str) + Clone + 'static,
) -> rune_kit::Select {
    rune_kit::Select::options(format!("settings-select-{name}"), options)
        .label(locale::tr(name))
        .appearance(rune_kit::SelectAppearance::Field)
        .control_size(rune_kit::ControlSize::ExtraLarge)
        .open(s.preferences.select_menu == Some(name))
        .on_toggle(move |s: &mut State| {
            s.preferences.select_menu = (s.preferences.select_menu != Some(name)).then_some(name);
        })
        .on_close(|s: &mut State| s.preferences.select_menu = None)
        .on_choose(move |s: &mut State, id, _| {
            s.preferences.select_menu = None;
            s.edit_preferences(|p| change(p, id));
        })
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

fn page_body(s: &State, mut body: El, content_width: f32, layer: &mut Vec<El>) -> El {
    let p = &s.preferences.value;
    match s.preferences.page {
        Page::Appearance => body = appearance::view(s, body),
        Page::Notifications => body = notifications::view(s, body, layer),
        Page::Calls => body = super::calling::device_settings(s, body, layer),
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
                    toggle_row(s,
                        "Keep deleted messages visible",
                        "Retain the content and mark messages deleted on WhatsApp.",
                        p.privacy.retain_deleted,
                        |p| p.privacy.retain_deleted = !p.privacy.retain_deleted,
                    ),
                    toggle_row(s,
                        "Send read receipts",
                        "Mark messages read on WhatsApp when opening a chat.",
                        p.privacy.send_read_receipts,
                        |p| p.privacy.send_read_receipts = !p.privacy.send_read_receipts,
                    ),
                    toggle_row(s,
                        "Send typing indicator",
                        "Let others know when you are writing.",
                        p.privacy.send_typing,
                        |p| p.privacy.send_typing = !p.privacy.send_typing,
                    ),
                    toggle_row(s,
                        "Announce online presence",
                        "Report this device as online while the app window is in use. WhatsApp only tells a device that is online when contacts are online or were last seen.",
                        p.privacy.show_online,
                        |p| p.privacy.show_online = !p.privacy.show_online,
                    ),
                ]));
            body = body.child(target(
                s,
                "WhatsApp account",
                title(locale::tr("WhatsApp account"), 17.0).wrap(),
            ));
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
                body = body.child(target(s, name, card(line)));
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
                .child(toggle(s,
                    "Transcribe voice messages",
                    "Parakeet v3 transcribes visible and new voice messages in 25 languages. The first transcription downloads 740 MB.",
                    p.transcription.enabled,
                    |p| p.transcription.enabled = !p.transcription.enabled,
                ));
            if let Some(status) = transcription_status(s) {
                body = body.child(label(status, 12.0, MUTED).wrap());
            }
            if let Some(credit) = crate::transcription::MODELS[0].attribution {
                body = body.child(label(locale::tr(credit), 11.0, MUTED).wrap());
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
                let select = setting_select(s, name, options, move |p, id| {
                    if let Ok(days) = id.parse() {
                        set_retention(p, name, days);
                    }
                })
                .current(Some(&days.to_string()))
                .current_label(Some(locale::tr(retention_label(days))))
                .width(locale::scale(144.0))
                .build(kit(), layer);
                target(
                    s,
                    name,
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
                        .child(select),
                )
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
            if let Some(size) = report["database_bytes"].as_u64() {
                body = body.child(
                    label(
                        super::locale::format(
                            "Database {size} · {free} can be released",
                            &[
                                ("size", bytes(size)),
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
            } else if report["items"].is_null() {
                body = body.child(label(locale::tr("Loading…"), 11.0, MUTED));
            }
        }
        Page::Shortcuts => {
            body = shortcuts::view(s, body);
        }
        Page::Mcp => {
            body = super::mcp::view(s, body);
        }
        Page::Devices => body = devices::view(s, body),
        Page::Connection => body = body.child(connection_view(s)),
        Page::Debug => {
            body = body
                .child(section(
                    "Debug",
                    "Storage, local files, and live memory diagnostics.",
                ))
                .child(target(
                    s,
                    "Open memory diagnostics",
                    button("Open memory diagnostics", |s, _| {
                        s.diagnostics.open = true;
                        s.diagnostics.next_sample = 0.0;
                    }),
                ));
            let report = &s.preferences.report;
            if let Some(items) = listed_items(report) {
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
            } else if report["items"].is_null() {
                body = body.child(label(locale::tr("Loading…"), 12.0, MUTED));
            }
            if let Some(size) = report["database_bytes"].as_u64() {
                body = body.child(label(
                    format!(
                        "SQLite {} · WAL {}",
                        bytes(size),
                        bytes(report["wal_bytes"].as_u64().unwrap_or(0))
                    ),
                    12.0,
                    MUTED,
                ));
            }
            let mut folders = row().flex_wrap().gap(8.0);
            for (key, name) in [
                ("data_dir", "Open data folder"),
                ("logs_dir", "Open logs folder"),
                ("cache_dir", "Open cache folder"),
            ] {
                let path = report[key].as_str().unwrap_or("").to_owned();
                let missing = path.is_empty();
                folders = folders.child(target(
                    s,
                    name,
                    secondary(name, move |s| {
                        if let Err(e) = open_folder(&path) {
                            s.preferences.error = Some(e.to_string());
                        }
                    })
                    .disabled(missing)
                    .opacity(if missing { 0.5 } else { 1.0 }),
                ));
            }
            body = body.child(folders)
                .child(target(s,"Refresh storage",secondary("Refresh storage", |s| s.request_settings())))
                .child(el().w_full().h(1.0).fill(BORDER))
                .child(label(locale::tr("Clears thumbnails and avatars. Saved messages and original media stay in SQLite."), 12.0, MUTED).wrap())
                .child(target(s,"Clear cache",secondary("Clear cache", |s| s.preferences.confirm_cache = true).color(DANGER)));
        }
        Page::About => body = body.child(about::view(s, content_width)),
    }
    body
}

pub(super) fn view(s: &State, width: f32, reduced_motion: bool, layer: &mut Vec<El>) -> El {
    let slim = width < locale::scale(610.0);
    let inset = if slim { 16.0 } else { 24.0 };
    let content_width = (width - navigation::width(slim)).min(740.0) - inset * 2.0;
    let filtering = !s.preferences.search.edit.text.trim().is_empty();
    let panel = col().w_full().max_w(740.0).padding(inset).gap(16.0);
    let body = if filtering {
        search::results(s, panel)
    } else {
        page_body(s, panel, content_width, layer)
    };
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
                .key(if filtering {
                    "settings-results".to_owned()
                } else {
                    format!("settings-{}", page.name())
                })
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
        .key("settings-header")
        .min_h(64.0)
        .px(inset)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], BORDER);
    header = if slim {
        header.child(search::input(s).grow(1.0))
    } else {
        header
            .child(
                title(locale::tr("Settings"), 19.0)
                    .key("settings-heading")
                    .truncate(),
            )
            .child(el().key("settings-spacer").grow(1.0))
    };
    let saved = s
        .notice
        .as_ref()
        .is_some_and(|(notice, _)| notice == "Settings saved");
    if width >= locale::scale(720.0)
        && s.preferences.error.is_none()
        && (s.preferences.saving || saved || s.preferences.loading)
    {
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
        }
        feedback = feedback.child(label(locale::tr(status), 12.0, MUTED));
        header = header.child(feedback);
    }
    let mut root = col().w_full().h_full().child(
        header.child(
            icon_button(&glyphs::CLOSE, "Close settings", |s, tx| {
                s.preferences.open = false;
                tx.focus("settings", false);
                tx.instant();
            })
            .key("settings-close")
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
        .child(confirmation_actions(
            if busy {
                "Logging out…"
            } else if logout {
                "Log out"
            } else {
                "Clear cache"
            },
            busy,
            dismiss_confirmation,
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
        ))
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
            .child(dialog_card(content)),
    )
}
