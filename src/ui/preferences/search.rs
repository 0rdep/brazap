//! A shared set of destinations for Settings and the command palette.
//! Only labels and help text are indexed. Never index account or server values.
use super::*;
use crate::ui::{mcp, search::fold};
use rune::{Key, KeyEvent, TextEdit};
use std::time::{Duration, Instant};

const FLASH: Duration = Duration::from_millis(450);
const INPUT: &str = "settings-search";
const RESULTS_TOP: &str = "settings-results-top";

#[derive(Default)]
pub(super) struct Search {
    pub edit: TextEdit,
    selected: usize,
    highlight: Option<(&'static str, Instant)>,
    reveal: bool,
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct Hit {
    pub page: Page,
    pub name: &'static str,
    group: Option<usize>,
}

impl Hit {
    pub(in crate::ui) fn title(self) -> String {
        if self.group.is_some() {
            self.name.into()
        } else {
            locale::tr(self.name)
        }
    }
    pub(in crate::ui) fn detail(self) -> String {
        if self.name == self.page.name() {
            String::new()
        } else {
            locale::tr(self.page.name())
        }
    }
    pub(in crate::ui) fn open(self, s: &mut State, tx: &mut Tx) {
        s.preferences_page(self.page);
        tx.focus(self.page.tab_key(), false);
        tx.scroll_into_view(self.page.tab_key());
        if self.name == self.page.name() {
            tx.scroll_to(&format!("settings-{}", self.page.name()), 0.0, 0.0);
            return;
        }
        if let Some(i) = self.group {
            s.preferences.tools_open = true;
            s.preferences.tool_collapsed[i] = false;
        }
        let mcp_available = s
            .preferences
            .value
            .mcp
            .effective(s.preferences.mcp_override);
        let name = match (self.page, self.name) {
            (Page::Mcp, "Connect your agent" | "Available tools") if !mcp_available => {
                "Enable MCP server"
            }
            (Page::Mcp, _) if self.group.is_some() && !mcp_available => "Enable MCP server",
            _ => self.name,
        };
        let search = &mut s.preferences.search;
        search.highlight = Some((name, Instant::now()));
        search.reveal = true;
        tx.scroll_center(format!("setting-{name}"));
        tx.wake_after(FLASH);
    }
}

pub(in crate::ui) fn target(s: &State, name: &str, element: El) -> El {
    let key = format!("setting-{name}");
    let element = element.key(&key);
    let search = &s.preferences.search;
    if search.highlight.is_none_or(|(hit, _)| hit != name) {
        return element;
    }
    element
        .radius(10.0)
        .fill(MINT.alpha(0.16))
        .motion(motion::SNAP)
        .on_layout_tx(move |s: &mut State, _, tx| {
            tx.live_only();
            if s.preferences.search.reveal {
                s.preferences.search.reveal = false;
                tx.scroll_center(key.clone());
            }
        })
}

pub(in crate::ui) fn poll(s: &mut State) -> bool {
    let search = &mut s.preferences.search;
    if search
        .highlight
        .is_some_and(|(_, at)| at.elapsed() >= FLASH)
    {
        search.highlight = None;
        search.reveal = false;
        return true;
    }
    false
}

pub(in crate::ui) fn hits(s: &State, query: &str) -> Vec<Hit> {
    use Page::*;
    let query = fold(query.trim());
    let pages = query.is_empty() || query == "settings" || query == fold(&locale::tr("Settings"));
    let mut found = Vec::new();
    let mut add = |page: Page, name: &'static str, help: &[&str], group: Option<usize>| {
        if page == Devices && s.config.connect.is_none() {
            return;
        }
        let hit = Hit { page, name, group };
        if pages {
            if page.name() == name {
                found.push((0, hit));
            }
            return;
        }
        let label = fold(&hit.title());
        let mut text = format!("{label} {}", fold(name));
        for &key in help {
            text.push(' ');
            text.push_str(&fold(&locale::tr(key)));
            text.push(' ');
            text.push_str(&fold(key));
        }
        if !query.split_whitespace().all(|word| text.contains(word)) {
            return;
        }
        let score = if label == query {
            0
        } else if label.starts_with(&query) {
            1
        } else if label.contains(&query) {
            2
        } else {
            3
        };
        found.push((score, hit));
    };
    for page in Page::ALL {
        add(page, page.name(), &[], None);
    }
    if !pages {
        for &(page, name, help) in SETTINGS {
            add(page, name, help, None);
        }
        let mut tones = notifications::TONES.map(|(_, label)| label).to_vec();
        tones.extend(["Notification sound", "Preview sound"]);
        for name in [
            "Direct message tone",
            "Group message tone",
            "Channel tone",
            "Voice call ringtone",
            "Video call ringtone",
        ] {
            add(Notifications, name, &tones, None);
        }
        let mut retention = crate::settings::RETENTION_CHOICES
            .map(retention_label)
            .to_vec();
        retention.push(if s.config.connect.is_some() {
            "Choose how long downloaded media stays on the server after you last opened it."
        } else {
            "Choose how long downloaded media stays on this device after you last opened it."
        });
        for name in ["Photos", "Videos", "Stickers", "Audio"] {
            add(Storage, name, &retention, None);
        }
        for tool in mcp::catalog(s) {
            let name = tool["name"].as_str().unwrap_or_default();
            let group = mcp::tool_group(tool);
            add(Mcp, name, &[&mcp::tool_summary(tool)], Some(group));
        }
    }
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, hit)| hit).collect()
}

