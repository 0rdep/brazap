use super::{State, locale, preferences::Page, search, sidebar, view::*};
use crate::model::{Chat, ChatKind, SearchHit};
use rune::{Chord, Color, El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row};
use rune_kit::{Dialog, TextInput, glyphs};

const INPUT: &str = "global-search-input";
const RESULTS: &str = "global-search-results";
pub(super) const SHORTCUT: &str = if cfg!(target_os = "macos") {
    "mod+alt+p"
} else {
    "mod+shift+p"
};

pub(super) fn capture_keys(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.global_search.open && matches!(event.key, Key::Up | Key::Down) {
        return navigate(s, event, tx);
    }
    if !Chord::parse(SHORTCUT).is_ok_and(|chord| chord.matches_tx(event, tx)) {
        return false;
    }
    if s.global_search.open {
        if !tx.key_repeat() {
            close(s);
        }
        return true;
    }
    if !s.authenticated
        || s.story.is_some()
        || s.viewer.is_some()
        || s.details
        || s.contact.is_some()
        || s.attachments.is_some()
        || s.recording.is_some()
        || s.forwarding.is_some()
        || s.reaction_menu.is_some()
        || s.delete_chat.is_some()
        || s.diagnostics.open
        || s.preferences.logout
        || s.preferences.confirm_cache
        || super::state_call_open(s)
    {
        return false;
    }
    if !tx.key_repeat() {
        s.chat_filter_open = false;
        s.context_menu = None;
        s.global_search.open = true;
        tx.focus(INPUT, false);
    }
    true
}

fn close(s: &mut State) {
    s.global_search.clear();
    s.global_search.edit.focused = false;
    s.global_search.open = false;
}

enum Hit<'a> {
    Chat(&'a Chat),
    Message(&'a SearchHit),
    Setting(Page),
}

impl Hit<'_> {
    fn section(&self) -> &'static str {
        match self {
            Self::Chat(_) => "Chats",
            Self::Message(_) => "Messages",
            Self::Setting(_) => "Settings",
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Chat(chat) => format!("global-search-chat-{}", chat.jid),
            Self::Message(hit) => format!(
                "global-search-message-{}-{}-{}",
                hit.message.chat, hit.message.sender, hit.message.id
            ),
            Self::Setting(page) => format!("global-search-setting-{}", page.name()),
        }
    }
}

fn settings_match(page: Page, query: &str) -> bool {
    let keywords: &[&str] = match page {
        Page::Appearance => &["Font", "Font size", "Language", "Chat density"],
        Page::Notifications => &[
            "Desktop notifications",
            "Notification sound",
            "Message previews",
        ],
        Page::Privacy => &[
            "Keep deleted messages visible",
            "Send read receipts",
            "Send typing indicator",
            "Announce online presence",
            "Last seen",
            "Profile photo",
            "Strict account protection",
        ],
        Page::Transcription => &["Transcribe voice messages", "Show re-transcribe button"],
        Page::Shortcuts => &["Keyboard shortcuts"],
        Page::Debug => &["Memory diagnostics"],
        Page::About => &["Update channel"],
        _ => &[],
    };
    std::iter::once(page.name())
        .chain(keywords.iter().copied())
        .any(|key| {
            search::fold(&locale::tr(key)).contains(query) || search::fold(key).contains(query)
        })
}

fn hits(s: &State) -> Vec<Hit<'_>> {
    let panel = &s.global_search;
    let query = search::fold(panel.edit.text.trim());
    let mut rows = Vec::new();
    if query.is_empty() {
        rows.extend(
            s.snapshot
                .chats
                .iter()
                .filter(|chat| !chat.archived)
                .take(5)
                .map(Hit::Chat),
        );
    } else {
        rows.extend(
            search::ranked_chats(&s.snapshot.chats, panel, ChatKind::All)
                .into_iter()
                .take(8)
                .map(Hit::Chat),
        );
        if let Some(results) = panel.current_results() {
            rows.extend(results.messages.iter().take(24).map(Hit::Message));
        }
    }
    let settings =
        query.is_empty() || query == search::fold(&locale::tr("Settings")) || query == "settings";
    rows.extend(
        Page::ALL
            .into_iter()
            .filter(|&page| settings || settings_match(page, &query))
            .map(Hit::Setting),
    );
    rows
}

fn choose(s: &mut State, index: usize, tx: &mut Tx) {
    match hits(s).get(index) {
        Some(Hit::Chat(chat)) => {
            let jid = chat.jid.clone();
            close(s);
            s.close_search();
            s.select(jid);
            tx.instant();
        }
        Some(Hit::Message(hit)) => {
            let hit = (*hit).clone();
            close(s);
            s.close_search();
            s.jump(hit);
        }
        Some(Hit::Setting(page)) => {
            let page = *page;
            close(s);
            s.close_search();
            s.open_preferences();
            s.preferences_page(page);
        }
        None => {}
    }
}

