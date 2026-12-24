use super::{DANGER, LOGOUT, Page, State};
use crate::ui::{locale, view::*};
use rune::{Color, El, Icon, Orientation, ScrollSpec, col, el, icon, row, tok::motion};
use rune_kit::{
    glyphs,
    headless::{TabActivation, TabItem, Tabs},
};

const DISPLAY: Icon = Icon {
    name: "settings-display",
    view: 24.0,
    body: r#"<path d="M4 4h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Zm8 13v4m-4 0h8" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};
const BELL: Icon = Icon {
    name: "settings-bell",
    view: 24.0,
    body: r#"<path d="M5 10a7 7 0 0 1 14 0c0 4 2 5 2 7H3c0-2 2-3 2-7Zm4 10a4 4 0 0 0 6 0" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const STORAGE: Icon = Icon {
    name: "settings-storage",
    view: 24.0,
    body: r#"<path d="M3 13 6 4h12l3 9v6H3Zm0 0h18m-4 3h.1m-4 0h.1" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const NODES: Icon = Icon {
    name: "settings-agents",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="6" cy="12" r="3"/><circle cx="18" cy="5" r="3"/><circle cx="18" cy="19" r="3"/><path d="m9 10 6-3m-6 7 6 3"/></g>"#,
};
const SERVER: Icon = Icon {
    name: "settings-server",
    view: 24.0,
    body: r#"<path d="M3 4h18v6H3Zm0 10h18v6H3ZM7 7h.1M7 17h.1" stroke="currentColor" fill="none" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const PULSE: Icon = Icon {
    name: "settings-pulse",
    view: 24.0,
    body: r#"<path d="M2 12h5l3-9 4 18 3-9h5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

impl Page {
    pub(in crate::ui) fn icon(self) -> &'static Icon {
        match self {
            Self::Appearance => &DISPLAY,
            Self::Notifications => &BELL,
            Self::Calls => &PHONE,
            Self::Privacy => &glyphs::LOCK,
            Self::Transcription => &glyphs::MIC,
            Self::Storage => &STORAGE,
            Self::Shortcuts => &glyphs::KEYBOARD,
            Self::Mcp => &NODES,
            Self::Connection => &SERVER,
            Self::Devices => &crate::ui::sidebar::GROUP_ICON,
            Self::Debug => &PULSE,
            Self::About => &glyphs::INFO,
        }
    }

    pub(in crate::ui) fn tab_key(self) -> String {
        format!("settings-tab-{}", self.name())
    }
}

fn item(glyph: &'static Icon, name: &str, color: Color, slim: bool) -> El {
    let mut item = row()
        .w_full()
        .min_h(if slim { 36.0 } else { 40.0 })
        .center_y()
        .gap(10.0)
        .radius(10.0)
        .cursor(rune::Cursor::Pointer)
        .focus_ring(1.5, -1.5, MINT)
        .hover(Color::WHITE.alpha(0.055))
        .press(Color::WHITE.alpha(0.09))
        .motion(motion::SNAP)
        .child(icon(glyph, 18.0).color(color).a11y_hidden());
    if slim {
        item = item.center().help(locale::tr(name));
    } else {
        item = item.px(12.0).py(10.0).child(
            label(locale::tr(name), 13.0, color)
                .font(locale::style(13.0, 540.0))
                .min_w(0.0)
                .grow(1.0)
                .wrap_anywhere(),
        );
    }
    item
}

pub(super) fn width(slim: bool) -> f32 {
    if slim { 64.0 } else { locale::scale(194.0) }
}

pub(super) fn view(s: &State, slim: bool) -> El {
    let pages: Vec<_> = Page::ALL
        .into_iter()
        .filter(|page| *page != Page::Devices || s.config.connect.is_some())
        .collect();
    // Browsing with arrows must not start requests or reset a connection draft.
    let mut tabs = Tabs::new("settings")
        .label(locale::tr("Settings"))
        .orientation(Orientation::Vertical)
        .activation(TabActivation::Manual)
        .tablist(col().w_full().gap(3.0).py(4.0));
    for (index, &page) in pages.iter().enumerate() {
        let selected = page == s.preferences.page;
        let color = if selected { MINT } else { INK.alpha(0.8) };
        let mut trigger = item(page.icon(), page.name(), color, slim)
            .key(page.tab_key())
            .fill(if selected {
                MINT.alpha(0.12)
            } else {
                Color::TRANSPARENT
            });
        if matches!(page, Page::Privacy | Page::Mcp | Page::Debug) {
            trigger = trigger.mt(10.0);
        }
        if selected {
            tabs = tabs.selected(index);
            trigger = trigger.child(
                el().key(format!("settings-marker-{}", page.name()))
                    .matched("settings-selection")
                    .matched_in_place()
                    .matched_motion(motion::SNAP)
                    .pin(Some(0.0), None, None, None)
                    .w(3.0)
                    .h(18.0)
                    .radius(2.0)
                    .fill(MINT),
            );
        }
        tabs = tabs.tab(
            TabItem::new(page.name(), locale::tr(page.name()))
                .controls("settings-content")
                .trigger(trigger),
        );
    }
    let list = tabs
        .on_select(move |s: &mut State, i, _| {
            if s.preferences.page != pages[i] || s.reset_settings_search() {
                s.preferences_page(pages[i]);
            }
        })
        .build_tablist();

    let rail = col()
        .w(width(slim))
        .h_full()
        .px(if slim { 10.0 } else { 12.0 })
        .py(12.0)
        .gap(10.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], BORDER);
    let rail = if slim {
        rail
    } else {
        rail.child(super::search::input(s))
    };
    rail.child(
        col()
            .key("settings-pages")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(8.0)
            .child(list),
    )
    .child(el().w_full().h(1.0).fill(BORDER))
    .child(
        item(&LOGOUT, "Log out", DANGER, slim)
            .key("settings-logout")
            .role("button")
            .label(locale::tr("Log out"))
            .help(locale::tr(if s.config.connect.is_some() {
                "Unlink the server from WhatsApp. Your saved history stays on the server."
            } else {
                "Unlink this device from WhatsApp"
            }))
            .focusable(true)
            .press_on_return()
            .hover(DANGER.alpha(0.08))
            .on_press(|s: &mut State| {
                s.preferences.logout = true;
                s.preferences.error = None;
            }),
    )
}