pub(super) fn input(s: &State) -> El {
    let edit = &s.preferences.search.edit;
    let mut field = row()
        .key("settings-search-field")
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(4.0)
        .child(
            rune_kit::TextInput::new(edit)
                .leading_icon(&glyphs::SEARCH)
                .placeholder(locale::tr("Search"))
                .width(None)
                .height(38.0)
                .on_edit(|s: &mut State| &mut s.preferences.search.edit)
                .on_change(|s: &mut State, tx| {
                    s.preferences.search.selected = 0;
                    s.preferences.search.highlight = None;
                    s.preferences.select_menu = None;
                    tx.scroll_into_view(RESULTS_TOP);
                })
                .on_key(navigate)
                .build(kit())
                .key(INPUT)
                .label(locale::tr("Search settings"))
                .min_w(0.0)
                .grow(1.0),
        );
    if !edit.text.is_empty() {
        field = field.child(icon_button(&glyphs::CIRCLE_X, "Clear search", |s, tx| {
            s.preferences.search = Search::default();
            tx.focus(INPUT, false);
        }));
    }
    field
}

fn navigate(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(event.key, Key::Enter | Key::Down | Key::Up)
        || s.preferences.search.edit.text.trim().is_empty()
    {
        return false;
    }
    let rows = hits(s, &s.preferences.search.edit.text);
    if rows.is_empty() {
        return true;
    }
    let index = s.preferences.search.selected.min(rows.len() - 1);
    if event.key == Key::Enter {
        rows[index].open(s, tx);
        return true;
    }
    let next = if event.key == Key::Down {
        (index + 1) % rows.len()
    } else {
        (index + rows.len() - 1) % rows.len()
    };
    s.preferences.search.selected = next;
    tx.scroll_into_view(format!("settings-hit-{next}"));
    true
}