pub(super) fn receive(
    s: &mut State,
    request: &search::Request,
    result: Result<crate::model::SearchResults, String>,
) {
    let selected = s
        .global_search
        .selected
        .and_then(|index| hits(s).get(index).map(Hit::key));
    s.global_search.receive(request, result);
    s.global_search.selected =
        selected.and_then(|key| hits(s).iter().position(|hit| hit.key() == key));
}

fn navigate(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    match event.key {
        Key::Escape => close(s),
        Key::Enter if !tx.key_repeat() => choose(s, s.global_search.selected.unwrap_or(0), tx),
        Key::Enter => {}
        Key::Up | Key::Down => {
            let rows = hits(s);
            let len = rows.len();
            if !rows.is_empty() {
                let current = s.global_search.selected.unwrap_or(0).min(len - 1);
                let next = if event.key == Key::Down {
                    (current + 1) % len
                } else {
                    (current + len - 1) % len
                };
                tx.instant();
                tx.scroll_into_view_in(RESULTS, rows[next].key());
                s.global_search.selected = Some(next);
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn dialog(s: &State, layer: &mut Vec<El>) {
    if !s.global_search.open {
        return;
    }
    let rows = hits(s);
    let selected = s
        .global_search
        .selected
        .unwrap_or(0)
        .min(rows.len().saturating_sub(1));
    let background = kit().c.layer_01;
    let mut list = col().w_full().gap(3.0);
    let mut section = "";
    for (index, hit) in rows.iter().enumerate() {
        if section != hit.section() {
            section = hit.section();
            list = list.child(
                label(locale::tr(section), 10.0, MUTED)
                    .px(8.0)
                    .pt(8.0)
                    .pb(3.0),
            );
        }
        let (name, detail, glyph) = match hit {
            Hit::Chat(chat) => (sidebar::chat_title(chat), String::new(), &CHAT),
            Hit::Message(hit) => (
                hit.excerpt.clone(),
                sidebar::chat_title(&hit.chat),
                &glyphs::SEARCH,
            ),
            Hit::Setting(page) => (
                locale::tr(page.name()),
                String::new(),
                &super::preferences::SETTINGS,
            ),
        };
        let mut text = col().grow(1.0).min_w(0.0).gap(2.0).child(
            title(name.clone(), 12.0)
                .truncate()
                .help_when_truncated(name.clone()),
        );
        if !detail.is_empty() {
            text = text.child(label(detail.clone(), 10.0, MUTED).truncate());
        }
        list = list.child(
            row()
                .key(hit.key())
                .w_full()
                .center_y()
                .gap(10.0)
                .px(8.0)
                .py(7.0)
                .radius(8.0)
                .fill(if index == selected {
                    background.mix(MINT, 0.13)
                } else {
                    background
                })
                .hover(Color::WHITE.alpha(0.07))
                .instant_changes()
                .role("button")
                .label(name)
                .description(detail)
                .on_press_tx(move |s: &mut State, tx| choose(s, index, tx))
                .child(icon(glyph, 16.0).color(MINT).a11y_hidden())
                .child(text),
        );
    }
    if s.global_search.searching() {
        list = list.child(label(locale::tr("Searching…"), 11.0, MUTED).padding(8.0));
    } else if s.global_search.error.is_some() {
        list = list
            .child(label(locale::tr("Could not search the archive."), 11.0, MUTED).padding(8.0));
    } else if rows.is_empty() {
        list = list.child(label(locale::tr("No results"), 11.0, MUTED).padding(8.0));
    }
    let input = TextInput::new(&s.global_search.edit)
        .leading_icon(&glyphs::SEARCH)
        .placeholder(locale::tr("Search chats, messages, and settings"))
        .width(None)
        .height(locale::scale(40.0))
        .on_edit(|s: &mut State| &mut s.global_search.edit)
        .on_key(navigate)
        .build(kit())
        .key(INPUT);
    Dialog::new("global-search", locale::tr("Global search"))
        .open(true)
        .width(locale::scale(565.0))
        .height(480.0)
        .body_padded(true)
        .close_label(locale::tr("Close search"))
        .on_close(close)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(8.0)
                .child(input)
                .child(
                    el().key(RESULTS)
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(list),
                )
                .child(label(
                    locale::tr("↑ ↓ Navigate · Enter Open · Esc Close"),
                    10.0,
                    MUTED,
                )),
        )
        .build(kit(), layer);
}
