use super::{Command, State, media, view::*};
use crate::{
    message_actions::DeleteScope,
    model::{Chat, Message},
};
use rune::{
    Color, El, Icon, ScrollSpec, TextEdit, Transition, Tx, col, el, icon, row, tok::motion,
};
use rune_kit::{TextInput, glyphs};

const REACT: Icon = Icon {
    name: "react-to-message",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 14c2 3 6 3 8 0M8 9h.1M16 9h.1" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
const REPLY: Icon = Icon {
    name: "reply-to-message",
    view: 24.0,
    body: r#"<path d="m10 5-7 6 7 6v-4c6 0 9 2 11 6-1-9-4-10-11-10Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
const EDIT: Icon = Icon {
    name: "edit-message",
    view: 24.0,
    body: r#"<path d="M4 20h4L19 9l-4-4L4 16v4Zm9-13 4 4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const FORWARD: Icon = Icon {
    name: "forward-message",
    view: 24.0,
    body: r#"<path d="m14 5 7 6-7 6v-4c-6 0-9 2-11 6 1-9 4-10 11-10Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
const TRASH: Icon = Icon {
    name: "delete-message",
    view: 24.0,
    body: r#"<path d="M4 7h16M9 7V4h6v3M7 7l1 13h8l1-13M10 11v6M14 11v6" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const ADD_STICKER: Icon = Icon {
    name: "add-sticker",
    view: 24.0,
    body: r#"<path d="M13 3H8a5 5 0 0 0-5 5v8a5 5 0 0 0 5 5h5l8-8v-2" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/><path d="M13 21v-3a5 5 0 0 1 5-5h3M18 2v6M15 5h6" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const CHECK: Icon = Icon {
    name: "selected-message",
    view: 24.0,
    body: r#"<path d="m6 12 4 4 8-8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

pub(super) struct Forwarding {
    pub source: String,
    pub selected: Vec<Message>,
    pub picker: bool,
    pub search: TextEdit,
    pub destination: Option<String>,
    pub sending: bool,
    /// The destructive menu above the selection bar is open.
    pub delete_menu: bool,
    /// The deletion being confirmed, and which recipients it affects.
    pub confirm: Option<DeleteScope>,
    pub deleting: bool,
    pub error: Option<String>,
}

/// Only plain text messages can be copied from a selection; captions, transcripts
/// and every kind of media stay out.
fn copyable(message: &Message) -> bool {
    message.kind == "text" && !message.text.is_empty()
}

/// WhatsApp can revoke only your own message once it reached the server.
fn deletable_everywhere(message: &Message) -> bool {
    message.from_me && message.deleted_at.is_none() && crate::outbox::confirmed(&message.status)
}

fn everyone_deletable(flow: &Forwarding) -> bool {
    !flow.selected.is_empty() && flow.selected.iter().all(deletable_everywhere)
}

pub(super) fn is_selected(s: &State, message: &Message) -> bool {
    s.forwarding.as_ref().is_some_and(|flow| {
        flow.selected
            .iter()
            .any(|m| m.id == message.id && m.sender == message.sender)
    })
}

/// Shift over the message list previews the selection check on every message, without
/// entering selection mode or changing the layout. It needs the pointer there and moved
/// since Shift went down, so holding Shift to type does not flash the marks.
pub(super) fn selection_hint(s: &State) -> bool {
    s.forwarding.is_none()
        && shift_only(s.held_mods)
        && s.messages_hovered
        && s.pointer_since_shift
        && s.focused
        && s.window_visible
        && unobstructed(s)
}

/// The press target that turns a Shift-click into a selection. It mounts as soon as Shift
/// is held over the list, even before the pointer moves, so the gesture works without the
/// visual preview; being pinned, it changes no row's layout.
pub(super) fn selection_overlay(s: &State) -> bool {
    s.forwarding.is_some()
        || (shift_only(s.held_mods)
            && s.messages_hovered
            && s.focused
            && s.window_visible
            && unobstructed(s))
}

/// No dialog, menu, viewer, picker or panel covers the conversation.
pub(super) fn unobstructed(s: &State) -> bool {
    s.context_menu.is_none()
        && s.delete_chat.is_none()
        && s.media_menu.is_none()
        && s.viewer.is_none()
        && s.story.is_none()
        && s.contact.is_none()
        && !s.picker.open
        && !s.preferences.open
        && !s.preferences.logout
        && !s.preferences.confirm_cache
        && !s.diagnostics.open
        && !s.details
        && !s.chat_search.open
        && !s.search.open
        && !s.attachments_open
        && s.attachments.is_none()
        && s.recording.is_none()
        && s.reaction_menu.is_none()
        && s.forwarding
            .as_ref()
            .is_none_or(|flow| !flow.delete_menu && flow.confirm.is_none())
        && !super::state_call_open(s)
}

pub(super) fn shift_only(mods: rune::Mods) -> bool {
    mods.shift && !mods.primary() && !mods.ctrl && !mods.alt && !mods.logo
}

/// A press on message content while selecting, or with Shift held before the
/// selection overlay has mounted: mark the message instead of running the
/// content's own action (opening a link, player, menu or file).
pub(super) fn selects_on_press(s: &mut State, tx: &Tx, message: &Message) -> bool {
    if s.forwarding.is_some() {
        s.toggle_selected(message);
        true
    } else if shift_only(tx.mods()) && message.forwardable() {
        s.begin_selection(message.clone());
        true
    } else {
        false
    }
}

pub(super) fn selection_chrome(s: &State) -> bool {
    s.forwarding.is_some() || selection_hint(s)
}

fn selected_phrase(count: usize) -> String {
    let key = if count == 1 {
        "{count} message selected"
    } else {
        "{count} messages selected"
    };
    super::locale::format(key, &[("count", count.to_string())])
}

fn selected_noun(count: usize) -> String {
    super::locale::tr(if count == 1 {
        "message selected"
    } else {
        "messages selected"
    })
}

/// The selected messages in the conversation's order, each from its latest copy
/// in the loaded timeline when it is still there.
fn selection_messages<'a>(s: &'a State, flow: &'a Forwarding) -> Vec<&'a Message> {
    let mut picked: Vec<(&Message, Option<usize>)> = flow
        .selected
        .iter()
        .map(|message| {
            let index = s
                .timeline
                .iter()
                .position(|m| m.id == message.id && m.sender == message.sender);
            (index.map_or(message, |index| &s.timeline[index]), index)
        })
        .collect();
    // Never the click order: timestamps order the conversation, and the loaded
    // timeline then the message id settle equal ones.
    picked.sort_by(|(a, a_index), (b, b_index)| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| {
                a_index
                    .unwrap_or(usize::MAX)
                    .cmp(&b_index.unwrap_or(usize::MAX))
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    picked.into_iter().map(|(message, _)| message).collect()
}

/// One line of a multi-message copy: when it was sent, who sent it and its text.
fn copied_message(message: &Message) -> String {
    let time = clock(message.timestamp);
    let date = super::times::copy_date(message.timestamp);
    let name = if message.from_me {
        super::locale::tr("You")
    } else {
        crate::storage::display_identity(
            &message.sender,
            &message.sender_name,
            &message.sender_phone,
        )
        .0
    };
    format!("[{time}, {date}] {name}: {}", message.text)
}

/// The clipboard text for the current selection, or `None` when it holds
/// anything other than plain text messages.
fn selection_text(s: &State, flow: &Forwarding) -> Option<String> {
    if flow.selected.is_empty() {
        return None;
    }
    let messages = selection_messages(s, flow);
    if !messages.iter().all(|message| copyable(message)) {
        return None;
    }
    let lines: Vec<String> = messages
        .iter()
        .map(|message| {
            if messages.len() == 1 {
                message.text.clone()
            } else {
                copied_message(message)
            }
        })
        .collect();
    Some(lines.join("\n"))
}

impl State {
    pub(super) fn toggle_selected(&mut self, message: &Message) {
        if !message.forwardable() {
            return;
        }
        if let Some(flow) = &mut self.forwarding {
            if flow.sending || flow.deleting {
                return;
            }
            if let Some(index) = flow
                .selected
                .iter()
                .position(|m| m.id == message.id && m.sender == message.sender)
            {
                flow.selected.remove(index);
            } else {
                flow.selected.push(message.clone());
            }
            flow.error = None;
        }
    }

    pub(super) fn begin_selection(&mut self, message: Message) {
        if !message.forwardable() {
            return;
        }
        if self.recording.is_some() || self.attachments.is_some() {
            self.error = Some(
                "Finish or discard attachments and recordings before selecting messages.".into(),
            );
            return;
        }
        self.picker.open = false;
        self.picker.images.clear();
        self.reply = None;
        self.reaction_menu = None;
        self.attachments_open = false;
        self.context_menu = None;
        self.media_menu = None;
        self.forwarding = Some(Forwarding {
            source: message.chat.clone(),
            selected: vec![message],
            picker: false,
            search: TextEdit::new(""),
            destination: None,
            sending: false,
            delete_menu: false,
            confirm: None,
            deleting: false,
            error: None,
        });
    }

    fn open_forward_picker(&mut self) {
        if let Some(flow) = &mut self.forwarding
            && !flow.selected.is_empty()
            && !flow.sending
            && !flow.deleting
        {
            if flow.selected.len() > 50 {
                flow.error = Some("You can forward up to 50 messages at once.".into());
            } else {
                flow.picker = true;
                flow.destination = None;
                flow.error = None;
            }
        }
    }

    fn forward_selected(&mut self) {
        if let Some(flow) = &mut self.forwarding
            && let Some(destination) = &flow.destination
            && !flow.selected.is_empty()
            && !flow.sending
            && !flow.deleting
        {
            if flow.selected.len() > 50 {
                flow.error = Some("You can forward up to 50 messages at once.".into());
                return;
            }
            flow.sending = true;
            flow.error = None;
            let _ = self.tx.send(Command::Forward(
                flow.source.clone(),
                destination.clone(),
                flow.selected.iter().map(Message::cursor).collect(),
            ));
        }
    }

    fn open_delete_menu(&mut self) {
        if let Some(flow) = &mut self.forwarding
            && !flow.selected.is_empty()
            && !flow.sending
            && !flow.deleting
            && flow.confirm.is_none()
            && !flow.picker
        {
            flow.delete_menu = true;
            flow.error = None;
        }
    }

    pub(super) fn close_delete_menu(&mut self) {
        if let Some(flow) = &mut self.forwarding {
            flow.delete_menu = false;
        }
    }

    fn ask_to_delete(&mut self, scope: DeleteScope) {
        let Some(flow) = &mut self.forwarding else {
            return;
        };
        if flow.selected.is_empty() || flow.sending || flow.deleting {
            return;
        }
        if matches!(scope, DeleteScope::ForEveryone) {
            if flow.selected.len() > 50 {
                flow.error = Some("You can delete up to 50 messages at once.".into());
                return;
            }
            if !everyone_deletable(flow) {
                flow.error = Some("Select only messages you sent to delete for everyone.".into());
                return;
            }
        }
        flow.delete_menu = false;
        flow.picker = false;
        flow.confirm = Some(scope);
        flow.error = None;
    }

    pub(super) fn cancel_delete(&mut self) {
        if let Some(flow) = &mut self.forwarding
            && !flow.deleting
        {
            flow.confirm = None;
        }
    }

    fn delete_selected(&mut self) {
        let Some(flow) = &mut self.forwarding else {
            return;
        };
        let Some(scope) = flow.confirm.as_ref() else {
            return;
        };
        let scope = match scope {
            DeleteScope::ForMe => DeleteScope::ForMe,
            DeleteScope::ForEveryone => DeleteScope::ForEveryone,
        };
        if flow.selected.is_empty() || flow.sending || flow.deleting {
            return;
        }
        if flow.selected.len() > 50 {
            flow.error = Some("You can delete up to 50 messages at once.".into());
            return;
        }
        if matches!(&scope, DeleteScope::ForEveryone) && !everyone_deletable(flow) {
            flow.error = Some("Select only messages you sent to delete for everyone.".into());
            return;
        }
        flow.deleting = true;
        flow.error = None;
        let source = flow.source.clone();
        let targets = flow.selected.iter().map(Message::cursor).collect();
        if self
            .tx
            .send(Command::DeleteMessages(source, targets, scope))
            .is_err()
        {
            if let Some(flow) = &mut self.forwarding {
                flow.deleting = false;
                flow.confirm = None;
                flow.error = Some("The local service stopped".into());
            }
        }
    }

    fn copy_selected(&mut self, tx: &mut Tx) {
        let Some(flow) = self.forwarding.as_ref() else {
            return;
        };
        if flow.sending || flow.deleting || flow.selected.is_empty() {
            return;
        }
        let all_text = selection_messages(self, flow)
            .iter()
            .all(|message| copyable(message));
        if !all_text {
            if let Some(flow) = &mut self.forwarding {
                flow.error = Some("Select only text messages to copy".into());
            }
            return;
        }
        let Some(text) = selection_text(self, flow) else {
            return;
        };
        let count = flow.selected.len();
        // Cancels a pending asynchronous media copy, as "Copy text" does.
        self.copy_generation = self.copy_generation.wrapping_add(1);
        self.forwarding = None;
        let return_focus = unobstructed(self);
        if return_focus {
            self.defer_composer_focus(tx);
        }
        tx.copy_rich(rune::ClipboardContent::new(text));
        let notice = super::locale::format(
            if count == 1 {
                "{count} message copied"
            } else {
                "{count} messages copied"
            },
            &[("count", count.to_string())],
        );
        self.notice = Some((notice, None));
    }

    pub(super) fn send_reaction(&mut self, message: Message, emoji: String) {
        let emoji = if message
            .reactions
            .iter()
            .any(|r| r.sender == "self" && r.emoji == emoji)
        {
            String::new()
        } else {
            emoji
        };
        self.reaction_menu = None;
        self.error = None;
        // Shown at once, without holding the composer while it reaches WhatsApp.
        let key = (message.chat.clone(), message.id.clone());
        self.pending_reactions
            .insert(key, (emoji.clone(), std::time::Instant::now()));
        if let Some(shown) = self
            .timeline
            .iter_mut()
            .find(|m| m.chat == message.chat && m.id == message.id && m.sender == message.sender)
        {
            super::react_locally(shown, &emoji);
        }
        if self
            .tx
            .send(Command::React(
                message.chat.clone(),
                message.cursor(),
                emoji,
            ))
            .is_err()
        {
            self.error = Some("The local service stopped".into());
        }
    }
}

fn action(
    glyph: &'static Icon,
    name: &'static str,
    f: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    el().size(29.0, 29.0)
        .center()
        .radius(10.0)
        .role("button")
        .label(super::locale::tr(name))
        .help(super::locale::tr(name))
        .fill(PANEL)
        .border(1.0, BORDER)
        .hover(MINT.alpha(0.15))
        .preserve_focus_on_press(true)
        .on_press_tx(f)
        .child(icon(glyph, 16.0).color(MUTED))
}

pub(super) fn toolbar(s: &State, message: &Message) -> El {
    let react = message.clone();
    let reply = message.clone();
    let forward = message.clone();
    let save = message.clone();
    // Stickers not yet in My stickers can be saved straight from the conversation.
    let unsaved = message
        .sticker_hash
        .as_ref()
        .is_some_and(|hash| !s.snapshot.favorite_stickers.contains(hash));
    row()
        .key(format!("message-actions-{}-{}", message.sender, message.id))
        .gap(4.0)
        .group_opacity(0.0, 1.0)
        .child(action(&REACT, "React with an emoji", move |s, _| {
            s.reaction_text.clear();
            s.reaction_menu = Some(react.clone());
        }))
        .child(action(&REPLY, "Reply to message", move |s, tx| {
            s.reply = Some(reply.clone());
            s.defer_composer_focus(tx);
            s.reaction_menu = None;
            s.attachments_open = false;
        }))
        .children(message.forwardable().then(|| {
            action(&FORWARD, "Forward message", move |s, _| {
                s.picker.open = false;
                s.begin_selection(forward.clone())
            })
        }))
        .children(unsaved.then(|| {
            action(&ADD_STICKER, "Add to My stickers", move |s, _| {
                s.favorite_sticker(&save, true)
            })
        }))
}

/// The selection mark, beside the bubble toward the conversation's centre. It
/// occupies the toolbar's place, so showing it never moves the bubble.
pub(super) fn selection_check(s: &State, message: &Message) -> El {
    let selected = is_selected(s, message);
    let hint = selection_hint(s);
    let mut check = el()
        .key(format!("selection-check-{}-{}", message.sender, message.id))
        .size(25.0, 25.0)
        .radius(12.5)
        .center()
        .border(
            1.0,
            if selected {
                MINT
            } else if hint {
                Color::WHITE.alpha(0.22)
            } else {
                CONTROL_BORDER
            },
        )
        .fill(if selected {
            MINT
        } else if hint {
            Color::WHITE.alpha(0.025)
        } else {
            Color::WHITE.alpha(0.04)
        })
        .motion(motion::SNAP)
        .animated_changes()
        .a11y_hidden();
    if hint {
        check = check
            .opacity(0.72)
            .transition(Transition::opacity().springs(rune::tok::motion::pair::SNAP));
    } else {
        check = check.transition(
            Transition::scale(0.86)
                .combined(Transition::opacity())
                .springs(rune::tok::motion::pair::SNAP),
        );
    }
    if selected {
        check = check.child(
            icon(&CHECK, 17.0)
                .color(Color::BLACK)
                .animated_changes()
                .transition(
                    Transition::scale(0.7)
                        .combined(Transition::opacity())
                        .allow_small_scale()
                        .springs(rune::tok::motion::pair::POP),
                ),
        );
    }
    check
}

pub(super) fn selection_row(s: &State, message: &Message, content: El) -> El {
    // The wrapper stays in place in every mode, so entering or leaving selection
    // never remounts the message and the checks can animate on their own.
    let mut body = col().w_full().child(content);
    if !selection_overlay(s) || !message.forwardable() {
        return body;
    }
    let selecting = s.forwarding.is_some();
    let selected = is_selected(s, message);
    let mut overlay = el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .cursor(rune::Cursor::Pointer);
    if selecting {
        let target = message.clone();
        overlay = overlay
            .role("checkbox")
            .checked(selected)
            .label(super::locale::tr(if selected {
                "Deselect message"
            } else {
                "Select message"
            }))
            .help(super::locale::tr(if selected {
                "Deselect message"
            } else {
                "Select message"
            }))
            .on_press(move |s: &mut State| s.toggle_selected(&target));
    } else {
        let target = message.clone();
        overlay =
            overlay
                .a11y_hidden()
                .on_background_press_tx(move |s: &mut State, tx: &mut Tx| {
                    if shift_only(tx.mods()) && s.forwarding.is_none() {
                        s.begin_selection(target.clone());
                    }
                });
    }
    let menu = message.clone();
    let overlay = overlay.on_secondary_press(move |s: &mut State, p, _| {
        if s.forwarding.as_ref().is_none_or(|flow| !flow.sending) {
            s.message_menu(menu.clone(), p);
        }
    });
    // One selection target covers text, media and empty row space so nested
    // message controls cannot open a player or link while selecting or while
    // Shift previews the marks.
    body = body.child(overlay);
    body
}

pub(super) fn reply_banner(s: &State) -> Option<El> {
    let message = s.reply.as_ref()?;
    // Keep the preview on one line beside the search panel, leaving enough
    // room for the composer without reparenting or replacing its text editor.
    if s.chat_search.open {
        let author = if message.from_me {
            super::locale::tr("You")
        } else {
            message.sender_name.clone()
        };
        return Some(
            row()
                .key("reply-preview-compact")
                .w_full()
                .gap(8.0)
                .padding(11.0)
                .radius(10.0)
                .fill(MINT.alpha(0.08))
                .instant_changes()
                .child(
                    label(format!("{author}: {}", message.preview()), 12.0, MUTED)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(icon_button(&glyphs::CLOSE, "Cancel reply", |s, _| {
                    s.reply = None
                })),
        );
    }
    Some(
        row()
            .key("reply-preview")
            .w_full()
            .gap(12.0)
            .padding(11.0)
            .radius(10.0)
            .instant_changes()
            .fill(MINT.alpha(0.08))
            .child(icon(&REPLY, 18.0).color(MINT))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        label(
                            if message.from_me {
                                super::locale::tr("Replying to you")
                            } else {
                                message.sender_name.clone()
                            },
                            11.0,
                            MINT,
                        )
                        .truncate(),
                    )
                    .child(label(message.preview(), 12.0, MUTED).truncate()),
            )
            .child(icon_button(&glyphs::CLOSE, "Cancel reply", |s, _| {
                s.reply = None
            })),
    )
}

/// Shown above the composer while it edits one of your messages.
pub(super) fn edit_banner(s: &State) -> Option<El> {
    let (message, _) = s.editing.as_ref()?;
    let cancel = icon_button(&glyphs::CLOSE, "Cancel editing", |s, _| {
        s.cancel_edit();
    });
    // One line beside the search panel, like the reply preview.
    if s.chat_search.open {
        return Some(
            row()
                .key("edit-preview-compact")
                .w_full()
                .gap(8.0)
                .padding(11.0)
                .radius(10.0)
                .fill(MINT.alpha(0.08))
                .instant_changes()
                .child(icon(&EDIT, 16.0).color(MINT))
                .child(
                    label(message.preview(), 12.0, MUTED)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(cancel),
        );
    }
    Some(
        row()
            .key("edit-preview")
            .w_full()
            .gap(12.0)
            .padding(11.0)
            .radius(10.0)
            .instant_changes()
            .fill(MINT.alpha(0.08))
            .child(icon(&EDIT, 18.0).color(MINT))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(label(super::locale::tr("Editing message"), 11.0, MINT).truncate())
                    .child(label(message.preview(), 12.0, MUTED).truncate()),
            )
            .child(cancel),
    )
}

const DANGER: Color = Color {
    r: 0.95,
    g: 0.45,
    b: 0.47,
    a: 1.0,
};

fn selection_action(
    glyph: &'static Icon,
    name: &'static str,
    help_name: &'static str,
    enabled: bool,
    reason: Option<String>,
    primary: bool,
    danger: bool,
    compact: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let text = super::locale::tr(name);
    let help = reason.unwrap_or_else(|| super::locale::tr(help_name));
    let foreground = if !enabled {
        if primary {
            MINT.alpha(0.7)
        } else if danger {
            DANGER.alpha(0.6)
        } else {
            MUTED.alpha(0.75)
        }
    } else if primary {
        Color::BLACK
    } else if danger {
        DANGER
    } else {
        INK
    };
    let mut button = row()
        .h(36.0)
        .min_w(36.0)
        .px(if compact { 0.0 } else { 13.0 })
        .gap(7.0)
        .center()
        .radius(11.0)
        .fill(if !enabled {
            if primary {
                MINT.alpha(0.13)
            } else if danger {
                DANGER.alpha(0.05)
            } else {
                Color::WHITE.alpha(0.022)
            }
        } else if primary {
            MINT
        } else if danger {
            DANGER.alpha(0.08)
        } else {
            Color::WHITE.alpha(0.045)
        })
        .border(
            1.0,
            if !enabled {
                if primary {
                    MINT.alpha(0.18)
                } else if danger {
                    DANGER.alpha(0.16)
                } else {
                    BORDER
                }
            } else if primary {
                MINT.alpha(0.8)
            } else if danger {
                DANGER.alpha(0.3)
            } else {
                CONTROL_BORDER
            },
        )
        .opacity(if enabled { 1.0 } else { 0.55 })
        .role("button")
        .label(text.clone())
        .help(help)
        .disabled(!enabled)
        .motion(motion::SNAP)
        .child(icon(glyph, 17.0).color(foreground))
        .children((!compact).then(|| {
            label(text, 12.0, foreground).font(super::locale::style(
                12.0,
                if primary { 650.0 } else { 550.0 },
            ))
        }));
    if enabled {
        button = button
            .hover(if primary {
                Color::WHITE.alpha(0.1)
            } else if danger {
                DANGER.alpha(0.13)
            } else {
                Color::WHITE.alpha(0.065)
            })
            .press(if primary {
                Color::BLACK.alpha(0.08)
            } else if danger {
                DANGER.alpha(0.18)
            } else {
                Color::WHITE.alpha(0.09)
            })
            .on_press_tx(action);
    }
    button
}

pub(super) fn selection_bar(s: &State) -> Option<El> {
    let flow = s.forwarding.as_ref()?;
    let count = flow.selected.len();
    let sending = flow.sending;
    let deleting = flow.deleting;
    let busy = sending || deleting;
    // The kind never changes, so the bar need not look up every edit to know
    // whether Copy is available; copying still uses the latest text.
    let all_text = count > 0 && flow.selected.iter().all(copyable);
    let too_many = count > 50;
    let copy_enabled = !busy && count > 0 && all_text;
    let forward_enabled = !busy && count > 0 && !too_many;
    let delete_enabled = !busy && count > 0 && !too_many;
    let compact = s.chat_bounds[2] < super::locale::scale(560.0);
    let copy_reason = (!copy_enabled).then(|| {
        if count == 0 {
            super::locale::tr("Select at least one message")
        } else if !all_text {
            super::locale::tr("Select only text messages to copy")
        } else if deleting {
            super::locale::tr("Deleting…")
        } else {
            super::locale::tr("Forwarding…")
        }
    });
    let forward_reason = (!forward_enabled).then(|| {
        if count == 0 {
            super::locale::tr("Select at least one message")
        } else if too_many {
            super::locale::tr("You can forward up to 50 messages at once.")
        } else if deleting {
            super::locale::tr("Deleting…")
        } else {
            super::locale::tr("Forwarding…")
        }
    });
    let delete_reason = (!delete_enabled).then(|| {
        if count == 0 {
            super::locale::tr("Select at least one message")
        } else if too_many {
            super::locale::tr("You can delete up to 50 messages at once.")
        } else if deleting {
            super::locale::tr("Deleting…")
        } else {
            super::locale::tr("Forwarding…")
        }
    });
    let summary = if deleting {
        super::locale::tr("Deleting…")
    } else if sending {
        super::locale::tr("Forwarding…")
    } else if count == 0 {
        super::locale::tr("Select at least one message")
    } else if too_many {
        super::locale::tr("You can forward up to 50 messages at once.")
    } else if !all_text {
        super::locale::tr("Select only text messages to copy")
    } else {
        super::locale::tr("Esc to exit selection")
    };
    let close = icon_button(&glyphs::CLOSE, "Exit selection · Escape", |s, tx| {
        if s.forwarding
            .as_ref()
            .is_some_and(|f| !f.sending && !f.deleting)
        {
            s.forwarding = None;
            if unobstructed(s) {
                s.defer_composer_focus(tx);
            }
        }
    })
    .disabled(busy)
    .opacity(if busy { 0.45 } else { 1.0 });
    let count_color = if count == 0 { MUTED } else { MINT };
    let count_block = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .role("status")
        .label(selected_phrase(count))
        .child(
            el().size(30.0, 30.0)
                .radius(10.0)
                .center()
                .fill(if count == 0 {
                    Color::WHITE.alpha(0.04)
                } else {
                    MINT.alpha(0.14)
                })
                .border(
                    1.0,
                    if count == 0 {
                        CONTROL_BORDER
                    } else {
                        MINT.alpha(0.3)
                    },
                )
                .motion(motion::SNAP)
                .child(
                    label(count.to_string(), 14.0, count_color)
                        .font(super::locale::style(14.0, 700.0)),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(label(selected_noun(count), 12.0, INK).truncate())
                .child(label(summary.clone(), 10.5, MUTED).truncate().help(summary)),
        );
    let delete_button = selection_action(
        &TRASH,
        "Delete",
        "Delete selected messages",
        delete_enabled,
        delete_reason,
        false,
        true,
        compact,
        |s, _| s.open_delete_menu(),
    )
    .key("selection-delete");
    let main = row()
        .w_full()
        .min_h(super::locale::scale(42.0))
        .center_y()
        .gap(if compact { 8.0 } else { 14.0 })
        .child(close)
        .child(count_block)
        .child(selection_action(
            &glyphs::COPY,
            "Copy",
            "Copy selected messages",
            copy_enabled,
            copy_reason,
            false,
            false,
            compact,
            |s, tx| s.copy_selected(tx),
        ))
        .child(delete_button)
        .child(selection_action(
            &FORWARD,
            if sending { "Forwarding…" } else { "Forward" },
            "Choose where to forward",
            forward_enabled,
            forward_reason,
            true,
            false,
            compact,
            |s, _| s.open_forward_picker(),
        ));
    let mut body = col()
        .key("selection-panel")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(18.0)
        .fill(Color::WHITE.alpha(0.028))
        .border(
            1.0,
            if count == 0 {
                CONTROL_BORDER
            } else {
                MINT.alpha(0.22)
            },
        )
        .motion(motion::SNAP)
        .transition(
            Transition::offset(0.0, 8.0)
                .combined(Transition::opacity())
                .springs(rune::tok::motion::pair::SNAP),
        )
        .child(main);
    if let Some(error) = &flow.error {
        body = body.child(
            label(super::locale::tr(error), 11.5, DANGER)
                .wrap()
                .w_full(),
        );
    }
    Some(body)
}

/// The small destructive menu above the selection bar: delete locally, or revoke
/// the batch for everyone when every selected message is one of yours.
pub(super) fn delete_menu(s: &State) -> Vec<El> {
    let Some(flow) = s.forwarding.as_ref().filter(|flow| flow.delete_menu) else {
        return Vec::new();
    };
    let everyone = everyone_deletable(flow);
    let mut body = col()
        .min_w(super::locale::scale(236.0))
        .gap(2.0)
        .padding(6.0);
    body = body.child(super::context_menu::item(
        "Delete for me",
        !flow.sending && !flow.deleting,
        false,
        |s, _| s.ask_to_delete(DeleteScope::ForMe),
    ));
    body = body.child(super::context_menu::item(
        "Delete for everyone",
        everyone && !flow.sending && !flow.deleting,
        true,
        |s, _| s.ask_to_delete(DeleteScope::ForEveryone),
    ));
    if !everyone {
        body = body.child(
            label(
                super::locale::tr("Select only messages you sent to delete for everyone."),
                10.5,
                MUTED,
            )
            .w_full()
            .px(12.0)
            .pt(4.0)
            .pb(6.0)
            .wrap(),
        );
    }
    vec![
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut State| s.close_delete_menu()),
        rune_kit::popover::anchored(
            kit(),
            rune_kit::popover::raised(kit(), body, 12.0),
            "selection-delete",
            rune_kit::Placement::Top,
            8.0,
        )
        .key("delete-menu")
        .role("menu"),
    ]
}

/// Confirms a batch deletion before anything leaves the device.
pub(super) fn delete_confirmation(s: &State) -> Option<El> {
    let flow = s.forwarding.as_ref()?;
    let scope = flow.confirm.as_ref()?;
    let count = flow.selected.len();
    let everyone = matches!(scope, DeleteScope::ForEveryone);
    let heading = if everyone {
        if count == 1 {
            super::locale::tr("Delete this message for everyone?")
        } else {
            super::locale::format(
                "Delete {count} messages for everyone?",
                &[("count", count.to_string())],
            )
        }
    } else if count == 1 {
        super::locale::tr("Delete this message?")
    } else {
        super::locale::format("Delete {count} messages?", &[("count", count.to_string())])
    };
    let explanation = if everyone {
        if count == 1 {
            super::locale::tr(
                "This message is deleted for everyone in this chat. This cannot be undone.",
            )
        } else {
            super::locale::tr(
                "These messages are deleted for everyone in this chat. This cannot be undone.",
            )
        }
    } else if count == 1 {
        super::locale::tr(
            "This message is removed from Brazap and your linked devices. Other participants still see it.",
        )
    } else {
        super::locale::tr(
            "These messages are removed from Brazap and your linked devices. Other participants still see them.",
        )
    };
    let deleting = flow.deleting;
    let mut card = col()
        .key("delete-confirmation")
        .w_full()
        .max_w(super::locale::scale(460.0))
        .padding(24.0)
        .gap(18.0)
        .motion(motion::SNAP)
        .transition(
            Transition::offset(0.0, 8.0)
                .combined(Transition::opacity())
                .springs(rune::tok::motion::pair::SNAP),
        )
        .child(title(heading.clone(), 19.0).wrap())
        .child(label(explanation, 13.0, MUTED).wrap());
    if let Some(error) = &flow.error {
        card = card.child(label(super::locale::tr(error), 12.0, DANGER).wrap());
    }
    let cancel = button("Cancel", |s, _| s.cancel_delete())
        .disabled(deleting)
        .opacity(if deleting { 0.45 } else { 1.0 });
    let confirm = button(if deleting { "Deleting…" } else { "Delete" }, |s, _| {
        s.delete_selected()
    })
    .disabled(deleting)
    .opacity(if deleting { 0.55 } else { 1.0 });
    Some(
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(28.0)
            .center()
            .fill(Color::BLACK.alpha(0.68))
            .role("dialog")
            .label(&heading)
            .child(glass(
                card.child(row().gap(12.0).child(cancel).child(confirm)),
            )),
    )
}

pub(super) fn reactions(message: &Message) -> Option<El> {
    if message.reactions.is_empty() {
        return None;
    }
    let mut grouped = std::collections::BTreeMap::new();
    for reaction in &message.reactions {
        let entry = grouped.entry(reaction.emoji.clone()).or_insert((0, false));
        entry.0 += 1;
        entry.1 |= reaction.sender == "self";
    }
    let mut items = row().gap(5.0);
    for (emoji, (count, mine)) in grouped {
        let target = message.clone();
        let reaction = emoji.clone();
        items = items.child(
            label(format!("{emoji} {count}"), 12.0, INK)
                .px(8.0)
                .py(4.0)
                .radius(11.0)
                .fill(if mine {
                    MINT.alpha(0.16)
                } else {
                    Color::WHITE.alpha(0.06)
                })
                .border(1.0, if mine { MINT.alpha(0.3) } else { BORDER })
                .role("button")
                .help(if mine {
                    "Remove your reaction"
                } else {
                    "Add this reaction"
                })
                .on_press(move |s: &mut State| {
                    if s.forwarding.is_none() {
                        s.send_reaction(target.clone(), reaction.clone());
                    }
                }),
        );
    }
    Some(items)
}

pub(super) fn reaction_picker(s: &State) -> Vec<El> {
    let Some(message) = &s.reaction_menu else {
        return vec![];
    };
    let mut choices = row().gap(4.0);
    for emoji in ["👍", "❤️", "😂", "😮", "😢", "🙏"] {
        let target = message.clone();
        choices = choices.child(
            label(emoji, 23.0, INK)
                .size(40.0, 42.0)
                .center()
                .radius(10.0)
                .role("button")
                .label(format!("React {emoji}"))
                .hover(MINT.alpha(0.13))
                .on_press(move |s: &mut State| s.send_reaction(target.clone(), emoji.into())),
        );
    }
    let full = message.clone();
    choices = choices.child(icon_button(
        &super::view::PLUS,
        "More emoji",
        move |s, _| s.open_picker(super::picker::Tab::Emoji, Some(full.clone())),
    ));
    let custom = message.clone();
    let body = col().padding(10.0).gap(9.0).child(choices).child(
        row()
            .gap(6.0)
            .child(
                TextInput::new(&s.reaction_text)
                    .placeholder(super::locale::tr("Paste an emoji…"))
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.reaction_text)
                    .build(kit())
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(button("React", move |s, _| {
                let emoji = s.reaction_text.text.trim().to_owned();
                if !emoji.is_empty() {
                    s.send_reaction(custom.clone(), emoji);
                }
            })),
    );
    vec![
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut State| s.reaction_menu = None),
        rune_kit::popover::anchored(
            kit(),
            rune_kit::popover::raised(kit(), body, 14.0),
            &format!("message-actions-{}-{}", message.sender, message.id),
            rune_kit::Placement::Top,
            8.0,
        ),
    ]
}

fn destination(s: &State, chat: &Chat, compact: bool) -> El {
    let selected = s
        .forwarding
        .as_ref()
        .is_some_and(|f| f.destination.as_ref() == Some(&chat.jid));
    let jid = chat.jid.clone();
    let action = move |s: &mut State| {
        if let Some(flow) = &mut s.forwarding
            && !flow.sending
        {
            flow.destination = Some(jid.clone());
        }
    };
    if compact {
        col()
            .w(68.0)
            .gap(7.0)
            .center()
            .padding(4.0)
            .radius(12.0)
            .fill(if selected {
                MINT.alpha(0.12)
            } else {
                Color::TRANSPARENT
            })
            .role("button")
            .label(&chat.name)
            .help(&chat.name)
            .on_press(action)
            .child(
                el().size(46.0, 46.0)
                    .clip_rounded(23.0)
                    .child(media::avatar(
                        s,
                        &chat.jid,
                        &chat.name,
                        chat.photo_version,
                        46.0,
                    )),
            )
            .child(label(&chat.name, 10.0, INK).w_full().truncate())
    } else {
        row()
            .w_full()
            .gap(12.0)
            .padding(10.0)
            .radius(12.0)
            .center_y()
            .fill(if selected {
                MINT.alpha(0.12)
            } else {
                Color::TRANSPARENT
            })
            .hover(Color::WHITE.alpha(0.04))
            .role("button")
            .label(&chat.name)
            .on_press(action)
            .child(media::avatar(
                s,
                &chat.jid,
                &chat.name,
                chat.photo_version,
                40.0,
            ))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(label(&chat.name, 13.0, INK).truncate())
                    .child(label(&chat.phone, 11.0, MUTED)),
            )
            .child(if selected {
                icon(&CHECK, 20.0).color(MINT)
            } else {
                el().size(20.0, 20.0)
            })
    }
}

pub(super) fn forward_picker(s: &State) -> Option<El> {
    let flow = s.forwarding.as_ref().filter(|f| f.picker)?;
    let query = flow.search.text.trim().to_lowercase();
    let eligible =
        |chat: &&Chat| !chat.jid.ends_with("@broadcast") && !chat.jid.ends_with("@newsletter");
    let mut body = col().w_full().gap(18.0).padding(22.0);
    body = body.child(
        TextInput::new(&flow.search)
            .placeholder(super::locale::tr("Search name or phone number"))
            .leading_icon(&glyphs::SEARCH)
            .width(None)
            .on_edit(|s: &mut State| match s.forwarding.as_mut() {
                Some(f) => &mut f.search,
                None => &mut s.reaction_text,
            })
            .build(kit()),
    );
    if query.is_empty() {
        let mut recent = row().gap(8.0);
        for chat in s
            .snapshot
            .chats
            .iter()
            .filter(eligible)
            .filter(|c| !c.archived)
            .take(7)
        {
            recent = recent.child(destination(s, chat, true));
        }
        body = body.child(
            col()
                .gap(10.0)
                .child(label(super::locale::tr("Recent chats"), 11.0, MINT))
                .child(recent),
        );
    }
    let digits: String = query.chars().filter(char::is_ascii_digit).collect();
    let matches: Vec<_> = s
        .snapshot
        .chats
        .iter()
        .filter(eligible)
        .filter(|c| {
            query.is_empty()
                || c.name.to_lowercase().contains(&query)
                || (!digits.is_empty() && c.phone.contains(&digits))
        })
        .take(100)
        .collect();
    let mut chats = col().gap(3.0).w_full();
    for chat in matches {
        chats = chats.child(destination(s, chat, false));
    }
    body = body.child(chats.h(280.0).scroll(ScrollSpec {
        stick_bottom: false,
    }));
    if let Some(error) = &flow.error {
        body = body.child(label(super::locale::tr(error), 12.0, MUTED).wrap());
    }
    let content = col()
        .w(620.0)
        .h_full()
        .max_h(760.0)
        .on_press(|_: &mut State| {})
        .child(
            row()
                .padding(20.0)
                .center_y()
                .child(title(super::locale::tr("Forward messages"), 18.0))
                .child(el().grow(1.0))
                .child(icon_button(
                    &glyphs::CLOSE,
                    "Back to selecting messages",
                    |s, _| {
                        if let Some(f) = &mut s.forwarding
                            && !f.sending
                        {
                            f.picker = false;
                        }
                    },
                )),
        )
        .child(body.grow(1.0).min_h(0.0).scroll(ScrollSpec {
            stick_bottom: false,
        }))
        .child(
            row()
                .padding(20.0)
                .center_y()
                .gap(12.0)
                .child(label(selected_phrase(flow.selected.len()), 12.0, MUTED).grow(1.0))
                .child(button(
                    if flow.sending {
                        "Forwarding…"
                    } else {
                        "Forward"
                    },
                    |s, _| s.forward_selected(),
                )),
        );
    Some(
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(28.0)
            .center()
            .fill(Color::BLACK.alpha(0.78))
            .role("dialog")
            .label(super::locale::tr("Choose a chat to forward to"))
            .child(glass(content)),
    )
}
