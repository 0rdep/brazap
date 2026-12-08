//! Settings → Shortcuts: the keyboard shortcuts the app really handles.
//!
//! Keys follow the platform: Cmd on macOS, Ctrl on Windows and Linux, matching
//! `rune::KeyEvent::is_command`. Keycaps grow with the selected font size.

use super::super::locale;
use super::super::view::{BORDER, CONTROL_BORDER, INK, MUTED, label, title};
use super::{card, section};
use rune::{Color, El, col, el, row};

/// A keycap: a compact raised cap that grows with the interface font but stops
/// growing before wide text sizes, so the shortcut labels keep their room.
fn keycap(key: &str) -> El {
    let height = locale::scale(22.0).clamp(22.0, 26.0);
    let mut font = locale::style(10.5, 620.0);
    font.size = font.size.min(13.0);
    row()
        .min_w(height)
        .h(height)
        .px(locale::scale(6.0).clamp(6.0, 8.0))
        .center()
        .radius(locale::scale(5.0).clamp(5.0, 6.0))
        .fill(Color::WHITE.alpha(0.06))
        .border(1.0, CONTROL_BORDER)
        .a11y_hidden()
        .child(label(key, 10.5, INK.alpha(0.9)).font(font))
}

/// One chord, such as ⌘ K or Ctrl Shift M.
fn keys(list: &[&str]) -> El {
    let mut caps = row()
        .gap(3.0)
        .center_y()
        .role("group")
        .label(list.join(" "));
    for key in list {
        caps = caps.child(keycap(key));
    }
    caps
}

/// Two alternative chords for the same action, separated by a translated "or".
fn either(first: &[&str], second: &[&str]) -> El {
    row()
        .gap(6.0)
        .center_y()
        .child(keys(first))
        .child(label(locale::tr("or"), 10.0, MUTED))
        .child(keys(second))
}

/// The primary modifier: Cmd on macOS, Ctrl elsewhere.
fn command(key: &'static str) -> Vec<&'static str> {
    if cfg!(target_os = "macos") {
        vec!["⌘", key]
    } else {
        vec!["Ctrl", key]
    }
}

/// Shift plus the primary modifier. Apple prints ⇧⌘, Windows and Linux Ctrl+Shift.
fn shift_command(key: &'static str) -> Vec<&'static str> {
    if cfg!(target_os = "macos") {
        vec!["⇧", "⌘", key]
    } else {
        vec!["Ctrl", "Shift", key]
    }
}

fn shift(key: &str) -> Vec<&str> {
    if cfg!(target_os = "macos") {
        vec!["⇧", key]
    } else {
        vec!["Shift", key]
    }
}

/// One settings row: what it does on the left, how to do it on the right, and
/// an optional description on its own line so narrow windows stay readable.
fn shortcut(name: &str, description: Option<&str>, keys: El) -> El {
    let mut body = col().w_full().gap(3.0).child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                title(locale::tr(name), 13.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .child(row().shrink().center_y().child(keys)),
    );
    if let Some(description) = description {
        body = body.child(label(locale::tr(description), 11.0, MUTED).wrap());
    }
    body.py(9.0)
}

/// A row whose chord is wide enough that it needs its own line at large text
/// sizes; the label and description keep the full width.
fn shortcut_stacked(name: &str, description: &str, keys: El) -> El {
    col()
        .w_full()
        .gap(6.0)
        .py(9.0)
        .child(title(locale::tr(name), 13.0).wrap())
        .child(row().w_full().justify_end().child(keys))
        .child(label(locale::tr(description), 11.0, MUTED).wrap())
}

/// A titled card with hairline-separated shortcut rows.
fn group(name: &str, rows: Vec<El>) -> El {
    let mut list = col().w_full();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            list = list.child(el().w_full().h(1.0).fill(BORDER));
        }
        list = list.child(row);
    }
    card(
        col()
            .w_full()
            .gap(8.0)
            .child(
                label(locale::tr(name), 11.0, MUTED).font(locale::style(11.0, 650.0).tracking(0.3)),
            )
            .child(list),
    )
}

pub(super) fn view(body: El) -> El {
    // Keys people read as words translate; the modifiers and arrows beside them
    // stay as the keyboard prints them.
    let click = locale::tr("Click");
    let space = locale::tr("Space");
    let global_search = super::super::shortcuts::chord_label(super::super::global_search::SHORTCUT);
    body.child(section(
        "Keyboard shortcuts",
        "Shortcuts for this computer. They work while Brazap is the active window.",
    ))
    .child(group(
        "General",
        vec![
            shortcut("Global search", None, keys(&[&global_search])),
            shortcut("Search chats and messages", None, keys(&command("K"))),
            shortcut(
                "Find in this conversation",
                Some("Search the open conversation."),
                keys(&command("F")),
            ),
            shortcut(
                "Open a phone number",
                Some("In search, when no chat matches the number."),
                keys(&["Enter"]),
            ),
            shortcut(
                "Close or go back",
                Some("Close menus, dialogs, and search; cancel a reply, edit, or recording."),
                keys(&["Esc"]),
            ),
        ],
    ))
    .child(group(
        "Messages",
        vec![shortcut(
            "Select message",
            Some(
                "Shift-click a message to start selecting; Shift-click more to add or remove them.",
            ),
            keys(&shift(click.as_str())),
        )],
    ))
    .child(group(
        "Chat search",
        vec![
            shortcut("Older match", None, keys(&["Enter"])),
            shortcut("Newer match", None, keys(&shift("Enter"))),
        ],
    ))
    .child(group(
        "Writing",
        vec![
            shortcut("Send message", None, keys(&["Enter"])),
            shortcut("New line", None, keys(&shift("Enter"))),
            shortcut(
                "Move through mentions",
                Some("When the @ mention list is open."),
                either(&["↑"], &["↓"]),
            ),
            shortcut(
                "Insert a mention",
                Some("Insert the highlighted person."),
                either(&["Enter"], &["Tab"]),
            ),
        ],
    ))
    .child(group(
        "Status",
        vec![
            shortcut("Previous status", None, keys(&["←"])),
            shortcut("Next status", None, keys(&["→"])),
            shortcut("Pause or resume", None, keys(&[space.as_str()])),
        ],
    ))
    .child(group(
        "Photos and videos",
        vec![
            shortcut("Previous or next item", None, either(&["←"], &["→"])),
            shortcut("Play or pause video", None, keys(&[space.as_str()])),
            shortcut("Mute or unmute", None, keys(&["M"])),
            shortcut(
                "Seek back or forward",
                Some("Five seconds at a time, when the video has no previous or next item."),
                either(&["←"], &["→"]),
            ),
        ],
    ))
    .child(group(
        "Calls",
        vec![shortcut(
            "Minimize call",
            Some("Put the call in its own window."),
            keys(&["Esc"]),
        )],
    ))
    .child(group(
        "Diagnostics",
        vec![shortcut_stacked(
            "Memory diagnostics",
            "Show or hide live memory use and performance.",
            keys(&shift_command("M")),
        )],
    ))
}