pub(super) fn results(s: &State, mut body: El) -> El {
    let rows = hits(s, &s.preferences.search.edit.text);
    if rows.is_empty() {
        return body.child(label(locale::tr("No matching settings"), 14.0, MUTED).wrap());
    }
    body = body.gap(6.0).child(
        label(
            locale::format(
                "{count} settings found",
                &[("count", rows.len().to_string())],
            ),
            12.0,
            MUTED,
        )
        .key(RESULTS_TOP)
        .role("status")
        .live_region(rune::LiveRegion::Polite),
    );
    for (i, hit) in rows.into_iter().enumerate() {
        let active = i == s.preferences.search.selected;
        let mut text = col()
            .gap(4.0)
            .grow(1.0)
            .min_w(0.0)
            .child(title(hit.title(), 13.0).wrap_anywhere());
        if !hit.detail().is_empty() {
            text = text.child(label(hit.detail(), 11.0, MUTED));
        }
        body = body.child(
            row()
                .key(format!("settings-hit-{i}"))
                .w_full()
                .padding(13.0)
                .gap(12.0)
                .center_y()
                .role("button")
                .label(hit.title())
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, -1.0, MINT)
                .fill(if active {
                    MINT.alpha(0.1)
                } else {
                    Color::WHITE.alpha(0.025)
                })
                .radius(12.0)
                .hover(Color::WHITE.alpha(0.07))
                .press(MINT.alpha(0.15))
                .on_press_tx(move |s: &mut State, tx| hit.open(s, tx))
                .child(icon(hit.page.icon(), 17.0).color(if active { MINT } else { MUTED }))
                .child(text)
                .child(icon(&glyphs::CHEVRON_RIGHT, 15.0).color(MUTED)),
        );
    }
    body
}

