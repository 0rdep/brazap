use rune::tok::motion;
use rune::{Color, Cx, El, FileDialogOptions, Icon, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};
use serde_json::json;

use super::{State, actions, details, locale, media, sidebar};
use crate::model::{Message, MessageAction, Phase};

pub(super) const BRAND_HERO: &str = "brazap-logo";

pub(super) const INK: Color = Color {
    r: 0.815,
    g: 0.88,
    b: 0.913,
    a: 1.0,
};
pub(super) const MUTED: Color = Color {
    r: 0.283,
    g: 0.352,
    b: 0.392,
    a: 1.0,
};
pub(super) const MINT: Color = Color {
    r: 0.120,
    g: 0.738,
    b: 0.44,
    a: 1.0,
};
pub(super) const PANEL: Color = Color {
    r: 0.0056,
    g: 0.0103,
    b: 0.0160,
    a: 0.9,
};
pub(super) const BORDER: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.065,
};
pub(super) const CONTROL_BORDER: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.13,
};
pub(super) const CHAT: Icon = Icon {
    name: "brazap-chat",
    view: 24.0,
    body: r#"<path d="M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9l-5 3V6a2 2 0 0 1 1-2Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M8 9h9M8 13h6" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
pub(super) const SEND: Icon = Icon {
    name: "brazap-send",
    view: 24.0,
    body: r#"<path d="m4 4 17 8-17 8 3-8-3-8Zm3 8h14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
pub(super) const PLUS: Icon = Icon {
    name: "brazap-plus",
    view: 24.0,
    body: r#"<path d="M12 5v14M5 12h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
pub(super) const MEDIA: Icon = Icon {
    name: "brazap-media",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="16" rx="3" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="m4 17 5-5 4 4 3-3 4 4" stroke="currentColor" fill="none" stroke-width="1.6"/><circle cx="15.5" cy="8.5" r="1.5" fill="currentColor"/>"#,
};
pub(super) const STICKER: Icon = Icon {
    name: "brazap-sticker",
    view: 24.0,
    body: r#"<path d="M20 13V7a3 3 0 0 0-3-3H7a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h6l7-7Zm0 0h-4a3 3 0 0 0-3 3v4" stroke="currentColor" fill="none" stroke-width="1.6"/><path d="M8 9h.1M14 9h.1M8 13c2 2 4 2 6 0" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
pub(super) const FILE: Icon = Icon {
    name: "brazap-file",
    view: 24.0,
    body: r#"<path d="M14 3H6v18h12V7l-4-4Zm0 0v5h4M9 12h6M9 16h6" stroke="currentColor" stroke-width="1.6" fill="none" stroke-linejoin="round"/>"#,
};

const VIDEO: Icon = Icon {
    name: "video",
    view: 24.0,
    body: r#"<rect x="3" y="5" width="12" height="14" rx="3" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="m15 10 6-4v12l-6-4" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};
const PERSON: Icon = Icon {
    name: "shared-contact",
    view: 24.0,
    body: r#"<circle cx="12" cy="8.5" r="3.6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M5 19.5c1.2-3.3 3.8-5 7-5s5.8 1.7 7 5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
pub(super) const BUSINESS: Icon = Icon {
    name: "business-account",
    view: 24.0,
    body: r#"<path d="M4 9.5 5.5 4h13L20 9.5M4 9.5c0 1.7 1.3 2.8 2.7 2.8s2.6-1.1 2.6-2.8c0 1.7 1.2 2.8 2.7 2.8s2.7-1.1 2.7-2.8c0 1.7 1.2 2.8 2.6 2.8S20 11.2 20 9.5M5.5 12v8h13v-8M10 20v-4.5h4V20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
pub(super) const PHONE: Icon = Icon {
    name: "calls",
    view: 24.0,
    body: r#"<path d="m7 3 3 5-3 3c1.5 3 3 4.5 6 6l3-3 5 3c-1 4-3 5-6 3C9 18 6 15 3 9 1 6 3 4 7 3Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
pub(super) const AUDIO: Icon = Icon {
    name: "audio",
    view: 24.0,
    body: r#"<rect x="9" y="3" width="6" height="12" rx="3" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M6 10v2a6 6 0 0 0 12 0v-2M12 18v3m-4 0h8" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};
const MOBILE: Icon = Icon {
    name: "mobile-phone",
    view: 24.0,
    body: r#"<rect x="7" y="3" width="10" height="18" rx="2.2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M11 18h2" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};
const CHECK: Icon = Icon {
    name: "sent",
    view: 24.0,
    body: r#"<path d="m4 12 5 5L20 6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const CHECKS: Icon = Icon {
    name: "delivered",
    view: 24.0,
    body: r#"<path d="m2 12 4 5L17 6m-6 9 2 2L23 6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) const CLOCK: Icon = Icon {
    name: "sending",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M12 7v5l3 2" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};

/// WhatsApp's view-once mark: a "1" inside an open circle.
pub(super) const VIEW_ONCE: Icon = Icon {
    name: "view-once",
    view: 24.0,
    body: r#"<path d="M12 3.5A8.5 8.5 0 1 1 5.99 5.99" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/><path d="M10.2 9.3 12.6 7.6v8.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// The round "1" switch beside Send that makes photos, videos or a voice
/// message view once. It lights up in mint while on.
pub(super) fn view_once_toggle(
    on: bool,
    enabled: bool,
    size: f32,
    unavailable: &str,
    action: fn(&mut State),
) -> El {
    el().size(size, size)
        .radius(size / 2.0)
        .center()
        .fill(if on { MINT } else { Color::WHITE.alpha(0.035) })
        .border(1.0, if on { MINT } else { CONTROL_BORDER })
        .hover(if on {
            MINT.alpha(0.85)
        } else {
            MINT.alpha(0.12)
        })
        .opacity(if enabled { 1.0 } else { 0.4 })
        .role("checkbox")
        .label(super::locale::tr(if on {
            "View once is on"
        } else {
            "View once is off"
        }))
        .help(super::locale::tr(if enabled {
            "View once"
        } else {
            unavailable
        }))
        .motion(motion::SNAPPY)
        .on_press(move |s: &mut State| {
            if enabled {
                action(s);
            }
        })
        .child(icon(&VIEW_ONCE, size * 0.52).color(if on { Color::BLACK } else { MUTED }))
}

/// A view-once message in the conversation: its type, never its media. Received
/// ones open only on the phone; WhatsApp does not deliver them to linked devices.
fn view_once_content(message: &Message, mine: bool) -> El {
    let name = match message.view_once.as_str() {
        "image" => "View once photo",
        "video" => "View once video",
        "audio" => "View once voice message",
        _ => "View once message",
    };
    let mut text = col()
        .gap(4.0)
        .min_w(0.0)
        .child(label(super::locale::tr(name), 13.0, INK));
    if !mine {
        text = text.child(label(
            super::locale::tr("Open it on your phone"),
            11.0,
            MUTED,
        ));
    }
    row()
        .gap(11.0)
        .center_y()
        .min_w(200.0)
        .child(
            el().size(36.0, 36.0)
                .radius(18.0)
                .center()
                .fill(MINT.alpha(0.12))
                .border(1.0, MINT.alpha(0.28))
                .child(icon(&VIEW_ONCE, 19.0).color(MINT)),
        )
        .child(text)
}

pub(super) fn kind_icon(kind: &str) -> Option<&'static Icon> {
    match kind {
        "view_once" => Some(&VIEW_ONCE),
        "file" => Some(&FILE),
        "image" => Some(&MEDIA),
        "video" => Some(&VIDEO),
        "sticker" => Some(&STICKER),
        "audio" => Some(&AUDIO),
        "call" | "voice_call" => Some(&PHONE),
        "video_call" => Some(&VIDEO),
        "template" | "contact" => Some(&CHAT),
        _ => None,
    }
}

pub(super) fn status_icon(status: &str, size: f32) -> El {
    let (glyph, name, color) = match status {
        "read" => (
            &CHECKS,
            "Read",
            Color {
                r: 0.12,
                g: 0.55,
                b: 1.0,
                a: 1.0,
            },
        ),
        "delivered" => (&CHECKS, "Delivered", MUTED),
        "sent" => (&CHECK, "Sent", MUTED),
        "queued" | "sending" => (&CLOCK, "Sending", MUTED),
        "failed" => (
            &glyphs::CLOSE,
            "Not sent",
            Color {
                r: 0.9,
                g: 0.14,
                b: 0.19,
                a: 1.0,
            },
        ),
        _ => (&CHECK, "Received", MUTED),
    };
    el().size(size, size)
        .help(super::locale::tr(name))
        .label(super::locale::tr(name))
        .child(if status == "sending" {
            icon(glyph, size)
                .color(color)
                .looping(rune::LoopSpec::rotation(2.0).fps(24.0))
        } else {
            icon(glyph, size).color(color)
        })
}

pub(super) fn label(value: impl Into<String>, size: f32, color: Color) -> El {
    text(value)
        .font(super::locale::style(size, 450.0))
        .color(color)
}
pub(super) fn title(value: impl Into<String>, size: f32) -> El {
    text(value)
        .font(super::locale::style(size, 620.0))
        .color(INK)
}
/// Blurs only the card. Full-window modal scrims are plain dark tint: Rune
/// re-blurs a backdrop on every frame (nothing is cached) and a blur on screen
/// turns off partial redraw, which integrated GPUs feel behind a moving video.
pub(super) fn glass(body: El) -> El {
    panel(body.backdrop_blur(18.0))
}

/// Stationary panes already sit on our tinted background; their full-window
/// blur added GPU passes without useful detail. Keep true blur for overlays.
pub(super) fn panel(body: El) -> El {
    body.fill(PANEL)
        .border(1.0, BORDER)
        .radius(22.0)
        .shadow(16.0, 48.0, Color::BLACK.alpha(0.2))
}
pub(super) fn kit() -> &'static Kit {
    static KITS: std::sync::OnceLock<Vec<Kit>> = std::sync::OnceLock::new();
    &KITS.get_or_init(|| {
        let mut kits = Vec::new();
        for family in
            ["system", "Inter", "Segoe UI", "Arial", "monospace"].map(super::fonts::family)
        {
            for size in 11..=19 {
                let mut k = Kit::neutral(true);
                k.c.text_accent = MINT;
                k.c.border_focus = MINT;
                k.c.bg_accent = MINT;
                for style in [
                    &mut k.ty.ui,
                    &mut k.ty.ui_medium,
                    &mut k.ty.ui_compact,
                    &mut k.ty.small,
                    &mut k.ty.small_medium,
                    &mut k.ty.body,
                    &mut k.ty.body_medium,
                    &mut k.ty.text_small,
                    &mut k.ty.text_small_medium,
                    &mut k.ty.text_xsmall,
                    &mut k.ty.text_xsmall_medium,
                ] {
                    style.family = family;
                    style.size *= size as f32 / 13.0;
                    style.line_height *= size as f32 / 13.0;
                }
                kits.push(k);
            }
        }
        kits
    })[super::locale::kit_index()]
}

/// Animate the content once, never the full-window scrim or the layout
/// behind it. Closing a dialog releases its focus and hit targets immediately.
pub(super) fn dialog_card(content: El) -> El {
    dialog_entrance(glass(content).fill(PANEL.alpha(0.97)))
}

pub(super) fn dialog_entrance(card: El) -> El {
    card.transition(rune::Transition::offset(0.0, 6.0).combined(rune::Transition::opacity()))
        .transition_motion(motion::SNAP, rune::Anim::INSTANT)
        .enter_in_instant()
}

pub(super) fn option_surface(body: El, selected: bool) -> El {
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

pub(super) fn secondary(name: &str, action: impl Fn(&mut State) + 'static) -> El {
    option_surface(label(locale::tr(name), 13.0, INK), false)
        .font(locale::style(13.0, 560.0))
        .min_h(38.0)
        .wrap()
        .role("button")
        .label(locale::tr(name))
        .focusable(true)
        .press_on_return()
        .on_press(action)
}

pub(super) fn confirmation_actions(
    name: &str,
    busy: bool,
    cancel: fn(&mut State),
    confirm: impl Fn(&mut State) + 'static,
) -> El {
    let danger = Color {
        r: 0.95,
        g: 0.33,
        b: 0.33,
        a: 1.0,
    };
    row()
        .w_full()
        .flex_wrap()
        .justify_end()
        .gap(12.0)
        .child(
            secondary("Cancel", cancel)
                .key("dialog-cancel")
                .tab_always(true)
                .autofocus()
                .disabled(busy),
        )
        .child(
            secondary(name, confirm)
                .key("dialog-confirm")
                .tab_always(true)
                .disabled(busy)
                .color(danger)
                .fill(danger.alpha(0.1))
                .border(1.0, danger.alpha(0.35))
                .hover(danger.alpha(0.18)),
        )
}

pub(super) fn button(name: &str, action: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .h(42.0)
        .px(18.0)
        .center()
        .radius(12.0)
        .fill(MINT)
        .hover(Color::WHITE.alpha(0.08))
        .press(Color::BLACK.alpha(0.08))
        .role("button")
        .label(super::locale::tr(name))
        .on_press_tx(action)
        .press_on_return()
        .motion(motion::SNAP)
        .child(
            label(super::locale::tr(name), 13.0, Color::BLACK)
                .font(super::locale::style(13.0, 650.0)),
        )
}

pub(super) fn icon_button(
    glyph: &'static Icon,
    name: &str,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    el().size(36.0, 36.0)
        .center()
        .radius(11.0)
        .fill(Color::WHITE.alpha(0.035))
        .border(1.0, CONTROL_BORDER)
        .role("button")
        .label(super::locale::tr(name))
        .help(super::locale::tr(name))
        .hover(Color::WHITE.alpha(0.05))
        .press(Color::WHITE.alpha(0.09))
        .on_press_tx(action)
        .press_on_return()
        .motion(motion::SNAP)
        .child(icon(glyph, 19.0).color(MUTED))
}

/// The saved Appearance choice, or the profile's initial density while it is
/// still unset. A demo can start compact through `BRAZAP_DEMO_DENSITY=compact`;
/// regular profiles and the default demo start regular.
pub(super) fn compact(s: &State) -> bool {
    s.preferences
        .value
        .appearance
        .compact
        .unwrap_or_else(|| s.config.compact_demo())
}

/// Fixed rows and controls grow with enlarged text: use this for the virtual
/// row height and the visible row so they always agree.
pub(super) fn density(s: &State, regular: f32, dense: f32) -> f32 {
    super::locale::scale(if compact(s) { dense } else { regular })
}

pub(super) fn logo(s: &State, size: f32) -> El {
    let base = el().size(size, size).center();
    if let Some(image) = &s.logo {
        base.pixels_fit(image.pixels(), rune::SurfaceFit::Fill)
    } else {
        base.child(icon(&CHAT, size * 0.6).color(MINT))
    }
}

pub(super) fn view(s: &State, cx: &mut Cx<State>) -> El {
    super::locale::configure(&s.preferences.value.appearance);
    let fade = if cx.is_reduced_motion() { 0.0 } else { 0.10 };
    cx.help_look(
        rune::HelpLook::system(true)
            .fill(PANEL.alpha(0.99))
            .ink(INK)
            .ring(1.0, CONTROL_BORDER)
            .radius(9.0)
            .padding(10.0, 7.0)
            .font(locale::style(12.0, 500.0))
            .max_width(Some(locale::scale(296.0)))
            .gap(7.0)
            .delay(0.45)
            .skip_delay(0.18)
            .on_focus(true)
            .fade(fade, 0.0, 1.0),
    );
    cx.focus_ring(2.0, 2.0, MINT);
    let connected = s.authenticated;
    let mut layer = Vec::new();
    let content = if s.connection.open {
        super::preferences::connection_view(s)
    } else if let Some(id) = &s.sync_id {
        super::preferences::link_device(s, id)
    } else if connected {
        sidebar::layout(s, cx, &mut layer)
    } else if super::startup::loading(s) {
        super::startup::view(s, cx.is_reduced_motion())
    } else {
        pairing(s, &mut layer)
    };
    let mut root = el()
        .key("brazap-window")
        .on_layout(|s: &mut State, b| s.viewport = [b[2], b[3]])
        .w_full()
        .h_full()
        .fill(Color {
            r: 0.0024,
            g: 0.0040,
            b: 0.0070,
            a: 1.0,
        })
        .gradient(
            Color {
                r: 0.0052,
                g: 0.0103,
                b: 0.0144,
                a: 1.0,
            },
            Color {
                r: 0.0021,
                g: 0.0033,
                b: 0.0065,
                a: 1.0,
            },
        );
    root = root.child(content);
    // Keep notices clear of the composer, including multiline drafts.
    let in_chat = connected
        && s.selected.is_some()
        && s.section == super::Section::Messages
        && !s.preferences.open
        && !s.connection.open
        && s.sync_id.is_none();
    let feedback_top = in_chat.then(|| {
        if compact(s) {
            density(s, 76.0, 48.0) + 10.0
        } else {
            102.0
        }
    });
    let feedback_bottom = (!in_chat).then_some(18.0);
    if !connected
        && !s.connection.open
        && !(s.config.connect.is_some()
            && super::startup::loading(s)
            && super::startup::failure(s).is_some())
    {
        root = root.child(super::preferences::connection_button(s));
    }
    if let Some((notice, _)) = s.notice.as_ref().filter(|(notice, _)| {
        s.error.is_none() && !(s.preferences.open && notice == "Settings saved")
    }) {
        let mut toast = row()
            .key("notice-banner")
            .pin(None, feedback_top, Some(24.0), feedback_bottom)
            .max_w(locale::scale(390.0))
            .padding(12.0)
            .px(16.0)
            .gap(10.0)
            .center_y()
            .radius(14.0)
            .fill(PANEL)
            .border(1.0, BORDER)
            .shadow(10.0, 30.0, Color::BLACK.alpha(0.3))
            .role("status")
            .live_region(rune::LiveRegion::Polite)
            .label(super::locale::tr(notice))
            .transition(
                rune::Transition::offset(0.0, 10.0)
                    .combined(rune::Transition::opacity())
                    .springs(rune::tok::motion::pair::SNAP),
            );
        // "Creating sticker…" is still working; finished notices get a check.
        if s.sticker_jobs == 0 {
            toast = toast.child(icon(&glyphs::CHECK, 15.0).color(MINT));
        }
        root = root.child(
            toast.child(
                label(super::locale::tr(notice), 13.0, INK)
                    .min_w(0.0)
                    .wrap_anywhere(),
            ),
        );
    }
    if let Some(error) = &s.error {
        let mut banner = row()
            .key("error-banner")
            .role("alert")
            .live_region(rune::LiveRegion::Assertive)
            .label(locale::tr(error))
            .pin(Some(24.0), feedback_top, Some(24.0), feedback_bottom)
            .padding(14.0)
            .gap(12.0)
            .center_y()
            .radius(14.0)
            .fill(Color {
                r: 0.048,
                g: 0.013,
                b: 0.019,
                a: 1.0,
            })
            .border(1.0, Color::WHITE.alpha(0.1))
            .child(label(super::locale::tr(error), 13.0, INK).grow(1.0).wrap());
        if error == super::SSH_LOAD_ERROR {
            banner = banner.child(secondary("Try again", |s| {
                s.error = None;
                let _ = s.tx.send(super::Command::Refresh);
            }));
        }
        root = root.child(
            banner.child(icon_button(&glyphs::CLOSE, "Dismiss error", |s, _| {
                s.error = None
            })),
        );
    }
    let mut detail_menus = Vec::new();
    if let Some(details) = details::modal(s, &mut detail_menus) {
        layer.push(details);
        layer.extend(detail_menus);
    }
    if let Some(contact) = details::contact_modal(s) {
        layer.push(contact);
    }
    layer.extend(actions::reaction_picker(s));
    layer.extend(actions::delete_menu(s));
    if let Some(picker) = actions::forward_picker(s) {
        layer.push(picker);
    }
    if let Some(viewer) = super::stories::viewer(s).or_else(|| media::viewer(s)) {
        // The context menu must stay inside the viewer's focus scope.
        layer.push(viewer.children(media::menu(s)));
    } else {
        layer.extend(media::menu(s));
    }
    if let Some(diagnostics) = super::diagnostics::modal(s) {
        layer.push(diagnostics);
    }
    if let Some(confirm) = super::preferences::confirmation(s) {
        layer.push(confirm);
    }
    if let Some(confirm) = super::context_menu::confirmation(s) {
        layer.push(confirm);
    }
    if let Some(confirm) = actions::delete_confirmation(s) {
        layer.push(confirm);
    }
    if let Some((modal, above)) = super::attachments::modal(s) {
        layer.push(modal);
        layer.extend(above);
    }
    let mut call_menus = Vec::new();
    if let Some(call) = super::calling::overlay(s, &mut call_menus) {
        layer.push(call);
        layer.extend(call_menus);
    }
    super::global_search::dialog(s, &mut layer);
    if let Some(mcp) = super::mcp::modal(s).or_else(|| super::preferences::device_modal(s)) {
        layer.push(mcp);
    }
    rune_kit::root(root, layer).on_paste_content(|s: &mut State, content, _| s.paste_chat(content))
}

fn pairing(s: &State, layer: &mut Vec<El>) -> El {
    let connection = &s.snapshot.connection;
    let width = if s.phone_mode {
        locale::scale(390.0)
    } else {
        super::locale::scale(480.0)
    };
    let mut card = col()
        .key(if s.phone_mode {
            "link-phone"
        } else {
            "link-qr"
        })
        .transition(rune::Transition::opacity())
        .transition_motion(motion::SNAP, rune::Anim::INSTANT)
        .w_full()
        .max_w(width)
        .padding(28.0)
        .gap(if s.phone_mode { 22.0 } else { 18.0 });
    if s.phone_mode {
        let cooldown = connection.pair_retry_at.is_some_and(|at| at > s.second);
        let unavailable = s.busy || cooldown || s.phone.text.trim().is_empty();
        card = card
            .child(title(super::locale::tr("Link your WhatsApp"), 22.0))
            .child(label(super::locale::tr("Enter your phone number."), 13.0, MUTED).wrap())
            .child(super::phone::input(s, layer))
            .child(
                button(
                    if s.busy {
                        "Requesting…"
                    } else if cooldown {
                        "Please wait before retrying"
                    } else {
                        "Get pairing code"
                    },
                    |s, _| {
                        s.request_phone_pairing();
                    },
                )
                .disabled(unavailable)
                .opacity(if unavailable { 0.5 } else { 1.0 }),
            );
        if let Some(code) = &connection.pairing_code {
            card = card
                .child(title(code, 29.0).key("pairing-code").center())
                .child(label(locale::tr("On your phone: WhatsApp → Linked Devices → Link a device → Link with phone number. Enter this code there."), 12.0, MUTED)
                    .key("pairing-instructions").wrap());
            if let Some(expires) = connection.code_expires_at {
                let remaining = (expires - s.second).max(0);
                let expiry = if remaining == 0 {
                    locale::tr("Code expired. Request a new code.")
                } else {
                    locale::format(
                        "Code valid for {time}",
                        &[("time", format!("{}:{:02}", remaining / 60, remaining % 60))],
                    )
                };
                card = card.child(label(expiry, 12.0, MUTED).key("pairing-expiry"));
            }
        }
    } else {
        let qr = if let Some(code) = &s.qr {
            // Rune prepares image pixels asynchronously. Keep the generated QR's
            // dimensions from the first layout so the hero lands in its badge,
            // without waiting for image metadata or a later UI update.
            let [width, height] = code.size;
            let mut qr = el()
                .size(width as f32, height as f32)
                .pixels(code.image.pixels());
            if let Some(mark) = code.logo {
                qr = qr.child(
                    logo(s, mark.side as f32)
                        .key("qr-logo")
                        .absolute(mark.left as f32, mark.top as f32)
                        .matched(BRAND_HERO)
                        .motion(rune::tok::motion::REFLOW),
                );
            }
            qr
        } else {
            el().size(248.0, 248.0).center().child(
                label(super::locale::tr("Preparing QR code…"), 13.0, Color::BLACK)
                    .w(190.0)
                    .wrap(),
            )
        };
        card = card
            .child(
                el().w_full().center().child(
                    el().key("pairing-qr")
                        .padding(6.0)
                        .fill(Color::WHITE)
                        .radius(16.0)
                        .role("img")
                        .label(super::locale::tr("QR code"))
                        .child(qr),
                ),
            )
            .child(
                el().w_full().center().child(
                    col()
                        .max_w(width - 56.0)
                        .shrink()
                        .gap(8.0)
                        .child(
                            label(
                                super::locale::tr("1  Open WhatsApp on your phone"),
                                13.0,
                                MUTED,
                            )
                            .align(rune::Align::Start)
                            .wrap(),
                        )
                        .child(
                            label(
                                super::locale::tr("2  Go to Settings → Linked Devices"),
                                13.0,
                                MUTED,
                            )
                            .align(rune::Align::Start)
                            .wrap(),
                        )
                        .child(
                            label(
                                super::locale::tr("3  Tap Link a device and scan this code"),
                                13.0,
                                MUTED,
                            )
                            .align(rune::Align::Start)
                            .wrap(),
                        ),
                ),
            );
    }
    if connection.notice.is_some() {
        if let Some(notice) = &connection.notice {
            card = card.child(label(super::locale::tr(notice), 12.0, MUTED).wrap());
        }
        card = card.child(button("Try again", |s, _| s.tool("reconnect", json!({}))));
    }
    if !s.phone_mode {
        card = card.child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(el().grow(1.0).h(1.0).fill(CONTROL_BORDER))
                .child(label(super::locale::tr("or"), 12.0, MUTED))
                .child(el().grow(1.0).h(1.0).fill(CONTROL_BORDER)),
        );
    }
    let alternative = if s.phone_mode {
        "Use QR code"
    } else {
        "Link with phone number"
    };
    let mut alternative_button = row()
        .key("pairing-alternative")
        .press_on_return()
        .w_full()
        .h(super::locale::scale(42.0))
        .center()
        .radius(12.0)
        .role("button")
        .label(super::locale::tr(alternative))
        .hover(MINT.alpha(0.06))
        .press(MINT.alpha(0.1))
        .on_press(|s: &mut State| {
            s.phone_mode = !s.phone_mode;
            s.phone_country.close();
            if s.phone_mode {
                s.prepare_phone_formats();
            }
        })
        .child(label(super::locale::tr(alternative), 13.0, MINT));
    if !s.phone_mode {
        alternative_button = alternative_button
            .fill(MINT.alpha(0.08))
            .border(1.0, MINT.alpha(0.3));
    }
    card = card.child(alternative_button);
    el().key("pairing-screen")
        .w_full()
        .h_full()
        .padding(24.0)
        .center()
        .child(panel(card))
}

/// Keep previews over the conversation when it has room. A narrow pane
/// can't fit an album's toolbar or a caption and the attachment controls.
pub(super) fn preview_bounds(s: &State) -> [f32; 4] {
    if s.chat_bounds[2] < locale::scale(480.0) {
        [0.0, 0.0, s.viewport[0], s.viewport[1]]
    } else {
        s.chat_bounds
    }
}

pub(super) fn conversation(s: &State, jid: &str, layer: &mut Vec<El>, pane_width: f32) -> El {
    let dense = compact(s);
    let show_search = s.chat_search.open && super::search::fits_beside_chat(pane_width);
    let width = if show_search {
        pane_width - super::search::PANEL_WIDTH
    } else {
        pane_width
    };
    let chat = s.snapshot.current_chat.as_ref().filter(|c| c.jid == jid);
    let name = chat.map_or_else(|| super::locale::tr("Conversation"), sidebar::chat_title);
    let name = name.as_str();
    let status = s
        .snapshot
        .presence
        .as_ref()
        .filter(|p| p.chat == jid && s.snapshot.connection.phase == Phase::Connected);
    let active = status.is_some_and(|p| p.online);
    let presence = status.and_then(|p| {
        if p.online {
            Some(locale::tr("online"))
        } else {
            p.last_seen.map(super::times::last_seen)
        }
    });
    let identity = row()
        .key(format!("chat-identity-{jid}"))
        .transition(rune::Transition::opacity())
        .transition_motion(motion::SNAP, rune::Anim::INSTANT)
        .enter_in_instant()
        .grow(1.0)
        .min_w(0.0)
        .gap(if dense { 10.0 } else { 12.0 })
        .center_y()
        .radius(10.0)
        .press_on_return()
        .role("button")
        .label(super::locale::tr("Open chat details"))
        .help(super::locale::tr("View chat details"))
        .on_press(|s: &mut State| s.open_details())
        .child(media::avatar(
            s,
            jid,
            name,
            chat.map_or(0, |c| c.photo_version),
            if dense { 28.0 } else { 39.0 },
        ))
        .child({
            let subtitle = match (chat, presence) {
                (_, Some(presence)) => Some(presence),
                // A community's group names its community, as WhatsApp does.
                (Some(c), _) if !c.community_name.is_empty() => Some(c.community_name.clone()),
                _ => match sidebar::ChatKind::of_jid(jid) {
                    sidebar::ChatKind::Groups => Some("Group conversation"),
                    sidebar::ChatKind::Channels => Some("Channel"),
                    sidebar::ChatKind::Lists => Some("Broadcast list"),
                    _ => None,
                }
                .map(super::locale::tr),
            };
            let mut names = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(if dense { 2.0 } else { 4.0 })
                .child(title(name, 16.0).truncate().help_when_truncated(name));
            if let Some(subtitle) = subtitle {
                names = names
                    .child(label(subtitle, 11.0, if active { MINT } else { MUTED }).truncate());
            }
            names
        });
    let search = if s.chat_search.open {
        "Close search"
    } else {
        "Search this chat"
    };
    let header = row()
        .w_full()
        .h(if dense { density(s, 76.0, 48.0) } else { 76.0 })
        .px(if dense { 15.0 } else { 24.0 })
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], BORDER)
        .child(identity)
        .child(
            icon_button(&glyphs::SEARCH, search, |s, tx| {
                if s.chat_search.open {
                    s.close_chat_search()
                } else {
                    s.open_chat_search(tx)
                }
            })
            .key("chat-search-trigger")
            .expanded(s.chat_search.open)
            .fill(if s.chat_search.open {
                MINT.alpha(0.14)
            } else {
                Color::WHITE.alpha(0.035)
            }),
        );
    let header = if jid.ends_with("@g.us") {
        header
    } else {
        header
            .child(
                icon_button(&PHONE, "Voice call", |s, _| s.start_call(false))
                    .key("chat-voice-call"),
            )
            .child(
                icon_button(&super::calling::VIDEO, "Video call", |s, _| {
                    s.start_call(true)
                })
                .key("chat-video-call"),
            )
    };
    let activity = current_activity(s);
    let thumb = s.scroll_thumb.clone();
    let height = s.scroll_height.clone();
    let metrics = s.scroll_metrics.clone();
    let timeline = col()
        .key("messages")
        .instant_changes()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        // While newer pages are still to load (after a jump), the loaded end is not the
        // chat's end: sticking to it would follow every appended page down to the bottom.
        .scroll(ScrollSpec {
            stick_bottom: !s.has_newer,
        })
        .scroll_anchor()
        .on_at_bottom(|s: &mut State, at| s.detached = !at)
        // The selection preview follows the pointer over the list, and only lights after
        // it moved with Shift held, so typing capitals with the pointer elsewhere stays still.
        .on_pointer_move_local(|s: &mut State, _, tx| {
            let shifted = super::actions::shift_only(s.held_mods);
            if !s.messages_hovered || (shifted && !s.pointer_since_shift) {
                s.messages_hovered = true;
                if shifted {
                    s.pointer_since_shift = true;
                }
            } else {
                tx.live_only();
            }
        })
        .on_hover_change(|s: &mut State, inside, _| {
            s.messages_hovered = inside;
            if inside {
                if super::actions::shift_only(s.held_mods) {
                    s.pointer_since_shift = true;
                }
            } else {
                s.pointer_since_shift = false;
            }
        })
        .on_layout_tx(|s: &mut State, rect, tx| {
            s.scroll_height.set(rect[3]);
            tx.live_only();
        })
        .on_scroll_offset(move |position| {
            let h = height.get().max(1.0);
            let max = position.max[1];
            let th = (h * h / (h + max)).clamp(28.0f32.min(h), h);
            let y = if max > 0.0 {
                position.offset[1] / max * (h - th)
            } else {
                0.0
            };
            thumb.set([0.0, y, 4.0, th]);
            metrics.set([position.offset[1], max]);
        })
        .child(
            col()
                .key(format!("message-rows-{jid}"))
                .instant_changes()
                .w_full()
                .px(if dense { 15.0 } else { 24.0 })
                .pt(if dense { 8.0 } else { 16.0 })
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    s.timeline.len() + 2,
                    if dense {
                        super::locale::scale(96.0)
                    } else {
                        124.0
                    },
                    |s: &State, i| {
                        if i == 0 {
                            "history-controls".into()
                        } else if i > s.timeline.len() {
                            if s.has_newer {
                                "newer-history-controls".into()
                            } else {
                                format!("peer-activity-{}", current_activity(s)).into()
                            }
                        } else {
                            let m = &s.timeline[i - 1];
                            format!("message-{}-{}", m.sender, m.id).into()
                        }
                    },
                    |s: &State, i| {
                        let row = timeline_row(s, i);
                        // The history controls never anchor the scroll: anchored to the top one,
                        // an older page prepended under a reader at the top keeps them at the
                        // top, which loads the next page, and so on through the whole history.
                        if i == 0 || i > s.timeline.len() {
                            row.no_scroll_anchor()
                        } else {
                            row
                        }
                    },
                )
                .virtual_rows_version(s.timeline_version.wrapping_mul(4).wrapping_add(
                    match activity {
                        "typing" => 1,
                        "recording" => 2,
                        _ if s.has_newer => 3,
                        _ => 0,
                    },
                ))
                .on_visible_rows(|s: &mut State, range| {
                    let start = range.start.saturating_sub(1).min(s.timeline.len());
                    let end = (start + range.len() + 1).min(s.timeline.len());
                    s.visible_timeline = (
                        s.timeline_version,
                        media::include_grouped_stickers(s, start..end),
                    );
                    s.request_visible_chat_media();
                    s.request_transcripts(Vec::new(), false);
                    if s.detached
                        && !s.loading_chat
                        && !s.loading_older
                        && s.has_older
                        && range.start <= 4
                        && s.history_notice.is_none()
                    {
                        s.load_older();
                        return s.loading_older;
                    }
                    if range.end >= s.timeline.len().saturating_sub(4) && s.history_notice.is_none()
                    {
                        return s.load_newer();
                    }
                    false
                }),
        );
    let mut viewport = col().grow(1.0).min_h(0.0).w_full().child(timeline);
    if s.detached || s.history_focus {
        viewport = viewport.child(
            el().pin(None, Some(0.0), Some(5.0), Some(0.0))
                .w(4.0)
                .child(
                    el().absolute(0.0, 0.0)
                        .live_rect(&s.scroll_thumb)
                        .radius(2.0)
                        .fill(MUTED.alpha(0.65))
                        .cursor(rune::Cursor::ResizeRow)
                        .on_drag(|s: &mut State, d, tx| {
                            let [offset, max] = s.scroll_metrics.get();
                            let h = s.scroll_height.get();
                            let th = s.scroll_thumb.get()[3];
                            if d.phase == rune::Phase::Down {
                                d.data = offset;
                            }
                            let target = if d.cancelled() {
                                d.data
                            } else {
                                d.data + d.dy / (h - th).max(1.0) * max
                            };
                            tx.scroll_to_y("messages", target.clamp(0.0, max));
                            tx.instant();
                        }),
                ),
        );
    }
    if s.detached || s.has_newer {
        let jump = row()
            .key("jump-latest")
            .size(40.0, 40.0)
            .center()
            .radius(20.0)
            .fill(PANEL)
            .border(1.0, MINT.alpha(0.28))
            .shadow(5.0, 18.0, Color::BLACK.alpha(0.42))
            .hover(MINT.alpha(0.16))
            .press(MINT.alpha(0.25))
            .cursor(rune::Cursor::Pointer)
            .role("button")
            .label(locale::tr("Jump to latest"))
            .help(locale::tr("Return to the newest messages"))
            .help_above()
            .press_on_return()
            .on_press_tx(|s: &mut State, tx| s.jump_latest(tx))
            .transition(rune::Transition::opacity())
            .transition_motion(motion::SNAP, rune::Anim::INSTANT)
            .child(icon(&glyphs::CHEVRON_DOWN, 21.0).color(MINT));
        viewport = viewport.child(
            row()
                .pin(Some(0.0), None, Some(0.0), Some(12.0))
                .center()
                .child(jump),
        );
    }
    let conversation = col()
        .key("chat-pane")
        .grow(1.0)
        .min_w(0.0)
        .w_full()
        .h_full()
        .on_layout(|s: &mut State, bounds| s.chat_bounds = bounds)
        .child(header)
        .child(viewport)
        .child(composer(s, layer, width));
    let mut layout = row().w_full().h_full().child(conversation);
    if show_search {
        layout = layout.child(super::search::panel(s));
    }
    super::attachments::drop_zone(s, layout)
}

fn current_activity(s: &State) -> &str {
    let Some(chat) = s.snapshot.current_chat.as_ref() else {
        return "";
    };
    if s.offline
        || s.history_focus
        || s.has_newer
        || s.snapshot.connection.phase != Phase::Connected
        || sidebar::ChatKind::of_jid(&chat.jid) != sidebar::ChatKind::Chats
    {
        return "";
    }
    if s.config.demo {
        static DEMO: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return DEMO
            .get_or_init(|| std::env::var("BRAZAP_DEMO_ACTIVITY").unwrap_or_default())
            .as_str();
    }
    s.snapshot
        .presence
        .as_ref()
        .filter(|p| p.chat == chat.jid)
        .map_or("", |p| p.activity.as_str())
}

fn timeline_row(s: &State, index: usize) -> El {
    let dense = compact(s);
    if index == 0 {
        let mut row = col()
            .w_full()
            .gap(if dense { 5.0 } else { 12.0 })
            .pb(if dense { 5.0 } else { 14.0 })
            .child(
                label(
                    super::locale::tr("MESSAGES ARE END-TO-END ENCRYPTED"),
                    9.0,
                    MUTED.alpha(0.65),
                )
                .center(),
            );
        if !s.timeline.is_empty() {
            row = row.child(
                label(
                    super::locale::tr(
                        &(if s.loading_older {
                            "Loading older messages…"
                        } else if s.has_older {
                            "Load older messages"
                        } else {
                            "Load more history from phone"
                        }),
                    ),
                    11.0,
                    MINT,
                )
                .center()
                .role("button")
                .on_press(|s: &mut State| s.load_older()),
            );
        }
        if let Some(notice) = &s.history_notice {
            row = row.child(
                label(super::locale::tr(notice), 11.0, MUTED)
                    .wrap()
                    .center(),
            );
        }
        if s.timeline.is_empty() {
            row = row.child(
                label(
                    super::locale::tr(
                        &(if s.loading_chat || s.loading_older {
                            "Loading conversation…"
                        } else if s.snapshot.connection.syncing
                            || s.snapshot.connection.initial_sync
                        {
                            "Syncing messages…"
                        } else {
                            "No messages yet. Say hello."
                        }),
                    ),
                    13.0,
                    MUTED,
                )
                .center()
                .py(60.0),
            );
        }
        return row;
    }
    // A non-anchoring footer participates in the same virtual layout as the
    // messages, without contributing to their count or pagination cursors.
    if index > s.timeline.len() && !s.has_newer {
        let mut tail = row().w_full().pb(if dense { 8.0 } else { 12.0 });
        if let Some(chat) = s.snapshot.current_chat.as_ref()
            && let Some(bubble) =
                peer_activity(&chat.jid, &sidebar::chat_title(chat), current_activity(s))
        {
            tail = tail.pt(4.0).child(bubble);
        }
        return tail;
    }
    if index > s.timeline.len() {
        let mut row = col().w_full().py(12.0).gap(8.0).child(
            label(
                super::locale::tr(
                    &(if s.loading_newer {
                        "Loading newer messages…"
                    } else {
                        "Load newer messages"
                    }),
                ),
                11.0,
                MINT,
            )
            .center()
            .role("button")
            .on_press(|s: &mut State| {
                s.load_newer();
            }),
        );
        if let Some(notice) = &s.history_notice {
            row = row.child(
                label(super::locale::tr(notice), 11.0, MUTED)
                    .wrap()
                    .center(),
            );
        }
        return row;
    }
    let message = &s.timeline[index - 1];
    // An album shows in its first item's bubble; its other items have no row,
    // nor does the album message itself.
    if message.kind == "album" {
        return el().w_full();
    }
    // Stickers sent in a row show together in the first one's bubble.
    if message.kind == "sticker"
        && media::sticker_row_range(s, index - 1).is_some_and(|range| range.start != index - 1)
    {
        return el().w_full();
    }
    if message.album.is_some()
        && s.timeline[..index - 1]
            .iter()
            .any(|earlier| media::same_album(earlier, message))
    {
        return el().w_full();
    }
    let mut row = col()
        .w_full()
        .pb(if dense { 5.0 } else { 14.0 })
        .gap(if dense { 5.0 } else { 12.0 });
    if index == 1
        || super::times::day(message.timestamp)
            != super::times::day(s.timeline[index - 2].timestamp)
    {
        row = row.child(row_day(s, message.timestamp).key("day-divider"));
    }
    if message.kind == "pin" {
        return row.child(pin_note(s, message));
    }
    row.child(message_bubble(s, message))
}

/// "Ana pinned a message", centred in the conversation like a day; it leads to the
/// pinned message and shows its start when it is loaded.
fn pin_note(s: &State, message: &Message) -> El {
    let unpin = message.text == "Unpinned a message";
    let wording = if message.from_me {
        super::locale::tr(if unpin {
            "You unpinned a message"
        } else {
            "You pinned a message"
        })
    } else {
        let name = crate::storage::display_identity(
            &message.sender,
            &message.sender_name,
            &message.sender_phone,
        )
        .0;
        super::locale::format(
            if unpin {
                "{name} unpinned a message"
            } else {
                "{name} pinned a message"
            },
            &[("name", super::locale::tr(&name))],
        )
    };
    let pinned = message.quote.as_ref().and_then(|quote| {
        s.timeline
            .iter()
            .find(|m| m.chat == message.chat && m.id == quote.id)
    });
    let mut note = row()
        .key(format!("message-{}-{}", message.sender, message.id))
        .max_w((s.chat_bounds[2] - 80.0).max(160.0))
        .min_w(0.0)
        .gap(7.0)
        .center_y()
        .px(12.0)
        .py(6.0)
        .radius(13.0)
        .fill(Color::WHITE.alpha(0.055))
        .border(1.0, BORDER)
        .child(icon(&super::context_menu::PIN, 13.0).color(MUTED))
        .child(label(wording, 10.0, MUTED));
    if let Some(pinned) = pinned {
        let preview = pinned.preview_with(&super::locale::tr);
        let line = preview.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        note = note.child(
            label(format!("“{}”", line.trim()), 10.0, INK.alpha(0.82))
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    }
    if let Some(quote) = message.quote.clone() {
        let chat = message.chat.clone();
        note = note
            .role("button")
            .label(wording_label(message))
            .cursor(rune::Cursor::Pointer)
            .hover(Color::WHITE.alpha(0.09))
            .on_press_tx(move |s: &mut State, tx| s.jump_to_quote(&quote, &chat, tx));
    }
    row().w_full().center().child(note)
}

fn wording_label(message: &Message) -> String {
    super::locale::tr(if message.text == "Unpinned a message" {
        "Show the unpinned message"
    } else {
        "Show the pinned message"
    })
}

/// The contact cards shared in a message: who, their number, and a way to write to them.
fn contact_cards(message: &Message) -> El {
    let mut cards = col().gap(10.0).min_w(230.0);
    let single = message.contacts.len() == 1;
    for (index, card) in message.contacts.iter().enumerate() {
        let phone = card.phones.first();
        let mut about = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(3.0)
            .child(title(&card.name, 14.0).truncate());
        if !card.business.is_empty() {
            about = about.child(
                row()
                    .gap(5.0)
                    .center_y()
                    .child(icon(&BUSINESS, 12.0).color(MINT))
                    .child(label(super::locale::tr("Business account"), 10.0, MINT)),
            );
        }
        for phone in &card.phones {
            about = about.child(label(&phone.number, 11.0, MUTED).truncate());
        }
        let mut line = row()
            .key(format!("contact-{}-{}-{index}", message.sender, message.id))
            .gap(11.0)
            .center_y()
            .child(
                el().size(40.0, 40.0)
                    .radius(20.0)
                    .fill(MINT.alpha(0.12))
                    .center()
                    .child(icon(&PERSON, 20.0).color(MINT)),
            )
            .child(about);
        let open = phone.map(|phone| {
            if phone.waid.is_empty() {
                phone.number.clone()
            } else {
                format!("+{}", phone.waid)
            }
        });
        let Some(open) = open else {
            cards = cards.child(line);
            continue;
        };
        if single {
            cards = cards.child(line).child(
                row()
                    .key(format!("contact-open-{}-{}", message.sender, message.id))
                    .w_full()
                    .h(34.0)
                    .center()
                    .gap(7.0)
                    .radius(10.0)
                    .fill(Color::WHITE.alpha(0.035))
                    .border(1.0, BORDER)
                    .hover(Color::WHITE.alpha(0.07))
                    .cursor(rune::Cursor::Pointer)
                    .role("button")
                    .label(super::locale::tr("Open chat"))
                    .on_press(move |s: &mut State| s.open_shared_contact(open.clone()))
                    .child(icon(&CHAT, 15.0).color(MINT))
                    .child(label(super::locale::tr("Open chat"), 12.0, MINT)),
            );
        } else {
            line = line.child(icon_button(&CHAT, "Open chat", move |s, _| {
                s.open_shared_contact(open.clone())
            }));
            cards = cards.child(line);
        }
    }
    cards
}

pub(super) fn row_day(s: &State, timestamp: i64) -> El {
    if compact(s) {
        // Compact days are plain centered labels, as in WhatsApp's dense list.
        return row()
            .w_full()
            .center()
            .py(2.0)
            .child(label(super::times::day_label(timestamp), 10.0, MUTED).px(10.0));
    }
    row().w_full().center().py(8.0).child(
        label(super::times::day_label(timestamp), 10.0, MUTED)
            .px(12.0)
            .py(6.0)
            .radius(13.0)
            .fill(Color::WHITE.alpha(0.055))
            .border(1.0, BORDER),
    )
}

/// A message's time and delivery mark. Compact short text places this beside
/// the last line; every other message keeps it in its own trailing row.
fn message_meta(s: &State, message: &Message) -> El {
    let mine = message.from_me;
    let mut metadata = row()
        .key("message-metadata")
        .gap(if compact(s) { 4.0 } else { 6.0 })
        .center_y();
    if message.edited {
        let edited = label(super::locale::tr("Edited"), 9.0, MUTED);
        metadata = metadata.child(match message.edited_at {
            Some(at) => edited.help(super::locale::format(
                "Edited at {time}",
                &[("time", clock(at))],
            )),
            None => edited,
        });
    }
    metadata = metadata.child(
        label(clock(message.timestamp), 9.0, MUTED)
            .help(super::times::day_label(message.timestamp)),
    );
    if mine && !message.is_call() {
        let status = media::grouped_status(s, message);
        let waiting = s.offline
            || s.snapshot.connection.phase != Phase::Connected
            || s.queued.get(&message.id) == Some(&true);
        metadata = metadata.child(status_icon(
            if waiting && status == "sending" {
                "queued"
            } else {
                status
            },
            14.0,
        ));
    }
    metadata
}

/// A single short text line that can keep its time inline without squeezing the
/// action gutter. Richer messages keep the standard metadata row.
fn compact_short_text(s: &State, message: &Message) -> bool {
    compact(s)
        && message.kind == "text"
        && !message.text.is_empty()
        && message.text.lines().count() == 1
        && message.text.chars().count() <= 42
        && message.contacts.is_empty()
        && message.quote.is_none()
        && message.actions.is_empty()
        && message.footer.is_empty()
        && message.link_preview.is_none()
        && !(message.from_me && matches!(message.status.as_str(), "failed" | "sending"))
}

fn message_bubble(s: &State, message: &Message) -> El {
    let dense = compact(s);
    let inline_meta = compact_short_text(s, message);
    let context = message.clone();
    let mine = message.from_me;
    let selecting = s.forwarding.is_some();
    let chrome = actions::selection_chrome(s);
    let selected = selecting && actions::is_selected(s, message);
    let actions = if selecting { 37.0 } else { 113.0 };
    let avatar = if !mine && message.chat.ends_with("@g.us") {
        39.0
    } else {
        0.0
    };
    // Let long bubbles reach toward the center on wide windows, while
    // reserving room for the avatar and hover actions on narrower ones.
    let gutter = if dense { 30.0 } else { 48.0 };
    let pane_width = s.chat_bounds[2];
    let (base_width, reading_limit) = if dense {
        (430.0, 760.0)
    } else {
        (480.0, 840.0)
    };
    let max_width = (pane_width * 0.58).clamp(base_width, super::locale::scale(reading_limit));
    let width = (pane_width - gutter - actions - avatar).clamp(120.0, max_width);
    let mut bubble = col()
        .key(format!("message-{}-{}", message.sender, message.id))
        .max_w(width)
        .padding(if dense { 7.0 } else { 13.0 })
        .gap(if dense { 4.0 } else { 8.0 })
        .radius(if dense { 11.0 } else { 15.0 })
        .fill(if selected {
            if mine {
                MINT.alpha(0.2)
            } else {
                Color::WHITE.alpha(0.08)
            }
        } else if mine {
            MINT.alpha(0.135)
        } else {
            Color::WHITE.alpha(0.045)
        })
        .border(
            1.0,
            if selected {
                MINT.alpha(0.55)
            } else if s.highlighted.as_deref() == Some(&message.id) {
                MINT.alpha(0.6)
            } else if mine {
                MINT.alpha(0.14)
            } else {
                BORDER
            },
        )
        .instant_changes();
    // `instant_changes` lands layout at once but leaves colours on their spring, so this
    // animates the selection tint and border without moving the row.
    if chrome {
        bubble = bubble.motion(motion::SNAP);
    }
    if selected {
        bubble = bubble.shadow(1.0, 12.0, MINT.alpha(0.1));
    }
    if !message.id.starts_with(crate::calls::CALL_LOG_PREFIX) {
        bubble = bubble
            .on_secondary_press(move |s: &mut State, p, _| s.message_menu(context.clone(), p));
    }
    if message.kind == "sticker" && message.text.is_empty() && message.title.is_empty() {
        bubble = bubble
            .fill(Color::TRANSPARENT)
            .border(0.0, Color::TRANSPARENT)
            .padding(4.0);
        if selected {
            // A sticker has no bubble of its own; outline the mark instead.
            bubble = bubble.fill(MINT.alpha(0.06)).border(1.0, MINT.alpha(0.45));
        }
    }
    if !mine && message.chat.ends_with("@g.us") {
        let sender = crate::storage::display_identity(
            &message.sender,
            &message.sender_name,
            &message.sender_phone,
        )
        .0;
        bubble = bubble.child(label(sender, 10.0, MINT));
    }
    if let Some(at) = message.deleted_at {
        bubble = bubble.child(
            label(
                super::times::deleted_label(message.timestamp, at),
                10.0,
                MUTED,
            )
            .help(super::times::day_label(at)),
        );
    }
    if message.forwarded {
        bubble = bubble.child(label(super::locale::tr("↪ Forwarded"), 10.0, MUTED));
    }
    if let Some(quote) = &message.quote {
        let quoted = quote.clone();
        let chat = message.chat.clone();
        let name = if quote.sender == "self" {
            "You".to_owned()
        } else if let Some(original) = s.timeline.iter().find(|m| m.id == quote.id) {
            if original.from_me {
                super::locale::tr("You")
            } else {
                original.sender_name.clone()
            }
        } else {
            crate::storage::display_identity(&quote.sender, "", "").0
        };
        let original = s.timeline.iter().find(|m| m.id == quote.id);
        // Quotes stored before they kept a kind learn it from the original.
        let mut kind = quote.clone();
        if kind.kind.is_empty()
            && let Some(original) = original
            && matches!(
                original.kind.as_str(),
                "image" | "video" | "sticker" | "audio" | "file"
            )
        {
            kind.kind = original.kind.clone();
        }
        let fallback = kind.fallback();
        let wording =
            !kind.kind.is_empty() && (quote.text.trim().is_empty() || quote.text == fallback);
        let body = if wording {
            let glyph = match kind.kind.as_str() {
                "image" => &MEDIA,
                "video" => &VIDEO,
                "sticker" => &STICKER,
                "audio" => &AUDIO,
                _ => &FILE,
            };
            row()
                .gap(5.0)
                .center_y()
                .child(icon(glyph, 13.0).color(MUTED))
                .child(label(super::locale::tr(fallback), 12.0, MUTED).truncate())
        } else {
            row().child(
                label(
                    super::links::expand_mentions(&quote.text, &quote.mentions).0,
                    12.0,
                    MUTED,
                )
                .truncate(),
            )
        };
        let text = col()
            .gap(if dense { 3.0 } else { 5.0 })
            .grow(1.0)
            .min_w(0.0)
            .child(label(name, 11.0, MINT))
            .child(body);
        let mut card = row()
            .gap(if dense { 7.0 } else { 10.0 })
            .padding(if dense { 7.0 } else { 10.0 })
            .radius(if dense { 7.0 } else { 9.0 })
            .fill(MINT.alpha(0.07))
            .border(1.0, MINT.alpha(0.18))
            .role("button")
            .label(super::locale::tr("Go to replied message"))
            .help(super::locale::tr("Go to replied message"))
            .hover(MINT.alpha(0.14))
            .on_press_tx(move |s: &mut State, tx| s.jump_to_quote(&quoted, &chat, tx))
            .child(text);
        // The photo, video or sticker it answers, as the phone shows it.
        if let Some(original) =
            original.filter(|m| matches!(m.kind.as_str(), "image" | "video" | "sticker"))
            && let Some(image) = s
                .images
                .get(&media::display_thumbnail_key(s, original))
                .filter(|image| image.error().is_none())
        {
            card = card.child(
                el().size(40.0, 40.0)
                    .radius(6.0)
                    .clip_rounded(6.0)
                    .pixels_fit(image.pixels(), rune::SurfaceFit::Fill),
            );
        }
        bubble = bubble.child(card);
    }
    if !message.title.is_empty() {
        bubble = bubble.child(title(&message.title, 14.0).wrap_anywhere());
    }
    if message.is_call() {
        // The bubble's side already says who called. A completed call shows
        // only its length, in words, so it cannot be read as a clock time.
        let duration = message
            .duration_seconds
            .filter(|s| *s > 0)
            .map(call_duration);
        let summary = match (message.footer.as_str(), duration) {
            ("completed", Some(duration)) => duration,
            ("", Some(duration)) => duration,
            ("", None) => super::locale::tr(if mine {
                "Outgoing"
            } else if message.sender.is_empty() {
                "Call"
            } else {
                "Incoming"
            }),
            (footer, Some(duration)) => format!("{} · {duration}", super::locale::tr(footer)),
            (footer, None) => super::locale::tr(footer),
        };
        let detail = row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(label(summary, 11.0, MUTED).grow(1.0).truncate())
            .child(
                label(clock(message.timestamp), 9.0, MUTED)
                    .help(super::times::day_label(message.timestamp)),
            );
        bubble = bubble.child(
            row()
                .gap(12.0)
                .center_y()
                .min_w(210.0)
                .child(
                    el().size(42.0, 42.0)
                        .radius(21.0)
                        .fill(MINT.alpha(0.12))
                        .center()
                        .child(
                            icon(
                                if message.kind == "video_call" {
                                    &VIDEO
                                } else {
                                    &PHONE
                                },
                                22.0,
                            )
                            .color(MINT),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(7.0)
                        .child(title(super::locale::tr(&message.text), 14.0))
                        .child(detail),
                ),
        );
    }
    if !message.contacts.is_empty() {
        bubble = bubble.child(contact_cards(message));
    } else if message.kind == "view_once" {
        bubble = bubble.child(view_once_content(message, mine));
    } else if message.album.is_some() && matches!(message.kind.as_str(), "image" | "video") {
        bubble = bubble.child(media::album(s, message));
    } else if message.kind == "sticker" {
        bubble = bubble.child(media::sticker_row(s, message));
    } else if matches!(message.kind.as_str(), "image" | "video") {
        bubble = bubble.child(media::thumbnail(s, message));
    } else if message.kind == "audio" {
        bubble = bubble.child(super::audio::view(s, message, width - 26.0));
    } else if message.attachment() {
        let m = message.clone();
        bubble = bubble.child(
            row()
                .gap(9.0)
                .center_y()
                .role("button")
                .label(super::locale::tr("Save attachment"))
                .on_press_tx(move |s: &mut State, tx| {
                    if !actions::selects_on_press(s, tx, &m) {
                        save_file(s, tx, m.clone());
                    }
                })
                .child(
                    icon(
                        if message.kind == "sticker" {
                            &STICKER
                        } else if message.kind == "image" || message.kind == "video" {
                            &MEDIA
                        } else {
                            &FILE
                        },
                        22.0,
                    )
                    .color(MINT),
                )
                .child(
                    col()
                        .gap(4.0)
                        .child(label(
                            message
                                .file_name
                                .as_deref()
                                .unwrap_or(match message.kind.as_str() {
                                    "audio" => "Voice message",
                                    "file" => "Document",
                                    _ => "Attachment",
                                }),
                            12.0,
                            INK,
                        ))
                        .child(label(
                            super::locale::tr(if s.media_send_pending(message) {
                                if message.status == "failed" {
                                    "Not sent"
                                } else {
                                    "Sending"
                                }
                            } else {
                                "Click to save"
                            }),
                            10.0,
                            MUTED,
                        )),
                ),
        );
    }
    // WhatsApp did not send this message to linked devices; say where to read it.
    if message.kind == "placeholder" {
        bubble = bubble.child(
            row()
                .gap(8.0)
                .center_y()
                .child(icon(&MOBILE, 16.0).color(MUTED))
                .child(
                    label(super::locale::tr(&message.text), 13.0, MUTED)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    } else if message.album.is_some()
        && matches!(message.kind.as_str(), "image" | "video")
        && media::album_items(s, message).len() > 1
    {
        // WhatsApp has no caption for an album itself: each photo or video may carry
        // one, often only the first or the last. Show them all under the album.
        for item in media::album_items(s, message) {
            if !item.text.is_empty() {
                let context = item.clone();
                bubble = bubble.child(super::links::message_text(item, 14.0).on_secondary_press(
                    move |s: &mut State, p, _| s.message_menu(context.clone(), p),
                ));
            }
        }
    } else if !message.is_call() && !message.text.is_empty() && message.contacts.is_empty() {
        // Text follows the attachment, so captions sit under their media.
        let context = message.clone();
        let content = super::links::message_text(message, 14.0)
            .on_secondary_press(move |s: &mut State, p, _| s.message_menu(context.clone(), p));
        if inline_meta {
            // One short line: the time and receipt sit on the text's last line
            // instead of taking a separate metadata row.
            bubble = bubble.child(
                row()
                    .gap(7.0)
                    .items_end()
                    .child(content)
                    .child(message_meta(s, message)),
            );
        } else {
            bubble = bubble.child(content);
        }
    }
    if !message.footer.is_empty() && !message.is_call() {
        bubble = bubble.child(label(&message.footer, 11.0, MUTED).wrap_anywhere());
    }
    if let Some(preview) = super::links::preview(s, message) {
        bubble = bubble.child(preview);
    }
    for (index, action) in message.actions.iter().enumerate() {
        bubble = bubble.child(action_button(s, message, index, action));
    }
    let mut metadata = row()
        .gap(6.0)
        .center_y()
        .child(el().grow(1.0))
        .child(message_meta(s, message));
    if mine && message.status == "sending" && s.queued.get(&message.id) == Some(&true) {
        let id = message.id.clone();
        if message.kind == "text" {
            let pending = message.clone();
            metadata = metadata.child(icon_button(
                &actions::EDIT,
                "Edit queued message",
                move |s, tx| s.begin_edit(pending.clone(), tx),
            ));
        }
        metadata = metadata.child(icon_button(&glyphs::CLOSE, "Cancel send", move |s, _| {
            let _ = s.tx.send(super::Command::Revise(id.clone(), None));
        }));
    }
    if mine && message.status == "failed" && message.kind == "text" {
        let retry = message.clone();
        metadata = metadata.child(icon_button(&SEND, "Retry send", move |s, _| {
            s.retry_text(retry.clone())
        }));
    }
    // A call shows its time beside the summary instead; compact short text
    // carries it inline with the last line.
    if !message.is_call() && !inline_meta {
        bubble = bubble.child(metadata);
    }
    if let Some(reactions) = actions::reactions(message) {
        bubble = bubble.child(reactions);
    }
    let mut line = row().w_full().gap(9.0).center_y().hover_group();
    if mine {
        line = line.child(el().grow(1.0));
    }
    if mine {
        if chrome && message.forwardable() {
            line = line.child(actions::selection_check(s, message));
        } else if !chrome && message.actionable() {
            line = line.child(actions::toolbar(s, message));
        }
    }
    if !mine && message.chat.ends_with("@g.us") {
        line = line.child(media::sender_avatar(s, message));
    }
    line = line.child(bubble);
    if !mine {
        if chrome && message.forwardable() {
            line = line.child(actions::selection_check(s, message));
        } else if !chrome && message.actionable() {
            line = line.child(actions::toolbar(s, message));
        }
        line = line.child(el().grow(1.0));
    }
    actions::selection_row(s, message, line)
}

fn peer_activity(jid: &str, name: &str, activity: &str) -> Option<El> {
    let (message, heights): (_, &[f32]) = match activity {
        "typing" => ("{name} is typing…", &[4.0, 4.0, 4.0]),
        "recording" => ("{name} is recording audio…", &[5.0, 10.0, 15.0, 9.0, 5.0]),
        _ => return None,
    };
    let caption = locale::format(message, &[("name", name.to_owned())]);
    let mut glyph = row().h(20.0).center_y().gap(3.0).a11y_hidden();
    for (i, &height) in heights.iter().enumerate() {
        let typing = activity == "typing";
        let delay = i as f64 * if typing { 0.13 } else { 0.085 };
        let pulse = if typing {
            rune::LoopSpec {
                delay,
                ..rune::LoopSpec::slide(1.05, [0.0, 0.28], [0.0, -0.55])
            }
        } else {
            rune::LoopSpec::scale(0.74, delay, 0.46, 1.15)
        };
        glyph = glyph.child(
            el().size(
                if typing { 5.5 } else { 3.0 },
                if typing { 5.5 } else { height },
            )
            .radius(3.0)
            .fill(MINT)
            .looping(pulse.fps(30.0)),
        );
    }
    Some(
        row()
            .key(format!("activity-{jid}-{activity}"))
            .role("status")
            .live_region(rune::LiveRegion::Polite)
            .label(&caption)
            .center_y()
            .px(14.0)
            .py(9.0)
            .radius(17.0)
            .fill(PANEL)
            .border(1.0, BORDER)
            .transition(rune::Transition::opacity())
            .transition_motion(motion::SNAP, rune::Anim::INSTANT)
            .gap(10.0)
            .min_w(0.0)
            .child(glyph)
            .child(
                label(&caption, 12.0, INK)
                    .min_w(0.0)
                    .shrink()
                    .truncate_head()
                    .help_when_truncated(caption),
            ),
    )
}

pub(super) fn send_button(
    send_label: &str,
    glyph: &'static Icon,
    can_send: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    el().size(42.0, 42.0)
        .radius(13.0)
        .center()
        .fill(if can_send {
            MINT
        } else {
            Color::WHITE.alpha(0.035)
        })
        .border(1.0, if can_send { MINT } else { BORDER })
        .disabled(!can_send)
        .focusable(can_send)
        .press_on_return()
        .hover(Color::WHITE.alpha(0.08))
        .press(Color::BLACK.alpha(0.12))
        .role("button")
        .label(super::locale::tr(send_label))
        .help(super::locale::tr(send_label))
        .help_keys(["Enter"])
        .help_above()
        .on_press_tx(move |s: &mut State, tx| {
            if can_send {
                action(s, tx)
            }
        })
        .child(icon(glyph, 21.0).color(if can_send { Color::BLACK } else { MUTED }))
}

/// Keep anchored menus above the activity and jump controls.
pub(super) fn composer_menu_gap(s: &State) -> f32 {
    if compact(s) { 8.0 } else { 12.0 }
}

fn composer(s: &State, layer: &mut Vec<El>, width: f32) -> El {
    let dense = compact(s);
    let dock = col()
        .key("composer-dock")
        .w_full()
        .px(if dense { 0.0 } else { 14.0 })
        .pb(if dense { 0.0 } else { 14.0 });
    if let Some(selection) = actions::selection_bar(s) {
        return dock.child(selection);
    }
    let recording = s.recording.is_some();
    let enabled = s.can_compose() && !s.busy && !recording;
    let (spans, strikes) =
        super::mentions::field_spans(s, s.selected.as_deref().unwrap_or_default(), &s.draft.text);
    let narrow = width < 280.0 + locale::scale(190.0);
    let edit = rune::text_input(&s.draft, super::locale::style(13.0, 450.0))
        .key("composer-edit")
        .disabled(!enabled)
        .label(locale::tr("Write a message…"))
        .w_full()
        .wrap_anywhere()
        .color(INK)
        .placeholder(
            locale::tr(if recording {
                "Recording…"
            } else if !s.can_compose() {
                "Waiting for connection…"
            } else if narrow {
                "Message"
            } else {
                "Write a message…"
            }),
            MUTED,
        )
        .caret(INK, kit().selection())
        .spans(spans)
        .strikes(strikes);
    let edit = if enabled {
        edit.on_edit(|s: &mut State| &mut s.draft)
            .on_input_key(super::mentions::composer_key)
            .on_input_paste(|s: &mut State, content, _| s.paste_attachments(content))
            .on_submit(State::send)
    } else {
        edit
    };
    let field = rune::auto_grow(edit, 1, 5)
        .key("composer-input")
        .px(if dense { 9.0 } else { 13.0 })
        .py(if dense { 7.0 } else { 11.0 })
        .radius(if dense { 8.0 } else { 13.0 })
        .fill(Color::WHITE.alpha(0.035))
        .border(
            1.0,
            if s.draft.focused && enabled {
                MINT.alpha(0.55)
            } else {
                CONTROL_BORDER
            },
        )
        .grow(1.0)
        .min_w(0.0);
    let editing = s.editing.is_some();
    let send_label = if editing { "Save edit" } else { "Send message" };
    let can_send = enabled && s.attachments.is_none() && !s.draft.text.trim().is_empty();
    let send = send_button(
        send_label,
        if editing { &glyphs::CHECK } else { &SEND },
        can_send,
        State::send,
    )
    .key("composer-send")
    .help_row(locale::tr("New line"))
    .help_keys(["Shift", "Enter"]);
    let trigger = icon_button(&PLUS, "Add an attachment", |s, _| {
        if s.recording.is_none() {
            s.attachments_open = !s.attachments_open;
        }
    })
    .help_above()
    .expanded(s.attachments_open)
    .disabled(recording);
    // At least this wide, and wider when a language needs it: the text never overflows.
    let mut menu = col().min_w(super::locale::scale(250.0)).gap(4.0);
    for (glyph, name, description, kind) in [
        (
            &STICKER,
            "Stickers",
            "Choose from your WhatsApp stickers",
            "sticker",
        ),
        (&MEDIA, "Photos & videos", "Share images or videos", "media"),
        (&AUDIO, "Audio", "Share an audio file", "audio"),
        (&FILE, "File", "Send a document or any file", "file"),
    ] {
        menu = menu.child(
            row()
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .center_y()
                .radius(10.0)
                .hover(Color::WHITE.alpha(0.06))
                .role("button")
                .label(super::locale::tr(name))
                .description(locale::tr(description))
                .press_on_return()
                .press(Color::WHITE.alpha(0.09))
                .on_press_tx(move |s: &mut State, tx| {
                    s.attachments_open = false;
                    if kind == "sticker" {
                        s.open_picker(super::picker::Tab::Stickers, None);
                    } else {
                        pick_file(s, tx, kind);
                    }
                })
                .child(icon(glyph, 22.0).color(MINT))
                .child(
                    col()
                        .gap(4.0)
                        .child(title(super::locale::tr(name), 13.0))
                        .child(label(super::locale::tr(description), 11.0, MUTED)),
                ),
        );
    }
    let attach = rune_kit::Popover::new("attachments")
        .label(locale::tr("Add an attachment"))
        .surface_fill(PANEL.alpha(0.99))
        .gutter(composer_menu_gap(s))
        .max_width(locale::scale(360.0))
        .trigger(trigger)
        .open(s.attachments_open)
        .placement(rune_kit::Placement::TopStart)
        .on_close(|s: &mut State| s.attachments_open = false)
        .child(menu)
        .build(kit(), layer);
    let mut content = col()
        .key("composer")
        .w_full()
        .px(if dense { 8.0 } else { 12.0 })
        .py(if dense { 2.0 } else { 12.0 })
        .gap(if dense { 5.0 } else { 9.0 })
        .radius(if dense { 0.0 } else { 18.0 })
        .fill(Color::WHITE.alpha(0.018));
    if !dense {
        content = content.border(1.0, CONTROL_BORDER);
    }
    content = content.instant_changes();
    if let Some(list) = s
        .selected
        .as_deref()
        .and_then(|chat| super::mentions::popup_for(s, chat))
    {
        content = content.child(list);
    }
    if let Some(edit) = actions::edit_banner(s) {
        content = content.child(edit);
    } else if let Some(reply) = actions::reply_banner(s) {
        content = content.child(reply);
    }
    let mut controls = row()
        .key("composer-controls")
        .gap(if dense || narrow { 6.0 } else { 10.0 })
        .center_y();
    // An edit changes only the text, so attachments, stickers and voice wait.
    if !editing {
        controls = controls
            .child(super::picker::trigger(s, layer))
            .child(attach);
    }
    controls = controls.child(field).child(send);
    if !editing {
        controls = controls.child(super::recording::button(s, layer));
    }
    dock.child(content.child(controls))
}

pub(super) fn pick_file(s: &mut State, tx: &mut Tx, kind: &'static str) {
    if s.busy || !s.can_compose() {
        return;
    }
    if s.recording.is_some() {
        return;
    }
    let Some(chat) = s.selected.clone() else {
        return;
    };
    let mut options = FileDialogOptions {
        title: super::locale::tr("Choose an attachment").into(),
        ..Default::default()
    };
    if kind == "sticker" {
        options = options.filter("WebP stickers", &["webp"]);
    }
    if kind == "media" {
        options = options.filter(
            "Images and videos",
            &["png", "jpg", "jpeg", "webp", "mp4", "mov"],
        );
    }
    if kind == "audio" {
        options = options.filter(
            super::locale::tr("Audio"),
            &["mp3", "m4a", "ogg", "wav", "aac", "flac", "opus"],
        );
    }
    tx.open_file(options, move |s: &mut State, result, _| match result {
        Ok(Some(path)) if s.selected.as_ref() == Some(&chat) => {
            s.queue_attachments(vec![super::attachments::Source::File(path, kind == "file")]);
        }
        Ok(_) => {}
        Err(error) => s.error = Some(error.to_string()),
    });
}

/// One button of a business message. Each kind does what WhatsApp's own apps do with it.
fn action_button(s: &State, message: &Message, index: usize, action: &MessageAction) -> El {
    let kind = if action.kind.is_empty() {
        // Saved before buttons were interactive: only web addresses were clickable.
        match action.target.as_deref() {
            Some(t) if t.starts_with("https://") || t.starts_with("http://") => "url",
            _ => "unsupported",
        }
    } else {
        action.kind.as_str()
    };
    let target = action.target.clone();
    let select = message.clone();
    let mut item = col()
        .key(format!(
            "message-button-{}-{}-{index}",
            message.sender, message.id
        ))
        .gap(4.0)
        .padding(10.0)
        .radius(9.0)
        .fill(Color::WHITE.alpha(0.025))
        .border(1.0, BORDER)
        .hover(Color::WHITE.alpha(0.05))
        .role("button")
        .child(label(super::locale::tr(&action.label), 12.0, MINT).wrap());
    match (kind, target) {
        ("url", Some(url)) if url.starts_with("https://") || url.starts_with("http://") => {
            item = item
                .role("link")
                .help(&url)
                .on_press_tx(move |s: &mut State, tx| {
                    if actions::selects_on_press(s, tx, &select) {
                        return;
                    }
                    if let Err(error) = tx.open_url(&url) {
                        s.error = Some(error.to_string());
                    }
                });
        }
        ("copy", Some(code)) => {
            item = item
                .help(super::locale::tr("Copy"))
                .on_press_tx(move |_: &mut State, tx| {
                    tx.copy_rich(rune::ClipboardContent::new(code.clone()))
                });
        }
        ("call", Some(phone)) => {
            item = item
                .help(super::locale::tr("Copy phone number"))
                .child(label(&phone, 11.0, MUTED).wrap())
                .on_press_tx(move |_: &mut State, tx| {
                    tx.copy_rich(rune::ClipboardContent::new(phone.clone()))
                });
        }
        ("voice_call", _) => {
            let enabled = s.snapshot.connection.phase == Phase::Connected;
            item = item.on_press(move |s: &mut State| {
                if enabled {
                    s.start_call(false);
                }
            });
            if !enabled {
                item = item.dim(0.5).inert();
            }
        }
        ("reply", _) if !message.from_me => {
            let enabled = !s.busy && s.snapshot.connection.phase == Phase::Connected;
            let cursor = message.cursor();
            let chat = message.chat.clone();
            if let Some(description) = &action.target {
                item = item.child(label(description, 11.0, MUTED).wrap());
            }
            item = item.on_press(move |s: &mut State| {
                s.tool(
                    "press_message_button",
                    json!({"chat":chat,"target":cursor,"button":index}),
                )
            });
            if !enabled {
                item = item.dim(0.5).inert();
            }
        }
        _ => {
            item = item.on_press(|s: &mut State| {
                s.error = Some(
                    "This button cannot be used in Brazap yet. Open the message on your phone."
                        .into(),
                )
            });
        }
    }
    item
}

pub(super) fn save_file(s: &mut State, tx: &mut Tx, message: Message) {
    if s.media_send_pending(&message) {
        return;
    }
    let options = FileDialogOptions {
        title: "Save attachment".into(),
        file_name: Some(message.file_name.clone().unwrap_or_else(|| {
            let extension = message
                .mime
                .as_deref()
                .and_then(mime_guess::get_mime_extensions_str)
                .and_then(|ext| ext.first())
                .copied()
                .unwrap_or(match message.kind.as_str() {
                    "image" => "jpg",
                    "video" => "mp4",
                    "sticker" => "webp",
                    _ => "bin",
                });
            format!("{}-{}.{}", message.kind, message.id, extension)
        })),
        ..Default::default()
    };
    tx.save_file(options, move |s: &mut State, result, _| match result {
        Ok(Some(path)) => s.tool(
            "save_attachment",
            json!({"chat":message.chat,"sender":message.sender,"id":message.id,"path":path}),
        ),
        Ok(None) => {}
        Err(error) => s.error = Some(error.to_string()),
    });
}

pub(super) fn empty_chat(s: &State) -> El {
    let keys = if cfg!(target_os = "macos") {
        ["⌘", "K"]
    } else {
        ["Ctrl", "K"]
    };
    let search = locale::tr("Search chats and messages");
    col()
        .w_full()
        .h_full()
        .padding(20.0)
        .center()
        .gap(18.0)
        .child(logo(s, 76.0))
        .child(title(locale::tr("Choose a conversation"), 23.0).wrap())
        .child(
            row()
                .max_w(locale::scale(360.0))
                .px(16.0)
                .py(12.0)
                .gap(12.0)
                .center_y()
                .radius(14.0)
                .fill(Color::WHITE.alpha(0.04))
                .border(1.0, CONTROL_BORDER)
                .hover(MINT.alpha(0.06))
                .press(MINT.alpha(0.10))
                .role("button")
                .label(&search)
                .press_on_return()
                .on_press_tx(|s: &mut State, tx| {
                    super::global_search::open(s, tx);
                })
                .child(icon(&glyphs::SEARCH, 18.0).color(MINT))
                .child(label(search, 13.0, INK).min_w(0.0).wrap())
                .child(rune_kit::Keybind::new(&keys).build(kit()).a11y_hidden()),
        )
}

/// "45 s", "31 min", "1 h 5 min": a call's length, unlike a time of day.
fn call_duration(seconds: u32) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ if seconds % 3600 < 60 => format!("{} h", seconds / 3600),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

pub(super) fn clock(timestamp: i64) -> String {
    if timestamp == 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}
