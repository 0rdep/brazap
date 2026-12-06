//! Shortcut hints that appear while the platform's primary shortcut modifier is held.
//!
//! Rune reports the held modifiers through `App::on_modifiers`, wherever focus is and
//! whether or not a text field takes the key, and clears them when the window loses focus
//! or a modifier is released. `State::held_mods` is the single copy both the chat and the
//! sidebar read, so features that react to Shift (visual selection) or Alt can use it
//! instead of installing another callback.

use rune::{Color, El, el, text};

use super::State;
use super::view::INK;

/// The chords whose action has a visible button. The keycap and its help text both read
/// these, so a changed shortcut cannot leave a stale letter behind.
pub(super) const CHAT_SEARCH: &str = "mod+f";
pub(super) const SEARCH: &str = "mod+k";

/// Whether the platform's shortcut modifier is held with no Shift or Alt that would turn
/// the shortcut into another chord. The window must still have focus; Rune clears the held
/// modifiers on blur too, but the two signals together keep a hint from sticking.
fn hints_visible(s: &State) -> bool {
    let mods = s.held_mods;
    s.focused && mods.primary() && !mods.shift && !mods.alt
}

/// `Ctrl+F` opens the search for the open chat. Expose it only where that key handler works,
/// so a button never promises a shortcut that a dialog or another mode would consume.
pub(super) fn chat_search_available(s: &State) -> bool {
    s.authenticated
        && s.selected.is_some()
        && s.section == super::Section::Messages
        && !s.preferences.open
        && !s.details
        && s.viewer.is_none()
        && s.attachments.is_none()
        && s.recording.is_none()
        && s.forwarding.is_none()
        && s.reaction_menu.is_none()
        && !super::state_call_open(s)
}

/// `Ctrl+K` opens the sidebar search, which closes Settings and shows Messages itself.
pub(super) fn search_available(s: &State) -> bool {
    s.authenticated && !super::state_call_open(s)
}

/// The chord as this platform writes it: "Ctrl+F", or "⌘F" on macOS.
pub(super) fn chord_label(chord: &str) -> String {
    rune::Chord::parse(chord)
        .map(|chord| chord.label())
        .unwrap_or_default()
}

/// A button's help text with its platform chord, e.g. "Search this chat (⌘F)" on macOS.
pub(super) fn help_with_shortcut(label: String, chord: &str) -> String {
    let keys = chord_label(chord);
    if keys.is_empty() {
        label
    } else {
        format!("{label} ({keys})")
    }
}

/// Adds the shortcut's keycap to `button` while the primary modifier is held, and on hover
/// or keyboard focus so the shortcut is discoverable before the user knows to hold it. The
/// keycap is pinned out of the flow, so appearing, hovering and releasing move nothing.
/// `offered` is the action's own availability; hiding it there keeps hints honest.
pub(super) fn with_hint(button: El, s: &State, chord: &str, offered: bool) -> El {
    if !offered || !s.focused {
        return button;
    }
    let Some(key) = rune::Chord::parse(chord)
        .ok()
        .and_then(|chord| chord.keycaps_on(rune::KeyPlatform::current()).pop())
    else {
        return button;
    };
    // Shift and Alt turn the chord into another one, so neither the held state nor hover
    // may show this keycap then. Otherwise hover/focus reveals it at rest, and holding the
    // primary modifier shows it even while a text field has the keyboard.
    let blocked = s.held_mods.shift || s.held_mods.alt;
    let rest = if hints_visible(s) { 1.0 } else { 0.0 };
    let hovered = if blocked { 0.0 } else { 1.0 };
    button.hover_group().child(
        keycap(&key)
            .group_opacity(rest, hovered)
            .transition(rune::Transition::opacity()),
    )
}

/// A small raised keycap that sits on the button's top edge, clear of its icon. The button's
/// height is 32 or 36 points and its icon starts 8.5 points down, so anchoring the bottom at
/// 8 keeps the keycap above both.
fn keycap(key: &str) -> El {
    let height = super::locale::scale(15.0).clamp(15.0, 20.0);
    el().key(format!("shortcut-key-{}", key.to_ascii_lowercase()))
        .pin(None, Some(8.0 - height), Some(1.0), None)
        .min_w(height)
        .h(height)
        .px(4.0)
        .center()
        .radius(4.0)
        .fill(Color::WHITE.alpha(0.09))
        .border(1.0, Color::WHITE.alpha(0.18))
        .shadow(2.0, 6.0, Color::BLACK.alpha(0.35))
        // Purely visual: let presses and hover reach the button under the badge's overhang.
        .inert()
        .a11y_hidden()
        .child(
            text(key.to_owned())
                .font(super::locale::style(9.0, 650.0))
                .color(INK),
        )
}