use Page::*;
const SETTINGS: &[(Page, &str, &[&str])] = &[
    (
        Appearance,
        "Font",
        &["System", "Inter", "Segoe UI", "Arial", "Monospace"],
    ),
    (
        Appearance,
        "Font size",
        &["Decrease font size", "Increase font size"],
    ),
    (Appearance, "Chat density", &["Normal", "Compact"]),
    (
        Appearance,
        "Language",
        &["English", "Português (Brasil)", "Español"],
    ),
    (
        Privacy,
        "WhatsApp account",
        &[
            "Account privacy settings are unavailable. You can manage them in WhatsApp on your phone.",
        ],
    ),
    (
        Mcp,
        "Enable MCP server",
        &[
            "MCP · AI agents",
            "Connect an MCP-compatible agent to your WhatsApp account through Brazap.",
            "Let local AI agents read and send WhatsApp messages through Brazap. Off by default.",
            "MCP runs on the remote server. Choose how agents reach it on that server.",
        ],
    ),
    (
        Mcp,
        "Connect your agent",
        &[
            "Copy MCP address",
            "Connect with OAuth. Approve only requests whose code matches the browser.",
            "Remote MCP setup guide",
        ],
    ),
    (
        Mcp,
        "Authorized agents",
        &["Revoke", "No agents are authorized yet."],
    ),
    (Mcp, "Available tools", &["Read only", "Write access"]),
    (
        Connection,
        "Local",
        &["Run WhatsApp and store your history on this computer."],
    ),
    (
        Connection,
        "Remote server",
        &[
            "Server address",
            "Use the WhatsApp session and history on your server.",
            "Check the code on a linked device when connecting for the first time.",
            "Apply and restart",
            "Connect to server",
            "Enter the server hostname or WSS address. New devices need an invitation or approval.",
        ],
    ),
    (
        Devices,
        "Connect another device",
        &[
            "Approve device",
            "Linked devices",
            "Device code",
            "Revoke",
            "Open Brazap on the other computer and connect to this server. Compare the codes before approving the request here.",
        ],
    ),
    (
        Devices,
        "Generate invitation",
        &["Invitations work once for five minutes. A new code replaces the previous one."],
    ),
    (
        Debug,
        "Open memory diagnostics",
        &["Storage, local files, and live memory diagnostics."],
    ),
    (
        Debug,
        "Clear cache",
        &["Clears thumbnails and avatars. Saved messages and original media stay in SQLite."],
    ),
    (
        About,
        "Update channel",
        &[
            "Stable",
            "Testing",
            "Stable releases only.",
            "Preview builds may be less stable.",
            "dev",
            "main",
        ],
    ),
    (
        About,
        "Project and credits",
        &[
            "Source code",
            "Rune",
            "whatsapp-rust",
            "Twemoji",
            "Unicode",
            "MIT · Independent project; not affiliated with WhatsApp or Meta.",
        ],
    ),
    (
        Notifications,
        "Desktop notifications",
        &["Show notifications for new messages and incoming calls."],
    ),
    (
        Notifications,
        "Notification sound",
        &["Play a sound when a notification arrives."],
    ),
    (
        Notifications,
        "Notification previews",
        &["Show caller names, senders and message text."],
    ),
    (
        Calls,
        "Microphone",
        &["Audio", "Voice calls", "System default"],
    ),
    (
        Calls,
        "Speaker",
        &["Audio", "Voice calls", "System default"],
    ),
    (Calls, "Camera", &["Video calls", "Automatic"]),
    (
        Calls,
        "Test microphone and speaker",
        &["Play test sound", "Test camera", "Volume"],
    ),
    (
        Privacy,
        "Keep deleted messages visible",
        &["Retain the content and mark messages deleted on WhatsApp."],
    ),
    (
        Privacy,
        "Send read receipts",
        &["Mark messages read on WhatsApp when opening a chat."],
    ),
    (
        Privacy,
        "Send typing indicator",
        &["Let others know when you are writing."],
    ),
    (
        Privacy,
        "Announce online presence",
        &[
            "Report this device as online while the app window is in use. WhatsApp only tells a device that is online when contacts are online or were last seen.",
        ],
    ),
    (
        Transcription,
        "Transcribe voice messages",
        &[
            "Parakeet v3 transcribes visible and new voice messages in 25 languages. The first transcription downloads 740 MB.",
            "Speech model",
            "Transcribe again",
            "NVIDIA",
        ],
    ),
    (Privacy, "Last seen", &[]),
    (Privacy, "Online", &[]),
    (Privacy, "Profile photo", &[]),
    (Privacy, "About", &[]),
    (Privacy, "Who can add me to groups", &[]),
    (Privacy, "Account read receipts", &[]),
    (Privacy, "Who can call me", &[]),
    (Privacy, "Who can message me", &[]),
    (Privacy, "Strict account protection", &[]),
    (Debug, "Open data folder", &[]),
    (Debug, "Open logs folder", &[]),
    (Debug, "Open cache folder", &[]),
    (Debug, "Refresh storage", &[]),
    (Shortcuts, "Command palette", &[]),
    (
        Shortcuts,
        "Open a phone number",
        &["In search, when no chat matches the number."],
    ),
    (
        Shortcuts,
        "Close or go back",
        &["Close menus, dialogs, and search; cancel a reply, edit, or recording."],
    ),
    (Shortcuts, "Older match", &[]),
    (Shortcuts, "Newer match", &[]),
    (Shortcuts, "Send message", &[]),
    (Shortcuts, "New line", &[]),
    (
        Shortcuts,
        "Move through mentions",
        &["When the @ mention list is open."],
    ),
    (
        Shortcuts,
        "Insert a mention",
        &["Insert the highlighted person."],
    ),
    (Shortcuts, "Previous status", &[]),
    (Shortcuts, "Next status", &[]),
    (Shortcuts, "Pause or resume", &[]),
    (Shortcuts, "Previous or next item", &[]),
    (Shortcuts, "Play or pause video", &[]),
    (Shortcuts, "Mute or unmute", &[]),
    (
        Shortcuts,
        "Seek back or forward",
        &["Five seconds at a time, when the video has no previous or next item."],
    ),
    (
        Shortcuts,
        "Minimize call",
        &["Put the call in its own window."],
    ),
    (
        Shortcuts,
        "Memory diagnostics",
        &["Show or hide live memory use and performance."],
    ),
];
