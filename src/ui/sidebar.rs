use super::{Section, State, locale, media, view::*};
use crate::model::{Call, Chat};
use rune::{
    Anim, Color, Curve, Cx, Easing, El, GrowthSpec, HasPopup, Icon, LiveRegion, ScrollSpec,
    Transition, Tx, col, el, icon, row,
};
use rune_kit::{Menu, MenuItem, TextInput, glyphs};

const SYNC: Icon = Icon {
    name: "sync",
    view: 24.0,
    body: r#"<path d="M19 8a8 8 0 1 0 1 7m1-12v6h-6" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

const ARCHIVE: Icon = Icon {
    name: "archive",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="5" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M5 9v9a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V9m-9 4h4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const FILTER: &str = "sidebar-chat-filter";
const SEARCH_BUTTON: &str = "open-search";
const SEARCH_INPUT: &str = "sidebar-search-input";
const SEARCH_FIELD: &str = "sidebar-search-field";
const CHEVRON_DOWN: Icon = Icon {
    name: "filter-chevron",
    view: 24.0,
    body: r#"<path d="m6 9 6 6 6-6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const BACK: Icon = Icon {
    name: "back",
    view: 24.0,
    body: r#"<path d="M19 12H5m6-6-6 6 6 6" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) const GROUP_ICON: Icon = GROUP;
const GROUP: Icon = Icon {
    name: "group",
    view: 24.0,
    body: r#"<circle cx="9" cy="8" r="3.2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M3 19c.6-3.3 3-5 6-5s5.4 1.7 6 5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M15.5 5.2a3 3 0 0 1 0 5.6M17.5 14.3c1.8.6 3 2.2 3.4 4.7" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
pub(super) const CHANNEL: Icon = Icon {
    name: "channel",
    view: 24.0,
    body: r#"<path d="M4 10v4h3l6 4V6L7 10H4Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M16.5 9a4 4 0 0 1 0 6M19 6.5a7.5 7.5 0 0 1 0 11" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

const COMMUNITY: Icon = Icon {
    name: "community",
    view: 24.0,
    body: r#"<circle cx="12" cy="7" r="2.6" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="5.5" cy="16" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="18.5" cy="16" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M10.3 9.2 7 13.8m6.7-4.6 3.3 4.6M8 16h8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
const ALL: Icon = Icon {
    name: "all-chats",
    view: 24.0,
    body: r#"<path d="M4 5.5A1.5 1.5 0 0 1 5.5 4h9A1.5 1.5 0 0 1 16 5.5v6a1.5 1.5 0 0 1-1.5 1.5H9l-4 3v-3.2A1.5 1.5 0 0 1 4 11.5Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M19 9h.5A1.5 1.5 0 0 1 21 10.5v6a1.5 1.5 0 0 1-1 1.4V21l-4-3h-4.5a1.5 1.5 0 0 1-1.4-1" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const BROADCAST: Icon = Icon {
    name: "broadcast-list",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8.5 8.5a5 5 0 0 0 0 7m7-7a5 5 0 0 1 0 7M5.6 5.6a9 9 0 0 0 0 12.8m12.8-12.8a9 9 0 0 1 0 12.8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

pub(super) use crate::model::ChatKind;

/// A sidebar screen: one kind of conversation, calls or status.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Screen {
    Chats(ChatKind),
    Calls,
    Status,
}
impl Screen {
    const FILTERS: [Self; 6] = [
        Self::Chats(ChatKind::All),
        Self::Chats(ChatKind::Chats),
        Self::Chats(ChatKind::Groups),
        Self::Chats(ChatKind::Communities),
        Self::Chats(ChatKind::Channels),
        Self::Chats(ChatKind::Lists),
    ];
    fn current(s: &State) -> Self {
        match s.section {
            Section::Messages => Self::Chats(s.chat_kind),
            Section::Calls => Self::Calls,
            Section::Status => Self::Status,
        }
    }
    fn label(self) -> (&'static Icon, &'static str) {
        match self {
            Self::Chats(ChatKind::All) => (&ALL, "All"),
            Self::Chats(ChatKind::Chats) => (&CHAT, "Chats"),
            Self::Chats(ChatKind::Groups) => (&GROUP, "Groups"),
            Self::Chats(ChatKind::Communities) => (&COMMUNITY, "Communities"),
            Self::Chats(ChatKind::Channels) => (&CHANNEL, "Channels"),
            Self::Chats(ChatKind::Lists) => (&BROADCAST, "Broadcast lists"),
            Self::Calls => (&PHONE, "Calls"),
            Self::Status => (&super::stories::STATUS, "Status"),
        }
    }
    fn toolbar_label(self) -> &'static str {
        match self {
            Self::Chats(ChatKind::Lists) => "Lists",
            screen => screen.label().1,
        }
    }
    /// Unread, unmuted, unarchived conversations in this filter.
    fn unread_chats(self, s: &State) -> usize {
        let Self::Chats(kind) = self else {
            return 0;
        };
        s.snapshot
            .chats
            .iter()
            .filter(|c| c.unread > 0 && !c.archived && !c.muted && kind.includes(c))
            .count()
    }
}

pub(super) fn layout(s: &State, cx: &mut Cx<State>, layer: &mut Vec<El>) -> El {
    let compact = compact(s);
    // Reserve room for the icon rail and scaled controls while Settings is open.
    // A temporary constraint must not change the user's chat pane preference.
    let padding = if compact { 0.0 } else { 16.0 };
    let divider = if compact { 0.0 } else { 12.0 };
    let available = cx.window_size().0 - 2.0 * padding - divider;
    let limit = if s.preferences.open {
        (available - locale::scale(290.0).max(380.0)).max(270.0)
    } else {
        f32::INFINITY
    };
    let sidebar_width = s.sidebar.width().min(limit);
    // At small widths a third pane would squeeze the composer below its
    // controls' minimum width. Reuse the list pane until search closes.
    let search_in_sidebar = s.chat_search.open
        && !s.preferences.open
        && s.section == Section::Messages
        && s.selected.is_some()
        && !super::search::fits_beside_chat(available - sidebar_width);
    let contents = if search_in_sidebar {
        super::search::panel(s).w_full()
    } else {
        list_pane(s, cx.is_reduced_motion(), layer)
    };
    let sidebar = col().key("sidebar-shell").w(sidebar_width).h_full();
    let sidebar = if compact {
        sidebar
            .fill(PANEL)
            .border_sides([0.0, 1.0, 0.0, 0.0], BORDER)
            .child(contents)
    } else {
        sidebar.child(panel(contents).clip_rounded(22.0))
    };
    let (screen, main) = if s.preferences.open {
        let width = available - sidebar_width;
        (
            "settings-screen",
            super::preferences::view(s, width, cx.is_reduced_motion(), layer),
        )
    } else if s.section == Section::Calls {
        ("calls-screen", calls(s))
    } else if s.section == Section::Status {
        ("status-screen", super::stories::feed(s))
    } else {
        match &s.selected {
            Some(jid) => (
                "conversation-screen",
                conversation(s, jid, layer, available - sidebar_width),
            ),
            None => ("empty-chat-screen", empty_chat(s)),
        }
    };
    let mut body = row()
        .w_full()
        .h_full()
        .padding(padding)
        .gap(0.0)
        .child(sidebar);
    if !compact {
        body = body.child(
            el().w(divider)
                .h_full()
                .center()
                .cursor(rune::Cursor::ResizeColumn)
                .help(super::locale::tr(
                    "Drag to resize the sidebar · Double-click to reset",
                ))
                .on_drag(move |s: &mut State, d, tx| {
                    if d.phase == rune::Phase::Down {
                        d.data = s.sidebar.width();
                    }
                    if d.cancelled() {
                        s.sidebar.set_width(d.data);
                    } else {
                        let width = d.data.min(limit) + d.dx;
                        s.sidebar.set_width(if width >= limit {
                            d.data.max(limit)
                        } else {
                            width
                        });
                    }
                    tx.instant();
                })
                .on_double_press(|s: &mut State| s.sidebar.reset_width())
                .child(el().w(2.0).h(46.0).radius(1.0).fill(BORDER)),
        );
    }
    // Keep the pane's surface stable but give each screen its own tree. Rune
    // must not reconcile Settings controls with bubbles at the same positions.
    let pane = col().key("main-panel").grow(1.0).min_w(0.0).h_full();
    let pane = if compact {
        pane.fill(PANEL)
    } else {
        panel(pane)
    };
    let main = main.key(screen);
    let main = if s.preferences.open || cx.is_reduced_motion() {
        main.transition(Transition::identity())
    } else {
        main.transition(Transition::opacity())
            .transition_motion(Curve::tween(0.13, Easing::EASE_OUT), Anim::INSTANT)
            .enter_in_instant()
    };
    body.child(pane.child(main))
}

/// Switch sections while retaining the selected conversation and its filter.
pub(super) fn show(s: &mut State, screen: Screen, tx: &mut Tx) {
    if !s.preferences.open && Screen::current(s) == screen {
        return;
    }
    tx.instant();
    s.close_search();
    s.chat_filter_open = false;
    s.close_story();
    s.preferences.open = false;
    s.attachments_open = false;
    match screen {
        Screen::Chats(kind) => {
            s.section = Section::Messages;
            if s.chat_kind != kind {
                s.chat_kind = kind;
                s.show_archived = false;
            }
        }
        Screen::Calls => {
            s.section = Section::Calls;
            s.call_filter = CallFilter::All;
        }
        Screen::Status => {
            s.section = Section::Status;
            let _ = s.tx.send(super::Command::Refresh);
            s.request_status_avatars();
        }
    }
}

fn toolbar_button(button: El, selected: bool) -> El {
    button
        .radius(8.0)
        .fill(if selected {
            MINT.alpha(0.15)
        } else {
            Color::WHITE.alpha(0.035)
        })
        .border(
            1.0,
            if selected {
                MINT.alpha(0.35)
            } else {
                CONTROL_BORDER
            },
        )
        .hover(if selected {
            MINT.alpha(0.19)
        } else {
            Color::WHITE.alpha(0.06)
        })
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .press_on_return()
        .focus_ring(1.5, 1.0, MINT)
}

fn toolbar_icon(key: &str, glyph: &'static Icon, name: &str, selected: bool, size: f32) -> El {
    toolbar_button(
        el().key(key).w(size).h(locale::scale(size)).center(),
        selected,
    )
    .label(locale::tr(name))
    .help(locale::tr(name))
    .child(
        icon(glyph, 16.0)
            .color(if selected { MINT } else { MUTED })
            .a11y_hidden(),
    )
}

fn toolbar_label(name: String) -> El {
    title(name, 12.0)
        .grow(1.0)
        .min_w(0.0)
        .truncate()
        .a11y_hidden()
}

fn chat_filter(s: &State, size: f32, layer: &mut Vec<El>) -> El {
    let selected = Screen::Chats(if s.searching_chats() {
        s.search_kind
    } else {
        s.chat_kind
    });
    let name = locale::tr(selected.toolbar_label());
    let purpose = locale::tr("Filter chats");
    let open = s.chat_filter_open;
    let mut trigger = toolbar_button(
        row()
            .key(FILTER)
            .w_full()
            .min_w(0.0)
            .h(locale::scale(size))
            .px(6.0)
            .gap(4.0)
            .center_y(),
        open,
    )
    .label(locale::format(
        "Filter chats: {filter}",
        &[("filter", name.clone())],
    ))
    .has_popup(HasPopup::Menu)
    .help(name.clone())
    .on_press(|s: &mut State| s.chat_filter_open = !s.chat_filter_open)
    .on_key(|s: &mut State, event, _| {
        if matches!(event.key, rune::Key::Up | rune::Key::Down) {
            s.chat_filter_open = true;
            return true;
        }
        false
    });
    if s.sidebar.width() >= 340.0 {
        trigger = trigger.child(icon(selected.label().0, 15.0).color(MINT).a11y_hidden());
    }
    trigger = trigger.child(toolbar_label(name));
    let unread = Screen::Chats(ChatKind::All).unread_chats(s);
    if unread > 0 {
        trigger = trigger
            .description(unread_chats_label(unread))
            .child(unread_badge(unread, false));
    }
    trigger = trigger.child(
        icon(&CHEVRON_DOWN, 10.0)
            .color(if open { MINT } else { MUTED })
            .a11y_hidden(),
    );
    let mut menu = Menu::new("chat-filter")
        .standard()
        .label(purpose)
        .min_width(locale::scale(164.0))
        .gutter(5.0)
        .open(open)
        .trigger(trigger)
        .on_close(|s: &mut State| s.chat_filter_open = false);
    if open {
        for screen in Screen::FILTERS {
            let Screen::Chats(kind) = screen else {
                continue;
            };
            let (glyph, name) = screen.label();
            let name = locale::tr(name);
            let lead = el()
                .size(17.0, 17.0)
                .center()
                .child(icon(glyph, 14.0).color(MINT));
            let mut item = MenuItem::new(name.clone())
                .checked(selected == screen)
                .on_select_tx(move |s: &mut State, tx| {
                    s.chat_filter_open = false;
                    if s.searching_chats() {
                        s.search_kind = kind;
                    } else {
                        show(s, screen, tx);
                    }
                });
            let unread = screen.unread_chats(s);
            if unread > 0 {
                item = item.badge(badge_count(unread)).a11y_label(locale::format(
                    "{filter} · {unread}",
                    &[("filter", name), ("unread", unread_chats_label(unread))],
                ));
            }
            menu = menu.item(item.lead(lead));
        }
    }
    menu.build(kit(), layer).grow(1.0).min_w(0.0)
}

fn toolbar(s: &State, layer: &mut Vec<El>) -> El {
    let compact = compact(s);
    let size = if compact { 30.0 } else { 32.0 };
    let primary = if s.section == Section::Messages && !s.preferences.open {
        chat_filter(s, size, layer)
    } else {
        let name = locale::tr("Messages");
        toolbar_button(
            row()
                .key("back-to-messages")
                .grow(1.0)
                .min_w(0.0)
                .h(locale::scale(size))
                .px(6.0)
                .gap(4.0)
                .center_y(),
            false,
        )
        .label(name.clone())
        .help(name.clone())
        .on_press_tx(|s: &mut State, tx| {
            let screen = Screen::Chats(s.chat_kind);
            show(s, screen, tx);
            tx.focus(FILTER, true);
        })
        .child(icon(&BACK, 14.0).color(MUTED).a11y_hidden())
        .child(toolbar_label(name))
    };
    let mut bar = row()
        .key("sidebar-toolbar")
        .w_full()
        .gap(4.0)
        .center_y()
        .child(primary);
    for screen in [Screen::Calls, Screen::Status] {
        let (glyph, name) = screen.label();
        let selected = !s.preferences.open && Screen::current(s) == screen;
        bar = bar.child(
            toolbar_icon(name, glyph, name, selected, size)
                .checked(selected)
                .on_press_tx(move |s: &mut State, tx| show(s, screen, tx)),
        );
    }
    bar.child(
        toolbar_icon(
            SEARCH_BUTTON,
            &glyphs::SEARCH,
            search_label(s),
            s.search.open,
            size,
        )
        .expanded(s.search.open)
        .controls(SEARCH_FIELD)
        .focusable(true)
        .on_press_tx(|s: &mut State, tx| {
            if s.search.open {
                dismiss_search(s, tx);
            } else {
                s.open_search(tx);
            }
        }),
    )
    .child(
        toolbar_icon(
            "settings",
            &super::preferences::SETTINGS,
            "Settings",
            s.preferences.open,
            size,
        )
        .focusable(true)
        .on_press_tx(|s: &mut State, tx| s.open_preferences(tx)),
    )
}

fn search_label(s: &State) -> &'static str {
    match s.section {
        Section::Calls if !s.preferences.open => "Search calls",
        Section::Status if !s.preferences.open => "Search status",
        _ => "Search chats and messages",
    }
}

pub(super) fn focus_search(tx: &mut Tx) {
    tx.focus(SEARCH_INPUT, false);
}

pub(super) fn dismiss_search(s: &mut State, tx: &mut Tx) {
    s.close_search();
    tx.focus(SEARCH_BUTTON, true);
}

fn search_field(s: &State, reduced_motion: bool) -> El {
    let name = locale::tr(search_label(s));
    let input = TextInput::new(&s.search.edit)
        .leading_icon(&glyphs::SEARCH)
        .placeholder(name.clone())
        .width(None)
        .height(density(s, 38.0, 34.0))
        .on_edit(|s: &mut State| &mut s.search.edit)
        .on_key(|s: &mut State, event, tx| {
            if event.key == rune::Key::Escape {
                dismiss_search(s, tx);
                return true;
            }
            if event.key == rune::Key::Enter
                && let Some(target) = super::search::phone_target(s)
                && super::search::chat_index_for_number(s, &target).is_none()
            {
                s.open_number();
                return true;
            }
            false
        })
        .build(kit())
        .key(SEARCH_INPUT)
        .label(name)
        .hover(Color::TRANSPARENT)
        .press(Color::TRANSPARENT);
    let field = row()
        .key(SEARCH_FIELD)
        .w_full()
        .gap(4.0)
        .center_y()
        .child(input.grow(1.0).min_w(0.0))
        .child(
            toolbar_icon("close-search", &glyphs::CLOSE, "Close search", false, 28.0)
                .focusable(true)
                .on_press_tx(dismiss_search),
        );
    if reduced_motion {
        field.transition(Transition::identity())
    } else {
        field
            .transition(Transition::opacity())
            .transition_motion(Curve::tween(0.105, Easing::EASE_OUT), Anim::INSTANT)
    }
}

fn list_pane(s: &State, reduced_motion: bool, layer: &mut Vec<El>) -> El {
    let compact = compact(s);
    let inset = if compact { 4.0 } else { 14.0 };
    let mut pane = col()
        .key("sidebar-content")
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .instant_changes();
    let mut content = col()
        .key("sidebar-list-pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pb(inset)
        .pt(if compact { 2.0 } else { 14.0 })
        .gap(if compact { 4.0 } else { 12.0 })
        .child(toolbar(s, layer).px(if compact { 4.0 } else { 8.0 }));
    if s.search.open && !s.preferences.open {
        content = content.child(search_field(s, reduced_motion).animated_changes().px(inset));
    }
    if let Some(status) = connection_status(s) {
        content = content.child(col().key("sync-notice").w_full().px(7.0).child(status));
    }
    pane = pane.child(
        content.child(
            col()
                .key("sidebar-list")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(if compact { 8.0 } else { inset })
                .child(list_body(s)),
        ),
    );
    if let Some(footer) = super::updates::footer(s, reduced_motion) {
        pane = pane.child(footer);
    }
    pane
}

/// A single line for reconnection or account-wide catch-up.
fn connection_status(s: &State) -> Option<El> {
    let connection = &s.snapshot.connection;
    let offline = connection.sync_offline.as_ref();
    let history = connection.sync_progress.filter(|_| connection.sync_history);
    let queued = offline
        .map(|backlog| backlog.messages)
        .filter(|&count| count > 0);
    let pending = s.queued.len();
    if s.offline || pending > 0 {
        let disconnected = s.offline || connection.phase != crate::model::Phase::Connected;
        let caption = if pending == 0 {
            locale::tr("Offline · Reconnecting…")
        } else {
            locale::format(
                if disconnected {
                    "Offline · Pending: {count}"
                } else {
                    "Sending · Pending: {count}"
                },
                &[("count", pending.to_string())],
            )
        };
        let mut glyph = icon(&SYNC, 14.0).color(MINT);
        if !disconnected {
            glyph = glyph.looping(rune::LoopSpec::rotation(1.6).fps(24.0));
        }
        return Some(
            row()
                .key("outbox-status")
                .w_full()
                .center_y()
                .gap(8.0)
                .px(10.0)
                .py(7.0)
                .radius(9.0)
                .fill(MINT.alpha(0.07))
                .role("button")
                .press_on_return()
                .label(&caption)
                .help(locale::tr("Try again"))
                .cursor(rune::Cursor::Pointer)
                .on_press(|s: &mut State| {
                    let _ = s.tx.send(super::Command::Refresh);
                })
                .child(glyph)
                .child(label(caption, 12.0, INK).min_w(0.0).grow(1.0).wrap()),
        );
    }
    let status = if !connection.syncing {
        match connection.phase {
            crate::model::Phase::Reconnecting => locale::tr("Reconnecting to WhatsApp…"),
            crate::model::Phase::Error => locale::tr(connection.notice.as_deref()?),
            _ => return None,
        }
    } else if let Some(count) = queued {
        locale::format(
            if count == 1 {
                "Sync · {count} message queued"
            } else {
                "Sync · {count} messages queued"
            },
            &[("count", count.to_string())],
        )
    } else if let Some(progress) = history {
        locale::format("Sync · {progress}%", &[("progress", progress.to_string())])
    } else if offline.is_some_and(|backlog| backlog.app_data > 0) {
        locale::tr("Updating chats…")
    } else {
        locale::tr("Syncing messages…")
    };
    // At larger text sizes, the icon can carry the sync label so the count fits.
    let visible = if !connection.syncing && connection.phase == crate::model::Phase::Reconnecting {
        locale::tr("Reconnecting…")
    } else if let Some(count) = queued.filter(|_| connection.syncing)
        && s.sidebar.width() < locale::scale(270.0)
    {
        locale::format(
            if count == 1 {
                "{count} message queued"
            } else {
                "{count} messages queued"
            },
            &[("count", count.to_string())],
        )
    } else {
        status.clone()
    };
    Some(
        row()
            .key("sync-status")
            .w_full()
            .px(7.0)
            .py(5.0)
            .gap(6.0)
            .center_y()
            .radius(7.0)
            .fill(PANEL.alpha(1.0).mix(MUTED, 0.035))
            .border(1.0, MUTED.alpha(0.19))
            .role("status")
            .label(status.clone())
            .live_region(LiveRegion::Polite)
            .help(status)
            .child(icon(&SYNC, 13.0).color(MINT.mix(INK, 0.25)).a11y_hidden())
            .child(
                label(visible, 11.0, INK.mix(MUTED, 0.24))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            ),
    )
}

/// The chats, stories, calls or search results under the header.
fn list_body(s: &State) -> El {
    let mut panel = col().w_full().h_full().min_h(0.0).gap(12.0);
    if s.section == Section::Status {
        return panel.child(super::stories::list(s, s.search.edit.text.trim()));
    }
    if s.section == Section::Calls {
        return panel.child(call_filters(s));
    }
    if s.searching_chats() {
        if s.search.edit.text.trim().is_empty() {
            return panel.child(
                label(
                    locale::tr("Search chats, groups, communities, channels, lists and messages."),
                    12.0,
                    MUTED,
                )
                .padding(10.0)
                .wrap(),
            );
        }
        return panel.child(search_results(s));
    }
    if let Some(entry) = archive_entry(s) {
        panel = panel.child(entry);
    }
    // Filter once per view: the row callbacks run for every row on each
    // commit, and filtering there made each keystroke quadratic in chats.
    let rows: std::rc::Rc<[usize]> = s
        .snapshot
        .chats
        .iter()
        .enumerate()
        .filter(|(_, c)| c.archived == s.show_archived && s.chat_kind.includes(c))
        .map(|(i, _)| i)
        .collect();
    let count = rows.len();
    if count == 0 {
        return panel.child(
            label(
                super::locale::tr(if s.snapshot.chats.is_empty() {
                    "Your chats are syncing from WhatsApp."
                } else {
                    match s.chat_kind {
                        ChatKind::All | ChatKind::Chats => "No chats here yet.",
                        ChatKind::Groups => "No groups yet.",
                        ChatKind::Communities => "No communities yet.",
                        ChatKind::Channels => "No channels yet.",
                        ChatKind::Lists => "No broadcast lists yet.",
                    }
                }),
                12.0,
                MUTED,
            )
            .padding(12.0)
            .wrap(),
        );
    }
    if s.chat_kind == ChatKind::Communities {
        return panel.child(communities(s));
    }
    let row_height = super::view::density(s, 76.0, 48.0);
    panel.child(
        col()
            .key("chats")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(
                col()
                    .key(format!("chat-rows-{row_height}"))
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        count,
                        row_height,
                        {
                            let rows = rows.clone();
                            move |s: &State, i| {
                                rows.get(i)
                                    .and_then(|&n| s.snapshot.chats.get(n))
                                    .map_or("".into(), |c| c.jid.as_str().into())
                            }
                        },
                        {
                            let rows = rows.clone();
                            move |s: &State, i| match rows
                                .get(i)
                                .and_then(|&n| s.snapshot.chats.get(n))
                            {
                                Some(chat) => chat_row(s, chat),
                                None => col(),
                            }
                        },
                    )
                    .on_visible_rows(move |s: &mut State, range| {
                        let visible: Vec<_> = rows
                            .get(range)
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|&n| s.snapshot.chats.get(n))
                            .map(|c| (c.jid.clone(), c.photo_version))
                            .collect();
                        for (jid, version) in visible {
                            s.request_avatar(&jid, version);
                        }
                        false
                    }),
            ),
    )
}

#[derive(Clone)]
enum CommunityRow {
    Heading(String),
    Group(Chat),
}

/// A community's groups listed together under its name, most recent first.
fn communities(s: &State) -> El {
    let mut order: Vec<&str> = Vec::new();
    let mut groups: std::collections::HashMap<&str, Vec<&Chat>> = Default::default();
    for chat in s.visible_chats() {
        if !groups.contains_key(chat.community.as_str()) {
            order.push(chat.community.as_str());
        }
        groups
            .entry(chat.community.as_str())
            .or_default()
            .push(chat);
    }
    let mut rows = Vec::new();
    for community in order {
        let mut members = groups[community].clone();
        // Announcements first, then the groups by recent activity.
        members.sort_by_key(|c| !c.announcement);
        let name = members
            .iter()
            .map(|c| c.community_name.trim())
            .find(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| super::locale::tr("Community"));
        rows.push(CommunityRow::Heading(name));
        rows.extend(members.iter().map(|c| CommunityRow::Group((*c).clone())));
    }
    let rows = std::sync::Arc::new(rows);
    let keys = rows.clone();
    let avatars = rows.clone();
    let row_height = super::view::density(s, 76.0, 48.0);
    let list = col()
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            rows.len(),
            row_height,
            move |_: &State, i| match &keys[i] {
                CommunityRow::Heading(name) => format!("community-{i}-{name}").into(),
                CommunityRow::Group(chat) => format!("community-chat-{}", chat.jid).into(),
            },
            move |s: &State, i| match &rows[i] {
                CommunityRow::Heading(name) => row()
                    .w_full()
                    .gap(8.0)
                    .px(10.0)
                    .pt(if i == 0 { 2.0 } else { 14.0 })
                    .pb(6.0)
                    .center_y()
                    .child(icon(&COMMUNITY, 14.0).color(MINT))
                    .child(
                        label(name.clone(), 12.0, MINT)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    ),
                CommunityRow::Group(chat) => chat_row(s, chat),
            },
        )
        .on_visible_rows(move |s: &mut State, range| {
            let visible: Vec<_> = avatars
                [range.start.min(avatars.len())..range.end.min(avatars.len())]
                .iter()
                .filter_map(|row| match row {
                    CommunityRow::Group(chat) => Some((chat.jid.clone(), chat.photo_version)),
                    CommunityRow::Heading(_) => None,
                })
                .collect();
            for (jid, version) in visible {
                s.request_avatar(&jid, version);
            }
            false
        });
    col()
        .key("community-chats")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
}

/// The way into archived chats, or back out of them.
fn archive_entry(s: &State) -> Option<El> {
    let archived: Vec<_> = s
        .snapshot
        .chats
        .iter()
        .filter(|c| c.archived && s.chat_kind.includes(c))
        .collect();
    let back = s.show_archived;
    if archived.is_empty() && !back {
        return None;
    }
    let name = if back { "Back to chats" } else { "Archived" };
    let unread = archived.iter().filter(|c| c.unread > 0).count();
    let compact = super::view::compact(s);
    let mut entry = row()
        .key("archived-entry")
        .w_full()
        .h(super::view::density(s, 44.0, 40.0))
        .px(8.0)
        .gap(if compact { 8.0 } else { 12.0 })
        .center_y()
        .radius(12.0)
        .role("button")
        .label(super::locale::tr(name))
        .help(super::locale::tr(if back {
            "Back to chats"
        } else {
            "Show archived chats"
        }))
        .hover(Color::WHITE.alpha(0.045))
        .on_press(|s: &mut State| s.show_archived = !s.show_archived)
        .child(
            el().size(32.0, 32.0)
                .radius(10.0)
                .center()
                .fill(MINT.alpha(0.10))
                .border(1.0, MINT.alpha(0.08))
                .child(icon(if back { &BACK } else { &ARCHIVE }, 17.0).color(MINT)),
        )
        .child(
            label(super::locale::tr(name), 13.0, INK)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if !back {
        entry = entry.child(if unread > 0 {
            unread_badge(unread, true)
        } else {
            label(archived.len().to_string(), 12.0, MUTED)
        });
        if unread > 0 {
            entry = entry.description(unread_chats_label(unread));
        }
    }
    Some(entry)
}

enum SearchRow {
    Heading(&'static str),
    Number(crate::phone_links::PhoneTarget),
    Chat { index: usize, jid: String },
    Message(usize),
}

fn search_results(s: &State) -> El {
    let snapshot = &s.snapshot.chats;
    let mut chats: Vec<_> =
        super::search::ranked_chat_indices(snapshot, &s.search, s.search_kind).collect();
    let mut rows = Vec::new();
    if let Some(target) = super::search::phone_target(s) {
        match super::search::chat_index_for_number(s, &target) {
            Some(index)
                if !chats
                    .iter()
                    .any(|&i| snapshot[i].jid == snapshot[index].jid) =>
            {
                chats.insert(0, index)
            }
            Some(_) => {}
            None => rows.push(SearchRow::Number(target)),
        }
    }
    for screen in Screen::FILTERS {
        let Screen::Chats(kind) = screen else {
            continue;
        };
        let mut group = chats
            .iter()
            .copied()
            .filter(|&i| ChatKind::of(&snapshot[i]) == kind)
            .peekable();
        if group.peek().is_some() {
            rows.push(SearchRow::Heading(screen.label().1));
            rows.extend(group.map(|index| SearchRow::Chat {
                index,
                jid: snapshot[index].jid.clone(),
            }));
        }
    }
    let results = s.search.results_for_kind(s.search_kind);
    if let Some(results) = results.filter(|results| !results.messages.is_empty()) {
        rows.push(SearchRow::Heading("Messages"));
        rows.extend((0..results.messages.len()).map(SearchRow::Message));
    }
    let mut panel = col().key("search-results").grow(1.0).min_h(0.0).w_full();
    if s.search.searching() {
        panel = panel.child(label(locale::tr("Searching…"), 11.0, MUTED).padding(10.0));
    } else if let Some(error) = &s.search.error {
        panel = panel.child(label(locale::tr(error), 12.0, MUTED).wrap().padding(10.0));
    } else if rows.is_empty() {
        panel = panel
            .child(label(locale::tr("No matching chats or messages"), 12.0, MUTED).padding(10.0));
    }
    if results.is_some_and(|results| results.next.is_some()) {
        panel = panel.child(
            label(
                locale::tr("Showing the latest 100 matching messages"),
                11.0,
                MUTED,
            )
            .wrap()
            .padding(10.0),
        );
    }

    let rows = std::rc::Rc::new(rows);
    let keys = rows.clone();
    let list = col()
        .w_full()
        .growth(GrowthSpec::default())
        .instant_changes()
        .virtual_rows(
            rows.len(),
            density(s, 78.0, 52.0),
            move |s: &State, i| match &keys[i] {
                SearchRow::Heading(name) => format!("search-heading-{name}").into(),
                SearchRow::Number(target) => format!("search-number-{}", target.digits).into(),
                SearchRow::Chat { jid, .. } => format!("search-chat-{jid}").into(),
                SearchRow::Message(index) => {
                    let m = &s.search.results.messages[*index].message;
                    format!("search-message-{}-{}-{}", m.chat, m.sender, m.id).into()
                }
            },
            move |s: &State, i| match &rows[i] {
                SearchRow::Heading(name) => label(locale::tr(name), 11.0, MINT).padding(10.0),
                SearchRow::Number(target) => number_row(s, target),
                // A scroll remount can run after the snapshot changed.
                SearchRow::Chat { index, jid } => s
                    .snapshot
                    .chats
                    .get(*index)
                    .filter(|chat| chat.jid == *jid)
                    .map_or_else(col, |chat| chat_row(s, chat)),
                SearchRow::Message(index) => search_message_row(s, *index),
            },
        );
    panel.child(
        col()
            .key(format!("search-scroll-{}", s.search.edit.text.trim()))
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
    )
}

fn number_row(s: &State, target: &crate::phone_links::PhoneTarget) -> El {
    let available = s.snapshot.connection.phase == crate::model::Phase::Connected || s.config.demo;
    let detail = if s.busy {
        "Checking WhatsApp…"
    } else if available {
        "Message this number"
    } else {
        "Connect to WhatsApp to message this number"
    };
    let compact = compact(s);
    let height = density(s, 76.0, 54.0);
    let mut row = row()
        .key(format!("number-row-{}", target.digits))
        .w_full()
        .h(height)
        .min_h(height)
        .max_h(height)
        .px(if compact { 8.0 } else { 10.0 })
        .gap(if compact { 8.0 } else { 10.0 })
        .center_y()
        .radius(if compact { 8.0 } else { 13.0 })
        .role("button")
        .label(locale::format(
            "Message {number}",
            &[("number", target.display.clone())],
        ))
        .child(
            el().size(38.0, 38.0)
                .radius(19.0)
                .center()
                .fill(MINT.alpha(0.14))
                .child(icon(&CHAT, 18.0).color(MINT)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(if compact { 3.0 } else { 7.0 })
                .child(title(&target.display, 13.0).truncate())
                .child(
                    label(
                        locale::tr(detail),
                        11.0,
                        if available { MINT } else { MUTED },
                    )
                    .truncate(),
                ),
        );
    if available && !s.busy {
        row = row
            .hover(Color::WHITE.alpha(0.035))
            .focusable(true)
            .press_on_return()
            .on_press(|s: &mut State| s.open_number());
    }
    row
}

fn search_message_row(s: &State, index: usize) -> El {
    let hit = &s.search.results.messages[index];
    let mut chat = hit.chat.clone();
    chat.preview = hit.excerpt.clone();
    chat.preview_kind = hit.message.kind.clone();
    chat.preview_status = hit.message.status.clone();
    chat.preview_from_me = hit.message.from_me;
    chat.updated_at = hit.message.timestamp;
    chat.unread = 0;
    let hit = hit.clone();
    chat_row(s, &chat)
        .fill(if s.highlighted.as_deref() == Some(&hit.message.id) {
            MINT.alpha(0.10)
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |s: &mut State| s.jump(hit.clone()))
}

/// A chat's name; the placeholders for nameless chats follow the UI language.
/// A community's announcement group reads "Announcements", as on phones.
pub(super) fn chat_title(chat: &Chat) -> String {
    if chat.announcement {
        return super::locale::tr("Announcements");
    }
    match chat.name.as_str() {
        "Unknown contact" | "Unnamed group" | "Broadcast list" => super::locale::tr(&chat.name),
        name => name.to_owned(),
    }
}

fn chat_row(s: &State, chat: &Chat) -> El {
    let compact = super::view::compact(s);
    let selected = s.selected.as_deref() == Some(&chat.jid);
    let jid = chat.jid.clone();
    // Keep the name at the same height whether the preview has an unread badge or not.
    let mut preview = row()
        .w_full()
        .min_w(0.0)
        .min_h(locale::scale(18.0))
        .gap(4.0)
        .center_y();
    let is_call = matches!(
        chat.preview_kind.as_str(),
        "call" | "voice_call" | "video_call"
    );
    if chat.preview_from_me && !is_call {
        preview = preview.child(status_icon(&chat.preview_status, 12.0));
    }
    if let Some(glyph) = kind_icon(&chat.preview_kind) {
        preview = preview.child(icon(glyph, 13.0).color(MUTED));
    }
    preview = preview.child(
        label(
            if is_call || matches!(chat.preview_kind.as_str(), "view_once" | "placeholder") {
                super::locale::tr(&chat.preview)
            } else {
                // Previews read like the message: WhatsApp's *markers* are not shown.
                super::formatting::plain(&chat.preview)
            },
            11.0,
            MUTED,
        )
        .grow(1.0)
        .min_w(0.0)
        .truncate(),
    );
    if chat.pinned {
        preview = preview.child(
            icon(&super::context_menu::PIN, 13.0)
                .color(MUTED)
                .help(super::locale::tr("Pinned chat")),
        );
    }
    if chat.muted {
        preview = preview.child(
            icon(&super::context_menu::MUTE, 13.0)
                .color(MUTED)
                .help(super::locale::tr("Muted notifications")),
        );
    }
    if chat.unread > 0 {
        preview = preview.child(unread_badge(chat.unread as usize, chat.muted));
    }
    let context = chat.clone();
    let height = super::view::density(s, 76.0, 48.0);
    let name = chat_title(chat);
    let header = row()
        .gap(6.0)
        .center_y()
        .child(
            title(name.clone(), 13.0)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help_when_truncated(name.clone()),
        )
        .child(
            label(
                super::times::chat_date(chat.updated_at),
                9.0,
                if selected { MINT } else { MUTED },
            )
            .max_w(if compact { 96.0 } else { 104.0 })
            .truncate(),
        );
    let row = row()
        .key(format!("chat-row-{}", chat.jid))
        .w_full()
        .h(height)
        .min_h(height)
        .max_h(height)
        .px(if compact { 8.0 } else { 10.0 })
        .gap(if compact { 8.0 } else { 10.0 })
        .center_y()
        .radius(if compact { 8.0 } else { 13.0 })
        .fill(if selected {
            MINT.alpha(0.10)
        } else {
            Color::TRANSPARENT
        })
        .hover(Color::WHITE.alpha(0.035))
        .press(MINT.alpha(0.08))
        .press_on_return()
        .role("button")
        .label(name)
        .on_secondary_press(move |s: &mut State, p, _| s.chat_menu(context.clone(), p))
        .on_press_tx(move |s: &mut State, tx| {
            if s.is_current_chat(&jid) {
                return;
            }
            s.select(jid.clone());
            tx.instant();
            tx.scroll_to_bottom_instant("messages");
        })
        // The status ring is wider than a plain avatar. Reserve its width in every row.
        .child(
            el().w(if compact { 34.0 } else { 42.0 })
                .center()
                .child(super::stories::chat_avatar(s, chat)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(if compact { 2.0 } else { 7.0 })
                .child(header)
                .child(preview),
        );
    if chat.unread == 0 {
        row
    } else {
        row.description(if chat.unread == 1 {
            locale::tr("1 unread message")
        } else {
            locale::format(
                "{count} unread messages",
                &[("count", chat.unread.to_string())],
            )
        })
    }
}

fn unread_chats_label(count: usize) -> String {
    if count == 1 {
        locale::tr("1 unread chat")
    } else {
        locale::format("{count} unread chats", &[("count", count.to_string())])
    }
}

fn badge_count(count: usize) -> String {
    if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    }
}

fn unread_badge(count: usize, muted: bool) -> El {
    let ink = if muted { MUTED } else { MINT };
    let height = locale::scale(18.0);
    el().min_w(height)
        .h(height)
        .px(4.0)
        .center()
        .radius(height / 2.0)
        .fill(ink.alpha(0.12))
        .border(1.0, ink.alpha(0.23))
        .a11y_hidden()
        .child(
            rune::text(badge_count(count))
                .font(locale::style(9.0, 650.0))
                .color(ink),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CallFilter {
    All,
    Missed,
    Voice,
    Video,
}

impl CallFilter {
    fn includes(self, call: &Call) -> bool {
        match self {
            Self::All => true,
            Self::Missed => {
                call.from_me != Some(true) && call.outcome.trim_start_matches("result_") == "missed"
            }
            Self::Voice => !call.video,
            Self::Video => call.video,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All calls",
            Self::Missed => "Missed calls",
            Self::Voice => "Voice calls",
            Self::Video => "Video calls",
        }
    }
}

fn call_filters(s: &State) -> El {
    const MISSED: Icon = Icon {
        name: "missed-call",
        view: 24.0,
        body: r#"<path d="M4 5h6M4 5v6m0-6 10 10 6-6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };
    let mut filters = col()
        .key("call-filters")
        .w_full()
        .gap(5.0)
        .padding(4.0)
        .role("group")
        .label(locale::tr("Call history"))
        .child(title(locale::tr("Call history"), 14.0).px(8.0).py(9.0));
    for (filter, glyph) in [
        (CallFilter::All, &CLOCK),
        (CallFilter::Missed, &MISSED),
        (CallFilter::Voice, &PHONE),
        (CallFilter::Video, &super::calling::VIDEO),
    ] {
        let active = s.call_filter == filter;
        let name = locale::tr(filter.label());
        let color = if active { MINT } else { INK };
        filters = filters.child(
            option_surface(row().w_full().center_y().gap(12.0), active)
                .py(density(s, 12.0, 8.0))
                .role("button")
                .checked(active)
                .label(&name)
                .focusable(true)
                .press_on_return()
                .on_press_tx(move |s: &mut State, tx| {
                    s.call_filter = filter;
                    tx.scroll_to_y("calls", 0.0);
                })
                .child(icon(glyph, 18.0).color(if active { MINT } else { MUTED }))
                .child(label(name, 13.0, color).grow(1.0).min_w(0.0).wrap()),
        );
    }
    filters
}

fn calls(s: &State) -> El {
    let compact = super::view::compact(s);
    let query = super::search::fold(s.search.edit.text.trim());
    let calls: std::rc::Rc<[usize]> = s
        .snapshot
        .calls
        .iter()
        .enumerate()
        .filter(|(_, call)| {
            s.call_filter.includes(call)
                && (query.is_empty() || super::search::fold(&call.name).contains(&query))
        })
        .map(|(i, _)| i)
        .collect();
    let count = calls.len();
    let mut body = col().w_full().h_full().child(
        row()
            .h(super::view::density(s, 76.0, 48.0))
            .px(if compact { 15.0 } else { 24.0 })
            .gap(if compact { 9.0 } else { 12.0 })
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], BORDER)
            .child(icon(&PHONE, if compact { 20.0 } else { 23.0 }).color(MINT))
            .child(
                title(locale::tr(s.call_filter.label()), 18.0)
                    .min_w(0.0)
                    .truncate()
                    .help_when_truncated(locale::tr(s.call_filter.label())),
            )
            .child(el().grow(1.0))
            .child(label(
                if count == 1 {
                    locale::tr("1 call")
                } else {
                    locale::format("{count} calls", &[("count", count.to_string())])
                },
                12.0,
                MUTED,
            )),
    );
    if count == 0 {
        if !query.is_empty() || s.call_filter != CallFilter::All {
            return body.child(
                col()
                    .grow(1.0)
                    .w_full()
                    .center()
                    .gap(16.0)
                    .padding(20.0)
                    .child(title(locale::tr("No matching calls"), 20.0).wrap())
                    .child(if !query.is_empty() {
                        secondary("Clear search", |s| s.search.clear())
                    } else {
                        secondary("All calls", |s| s.call_filter = CallFilter::All)
                    }),
            );
        }
        return body.child(
            col()
                .grow(1.0)
                .w_full()
                .center()
                .gap(12.0)
                .padding(24.0)
                .child(
                    el().size(60.0, 60.0)
                        .radius(20.0)
                        .center()
                        .fill(MINT.alpha(0.08))
                        .child(icon(&PHONE, 28.0).color(MINT)),
                )
                .child(title(locale::tr("No calls to show"), 20.0).wrap())
                .child(
                    label(
                        locale::tr("Call history appears here when WhatsApp syncs it."),
                        13.0,
                        MUTED,
                    )
                    .wrap(),
                ),
        );
    }
    let keys = calls.clone();
    let visible = calls.clone();
    body = body.child(
        col()
            .key("calls")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(
                col()
                    .key(format!("call-rows-{}", super::view::density(s, 82.0, 58.0)))
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        count,
                        super::view::density(s, 82.0, 58.0),
                        move |s: &State, i| {
                            let call = &s.snapshot.calls[keys[i]];
                            format!("{}:{}", call.peer, call.id).into()
                        },
                        move |s: &State, i| {
                            let c = &s.snapshot.calls[calls[i]];
                            let peer = c.peer.clone();
                            let kind = locale::tr(match (c.from_me, c.video) {
                                (Some(true), true) => "Outgoing video call",
                                (Some(true), false) => "Outgoing voice call",
                                (Some(false), true) => "Incoming video call",
                                (Some(false), false) => "Incoming voice call",
                                (None, true) => "Video call",
                                (None, false) => "Voice call",
                            });
                            let duration = c
                                .duration
                                .filter(|d| *d > 0)
                                .map(|d| format!(" · {}:{:02}", d / 60, d % 60))
                                .unwrap_or_default();
                            let outcome = match c.outcome.trim_start_matches("result_") {
                                "missed" if c.from_me == Some(true) => locale::tr("Unanswered"),
                                value => locale::tr(&value.replace('_', " ")),
                            };
                            let date = c
                                .timestamp
                                .map(|t| {
                                    locale::format(
                                        "{date} · {time}",
                                        &[
                                            ("date", super::times::copy_date(t)),
                                            ("time", super::view::clock(t)),
                                        ],
                                    )
                                })
                                .unwrap_or_default();
                            let summary = if outcome.is_empty() {
                                locale::format(
                                    "{kind}{duration}",
                                    &[("kind", kind), ("duration", duration)],
                                )
                            } else {
                                locale::format(
                                    "{kind} · {outcome}{duration}",
                                    &[("kind", kind), ("outcome", outcome), ("duration", duration)],
                                )
                            };
                            let description = if date.is_empty() {
                                summary.clone()
                            } else {
                                locale::format(
                                    "{summary} · {date}",
                                    &[("summary", summary.clone()), ("date", date.clone())],
                                )
                            };
                            let detail_color = if CallFilter::Missed.includes(c) {
                                Color {
                                    r: 1.0,
                                    g: 0.32,
                                    b: 0.32,
                                    a: 1.0,
                                }
                            } else {
                                MUTED
                            };
                            let row_height = super::view::density(s, 82.0, 58.0);
                            row()
                                .h(row_height)
                                .min_h(row_height)
                                .w_full()
                                .px(if compact { 15.0 } else { 24.0 })
                                .gap(if compact { 9.0 } else { 14.0 })
                                .center_y()
                                .hover(Color::WHITE.alpha(0.025))
                                .role("button")
                                .label(super::locale::format(
                                    "Open conversation with {name}",
                                    &[("name", c.name.clone())],
                                ))
                                .description(description)
                                .help(super::locale::tr("Open conversation"))
                                .focusable(true)
                                .press_on_return()
                                .disabled(peer.is_empty())
                                .on_press(move |s: &mut State| {
                                    if !peer.is_empty() {
                                        s.select(peer.clone())
                                    }
                                })
                                .child(media::avatar(
                                    s,
                                    &c.peer,
                                    &c.name,
                                    c.photo_version,
                                    if compact { 32.0 } else { 42.0 },
                                ))
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(5.0)
                                        .child(
                                            title(&c.name, 14.0)
                                                .truncate()
                                                .help_when_truncated(&c.name),
                                        )
                                        .child(
                                            label(&summary, 12.0, detail_color)
                                                .truncate()
                                                .help_when_truncated(summary),
                                        ),
                                )
                                .child(
                                    label(&date, 11.0, MUTED)
                                        .max_w(locale::scale(136.0))
                                        .truncate()
                                        .help_when_truncated(date),
                                )
                        },
                    )
                    .on_visible_rows(move |s: &mut State, range| {
                        for &i in visible.iter().skip(range.start).take(range.len()) {
                            if let Some(c) = s.snapshot.calls.get(i) {
                                let peer = c.peer.clone();
                                s.request_avatar(&peer, c.photo_version);
                            }
                        }
                        false
                    }),
            ),
    );
    body
}
