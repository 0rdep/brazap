use super::{Command, State, locale, media, view::*};
use crate::{
    assets::AssetRequest,
    model::{Message, StatusUpdate},
};
use rune::{Color, El, Icon, Tx, col, el, icon, row};
use rune_kit::glyphs;

pub(super) const STATUS: Icon = Icon {
    name: "status-updates",
    view: 24.0,
    body: r#"<path d="M12 3a9 9 0 0 1 7.8 4.5M21 12a9 9 0 0 1-4.5 7.8M12 21a9 9 0 0 1-7.8-4.5M3 12a9 9 0 0 1 4.5-7.8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

pub(super) struct Playback {
    pub(super) reply: rune::TextEdit,
    request: Option<(String, String)>,
    replying: bool,
    reply_error: bool,
    replied: bool,
    queue: Vec<Slide>,
    index: usize,
    elapsed: f64,
    last_tick: Option<f64>,
    paused: bool,
    marked: bool,
}

struct Slide {
    message: Message,
    group: usize,
}

struct Author<'a> {
    updates: Vec<&'a StatusUpdate>,
    first_unseen: Option<usize>,
}

// Resolve phone/LID aliases once per sender. Keep each author's chronological
// order and use the same grouping for the sidebar, search and playback.
fn grouped(s: &State) -> Vec<Author<'_>> {
    let mut groups = Vec::<Author>::new();
    let mut by_sender = std::collections::HashMap::new();
    for update in &s.snapshot.statuses {
        let sender = update.message.sender.as_str();
        let index = *by_sender.entry(sender).or_insert_with(|| {
            let index = groups.len();
            groups.push(Author {
                updates: Vec::new(),
                first_unseen: None,
            });
            index
        });
        let group = &mut groups[index];
        if group.updates.is_empty()
            && let Some(chat) = s.snapshot.chats.iter().find(|c| c.matches_jid(sender))
        {
            by_sender.insert(chat.jid.as_str(), index);
            for alias in chat.aliases.iter() {
                by_sender.insert(alias.as_str(), index);
            }
        }
        if !update.viewed {
            group.first_unseen.get_or_insert(group.updates.len());
        }
        group.updates.push(update);
    }
    groups.sort_by_key(|group| {
        (
            group.first_unseen.is_none(),
            std::cmp::Reverse(group.updates.last().unwrap().message.timestamp),
        )
    });
    groups
}

pub(super) fn authors(s: &State) -> Vec<StatusUpdate> {
    grouped(s)
        .into_iter()
        .map(|group| StatusUpdate {
            message: group.updates.last().unwrap().message.clone(),
            viewed: group.first_unseen.is_none(),
        })
        .collect()
}

pub(super) fn status_name(message: &Message) -> String {
    if message.from_me {
        super::locale::tr("My status")
    } else {
        message.sender_name.clone()
    }
}

impl State {
    pub(super) fn request_status_avatars(&mut self) {
        for status in authors(self) {
            self.request_avatar(&status.message.sender, status.message.sender_photo_version);
        }
    }
    pub(super) fn close_story(&mut self) {
        self.close_context_menu();
        self.story = None;
        self.close_viewer();
        self.stop_voice();
    }

    pub(super) fn open_story(&mut self, sender: &str) {
        self.open_story_at(sender, None);
    }

    fn open_story_at(&mut self, sender: &str, id: Option<&str>) {
        let mut groups = grouped(self);
        let Some(selected) = groups
            .iter()
            .position(|group| group.updates.iter().any(|u| u.message.sender == sender))
        else {
            self.error = Some("This status has expired or is unavailable".into());
            return;
        };
        let first = groups.remove(selected);
        let index = if let Some(id) = id {
            let Some(index) = first
                .updates
                .iter()
                .position(|u| u.message.sender == sender && u.message.id == id)
            else {
                self.error = Some("This status has expired or is unavailable".into());
                return;
            };
            index
        } else {
            first.first_unseen.unwrap_or(0)
        };
        let mut queue = Vec::new();
        for (group, author) in std::iter::once(first).chain(groups).enumerate() {
            let start = if group == 0 {
                0
            } else if let Some(i) = author.first_unseen {
                i
            } else {
                continue;
            };
            queue.extend(author.updates.into_iter().skip(start).map(|u| Slide {
                message: u.message.clone(),
                group,
            }));
        }
        self.draft.focused = false;
        self.chat_search.edit.focused = false;
        self.story = Some(Playback {
            reply: rune::TextEdit::new(""),
            request: None,
            replying: false,
            reply_error: false,
            replied: false,
            queue,
            index,
            elapsed: 0.0,
            last_tick: None,
            paused: false,
            marked: false,
        });
        self.show_story();
    }

    fn show_story(&mut self) {
        let Some(story) = &mut self.story else {
            return;
        };
        story.elapsed = 0.0;
        story.last_tick = None;
        story.marked = false;
        story.reply = rune::TextEdit::new("");
        story.request = None;
        story.replying = false;
        story.reply_error = false;
        story.replied = false;
        let message = story.queue[story.index].message.clone();
        self.request_avatar(&message.sender, message.sender_photo_version);
        match message.kind.as_str() {
            "image" | "video" => self.open_image(message),
            "audio" => self.play_voice(message),
            _ => {
                self.close_viewer();
                self.stop_voice();
            }
        }
    }

    pub(super) fn step_story(&mut self, forward: bool) {
        self.close_context_menu();
        let Some(story) = &mut self.story else {
            return;
        };
        if forward && story.index + 1 == story.queue.len() {
            self.close_story();
            return;
        }
        story.index = if forward {
            story.index + 1
        } else {
            story.index.saturating_sub(1)
        };
        self.show_story();
    }

    pub(super) fn pause_story(&mut self) {
        if let Some(story) = &mut self.story {
            story.paused = !story.paused;
        }
    }

    pub(super) fn send_status_reply(&mut self, quick: Option<&str>) {
        if self.snapshot.connection.phase != crate::model::Phase::Connected {
            return;
        }
        let Some(story) = &mut self.story else {
            return;
        };
        if story.replying {
            return;
        }
        let m = &story.queue[story.index].message;
        if m.from_me || m.deleted_at.is_some() {
            return;
        }
        if let Some(text) = quick {
            story.reply.text = text.into();
        }
        let text = story.reply.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let id = story
            .request
            .as_ref()
            .filter(|(_, sent)| sent == &text)
            .map(|(id, _)| id.clone())
            .unwrap_or_else(crate::outbox::new_id);
        story.request = Some((id.clone(), text.clone()));
        story.replying = true;
        story.reply_error = false;
        story.replied = false;
        if self
            .tx
            .send(Command::ReplyStatus(
                m.sender.clone(),
                m.id.clone(),
                text,
                id,
            ))
            .is_err()
        {
            story.replying = false;
            story.reply_error = true;
        }
    }

    pub(super) fn receive_status_reply(&mut self, id: String, result: Result<Message, String>) {
        let Some(story) = &mut self.story else {
            return;
        };
        if story
            .request
            .as_ref()
            .is_none_or(|(pending, _)| pending != &id)
        {
            return;
        }
        story.replying = false;
        match result {
            Ok(_) => {
                story.reply.text.clear();
                story.reply.focused = false;
                story.request = None;
                story.replied = true;
            }
            Err(error) => {
                log::warn!("Could not reply to status: {error}");
                story.reply_error = true;
            }
        }
    }

    pub(super) fn open_quoted_status(&mut self, sender: &str, id: &str) {
        self.open_story_at(sender, Some(id));
    }
}

pub(super) fn chat_avatar(s: &State, chat: &crate::model::Chat) -> El {
    let compact = super::view::compact(s);
    let size = if compact { 28.0 } else { 38.0 };
    let Some(unread) = s
        .snapshot
        .statuses
        .iter()
        .find(|u| !u.viewed && chat.matches_jid(&u.message.sender))
    else {
        return media::avatar(
            s,
            &chat.jid,
            &super::sidebar::chat_title(chat),
            chat.photo_version,
            size,
        );
    };
    let sender = unread.message.sender.clone();
    let ring = if compact { 34.0 } else { 42.0 };
    el().size(ring, ring)
        .key(format!("status-avatar-{}", chat.jid))
        .radius(ring / 2.0)
        .border(2.0, MINT)
        .padding(if compact { 2.0 } else { 3.0 })
        .center()
        .role("button")
        .label(super::locale::format(
            "View status from {name}",
            &[("name", chat.name.clone())],
        ))
        .on_press(move |s: &mut State| s.open_story(&sender))
        .child(
            media::avatar(
                s,
                &chat.jid,
                &super::sidebar::chat_title(chat),
                chat.photo_version,
                if compact { 26.0 } else { 32.0 },
            )
            .clip_rounded(if compact { 13.0 } else { 16.0 }),
        )
}

pub(super) fn list(s: &State, query: &str) -> El {
    let mut list = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    let query = super::search::fold(query);
    let mut updates = authors(s)
        .into_iter()
        .filter(|update| super::search::fold(&status_name(&update.message)).contains(&query))
        .peekable();
    if updates.peek().is_none() {
        return list.child(
            label(
                super::locale::tr(if query.is_empty() {
                    "No status updates yet"
                } else {
                    "No results"
                }),
                13.0,
                MUTED,
            )
            .wrap()
            .padding(12.0),
        );
    }
    for update in updates {
        let m = &update.message;
        let sender = m.sender.clone();
        let name = status_name(m);
        list = list.child(
            row()
                .key(format!("status-author-{sender}"))
                .w_full()
                .gap(12.0)
                .padding(if compact(s) { 6.0 } else { 10.0 })
                .center_y()
                .radius(12.0)
                .press(MINT.alpha(0.09))
                .focusable(true)
                .press_on_return()
                .hover(Color::WHITE.alpha(0.04))
                .role("button")
                .label(super::locale::format(
                    "View status from {name}",
                    &[("name", name.clone())],
                ))
                .on_press(move |s: &mut State| s.open_story(&sender))
                .child(
                    el().size(46.0, 46.0)
                        .radius(23.0)
                        .border(2.0, if update.viewed { MUTED } else { MINT })
                        .center()
                        .child(media::avatar(s, &m.sender, &name, 0, 38.0).clip_rounded(19.0)),
                )
                .child(
                    col()
                        .gap(5.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(title(&name, 13.0).truncate().help_when_truncated(name))
                        .child(label(super::times::chat_date(m.timestamp), 11.0, MUTED)),
                ),
        );
    }
    list
}

/// The status pane: every active status update as a group conversation, oldest
/// first, each with its author, content and time.
pub(super) fn feed(s: &State) -> El {
    let count = s.snapshot.statuses.len();
    let unseen = s
        .snapshot
        .statuses
        .iter()
        .filter(|u| !u.viewed && !u.message.from_me)
        .count();
    let dense = compact(s);
    let inset = if dense { 15.0 } else { 24.0 };
    let badge = if dense { 32.0 } else { 39.0 };
    let header = row()
        .w_full()
        .h(density(s, 76.0, 48.0))
        .px(inset)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], BORDER)
        .child(
            el().size(badge, badge)
                .radius(12.0)
                .fill(MINT.alpha(0.10))
                .border(1.0, MINT.alpha(0.08))
                .center()
                .child(icon(&STATUS, 22.0).color(MINT)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(if dense { 1.0 } else { 4.0 })
                .child(title(super::locale::tr("Status"), 16.0).truncate())
                .child(label(
                    if unseen == 1 {
                        locale::tr("1 unseen update")
                    } else if unseen > 1 {
                        super::locale::format(
                            "{count} unseen updates",
                            &[("count", unseen.to_string())],
                        )
                    } else {
                        super::locale::tr("Updates from your contacts")
                    },
                    11.0,
                    MUTED,
                )),
        );
    let body = if count == 0 {
        col()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .center()
            .gap(18.0)
            .child(icon(&STATUS, 56.0).color(MINT))
            .child(label(
                super::locale::tr("No status updates yet"),
                14.0,
                MUTED,
            ))
    } else {
        col()
            .key("status-feed")
            .instant_changes()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(rune::ScrollSpec { stick_bottom: true })
            .scroll_anchor()
            .child(
                col()
                    .key("status-feed-rows")
                    .instant_changes()
                    .w_full()
                    .px(inset)
                    .py(if dense { 8.0 } else { 16.0 })
                    .growth(rune::GrowthSpec::default())
                    .virtual_rows(
                        count,
                        124.0,
                        |s: &State, i| {
                            let m = &s.snapshot.statuses[i].message;
                            format!("status-{}-{}", m.sender, m.id).into()
                        },
                        |s: &State, i| feed_row(s, i),
                    )
                    .on_visible_rows(|s: &mut State, range| {
                        s.request_status_media(range);
                        false
                    }),
            )
    };
    col()
        .grow(1.0)
        .min_w(0.0)
        .w_full()
        .h_full()
        .on_layout(|s: &mut State, bounds| s.chat_bounds = bounds)
        .child(header)
        .child(body)
}

impl State {
    fn request_status_media(&mut self, range: std::ops::Range<usize>) {
        let visible: Vec<Message> = self
            .snapshot
            .statuses
            .get(range.start.saturating_sub(2)..(range.end + 2).min(self.snapshot.statuses.len()))
            .unwrap_or_default()
            .iter()
            .map(|u| u.message.clone())
            .collect();
        for m in visible {
            self.request_avatar(&m.sender, m.sender_photo_version);
            self.request_thumbnail(&m);
        }
        self.update_animations();
    }
}

fn feed_row(s: &State, index: usize) -> El {
    let statuses = &s.snapshot.statuses;
    let update = &statuses[index];
    let m = &update.message;
    let mut row = col().w_full().pb(14.0).gap(12.0);
    if index == 0
        || super::times::day(m.timestamp)
            != super::times::day(statuses[index - 1].message.timestamp)
    {
        row = row.child(row_day(s, m.timestamp).key("status-day"));
    }
    row.child(feed_bubble(s, update).key("status-content"))
}

fn feed_bubble(s: &State, update: &StatusUpdate) -> El {
    let m = &update.message;
    let mine = m.from_me;
    // The feed has no floating chat actions. Only the avatar and insets
    // compete with the update for space in a narrow pane.
    let insets = if compact(s) { 30.0 } else { 48.0 };
    let width = (s.chat_bounds[2] - insets - if mine { 0.0 } else { 39.0 }).clamp(160.0, 480.0);
    let name = if mine {
        super::locale::tr("My status")
    } else {
        m.sender_name.clone()
    };
    let (sender, id) = (m.sender.clone(), m.id.clone());
    let target = m.clone();
    let mut bubble = col()
        .on_secondary_press(move |s: &mut State, p, _| s.message_menu(target.clone(), p))
        .key(format!("status-bubble-{}-{}", m.sender, m.id))
        .max_w(width)
        .padding(13.0)
        .gap(8.0)
        .radius(15.0)
        .fill(if mine {
            MINT.alpha(0.135)
        } else {
            Color::WHITE.alpha(0.045)
        })
        .border(1.0, if mine { MINT.alpha(0.14) } else { BORDER })
        .hover(if mine {
            MINT.alpha(0.17)
        } else {
            Color::WHITE.alpha(0.07)
        })
        .role("button")
        .label(super::locale::format(
            "View status from {name}",
            &[("name", name.clone())],
        ))
        .help(super::locale::tr("Open in the status viewer"))
        .focusable(true)
        .press_on_return()
        .press(MINT.alpha(0.1))
        .on_press(move |s: &mut State| s.open_quoted_status(&sender, &id))
        .instant_changes();
    let mut heading = row().w_full().gap(8.0).center_y().child(
        title(&name, 12.0)
            .min_w(0.0)
            .truncate()
            .help_when_truncated(&name),
    );
    if !mine && !update.viewed {
        heading = heading.child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(MINT)
                .help(locale::tr("Not viewed yet")),
        );
    }
    bubble =
        bubble.child(heading.child(el().grow(1.0)).child(
            label(clock(m.timestamp), 10.0, MUTED).help(super::times::day_label(m.timestamp)),
        ));
    if let Some(at) = m.deleted_at {
        bubble = bubble.child(
            label(super::times::deleted_label(m.timestamp, at), 10.0, MUTED)
                .help(super::times::day_label(at)),
        );
    }
    match m.kind.as_str() {
        "image" | "video" => {
            bubble = bubble.child(media::thumbnail(s, m));
            if !m.text.is_empty() {
                bubble = bubble.child(super::links::message_text(m, 14.0));
            }
        }
        "audio" => {
            bubble = bubble.child(super::audio::view(s, m, width - 26.0));
        }
        _ => {
            let mut text = col()
                .w_full()
                .min_w((width - 26.0).min(220.0))
                .padding(16.0)
                .radius(10.0)
                .center()
                .child(super::links::text(&m.text, 16.0).center());
            text = match m.background_argb {
                Some(argb) => text.fill(story_background(argb)),
                None => text.fill(Color::WHITE.alpha(0.04)),
            };
            bubble = bubble.child(text);
        }
    }
    let mut line = row().w_full().gap(9.0).center_y();
    if mine {
        line = line.child(el().grow(1.0));
    } else {
        line = line.child(el().self_start().mt(2.0).child(media::avatar(
            s,
            &m.sender,
            &name,
            m.sender_photo_version,
            30.0,
        )));
    }
    line = line.child(bubble);
    if !mine {
        line = line.child(el().grow(1.0));
    }
    line
}

fn image_key(m: &Message) -> String {
    AssetRequest::Image {
        chat: m.chat.clone(),
        sender: m.sender.clone(),
        id: m.id.clone(),
    }
    .key()
}

/// Snapshots are oldest first. Schedule one local wake so an offline
/// desktop also drops expired items without waiting for another snapshot.
pub(super) fn sync_statuses(s: &mut State, tx: &mut Tx) {
    const EXPIRY: rune::WakeKey = rune::WakeKey::new(1);
    if let Some(first) = s.snapshot.statuses.first() {
        tx.wake_after_key(EXPIRY, first.remaining());
    } else {
        tx.cancel_wake(EXPIRY);
    }

    s.close_expired_status_menu();
    // The viewer owns a copy of the queue. Drop expired or newly locked
    // entries from both directions, preserving playback of the current item.
    let Some(story) = &mut s.story else { return };
    let active: std::collections::HashSet<_> = s
        .snapshot
        .statuses
        .iter()
        .map(|u| (&u.message.sender, &u.message.id))
        .collect();
    let current = &story.queue[story.index].message;
    let key = (current.sender.clone(), current.id.clone());
    story
        .queue
        .retain(|u| active.contains(&(&u.message.sender, &u.message.id)));
    if let Some(index) = story
        .queue
        .iter()
        .position(|u| u.message.sender == key.0 && u.message.id == key.1)
    {
        story.index = index;
    } else {
        s.close_story();
    }
}

pub(super) fn expire(s: &mut State, tx: &mut Tx) -> bool {
    let Some(first) = s.snapshot.statuses.first() else {
        return false;
    };
    let now = crate::model::now();
    if first.expires_at() > now {
        return false;
    }
    s.snapshot.statuses.retain(|u| u.expires_at() > now);
    sync_statuses(s, tx);
    true
}

pub(super) fn poll(s: &mut State, elapsed: f64, tx: &mut Tx) -> bool {
    let Some(story) = &s.story else {
        return false;
    };
    let m = story.queue[story.index].message.clone();
    let paused = story.paused
        || s.context_menu.is_some()
        || s.media_menu.is_some()
        || !s.focused
        || story.reply.focused
        || !story.reply.text.is_empty()
        || story.replying;
    let player = if m.kind == "video" {
        s.video.as_ref()
    } else {
        s.voice.as_ref().and_then(|v| v.player.as_ref())
    };
    let status = player.map(|p| p.status());
    if let Some(player) = player
        && let Some(status) = &status
        && !status.loading
        && status.error.is_none()
        && !status.ended
        && status.playing == paused
    {
        player.toggle();
    }
    let picture = (m.kind == "image").then(|| media::picture_state(s, &image_key(&m)));
    let failed = if let Some(picture) = picture {
        picture == media::PictureState::Unavailable
    } else if m.kind == "video" {
        s.video_error.is_some() || status.as_ref().is_some_and(|p| p.error.is_some())
    } else {
        s.voice.as_ref().is_some_and(|v| v.error.is_some())
            || status.as_ref().is_some_and(|p| p.error.is_some())
    };
    let ready = match m.kind.as_str() {
        "image" => picture == Some(media::PictureState::Ready),
        "video" => status
            .as_ref()
            .is_some_and(|p| p.has_frame && p.error.is_none()),
        "audio" => status
            .as_ref()
            .is_some_and(|p| !p.loading && p.error.is_none()),
        _ => true,
    };
    let story = s.story.as_mut().unwrap();
    let delta = story
        .last_tick
        .map_or(0.0, |last| (elapsed - last).clamp(0.0, 0.25));
    story.last_tick = Some(elapsed);
    if failed && !paused {
        story.elapsed += delta;
        if story.elapsed >= 3.0 {
            s.step_story(true);
        }
        tx.wake_after(std::time::Duration::from_millis(100));
        return true;
    }
    if !ready || paused {
        return false;
    }
    if !story.marked {
        story.marked = true;
        for update in &mut s.snapshot.statuses {
            if update.message.sender == m.sender && update.message.id == m.id {
                update.viewed = true;
            }
        }
        let _ =
            s.tx.send(Command::ViewStatus(m.sender.clone(), m.id.clone()));
    }
    story.elapsed += delta;
    let done = if let Some(status) = status {
        status.ended
    } else {
        story.elapsed >= text_duration(&m)
    };
    if done {
        s.step_story(true);
    }
    tx.wake_after(std::time::Duration::from_millis(100));
    true
}

fn text_duration(m: &Message) -> f64 {
    if m.kind == "image" {
        5.0
    } else {
        (m.text.chars().count() as f64 / 18.0).clamp(5.0, 15.0)
    }
}

fn story_channel(value: u32) -> f32 {
    let value = value as f32 / 255.0;
    let linear = if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    };
    linear * 0.5
}

// Bright author-selected backgrounds also carry pale text and mint links.
// Bound their luminance without changing the hue of the original color.
fn story_background(argb: u32) -> Color {
    let r = story_channel((argb >> 16) & 255);
    let g = story_channel((argb >> 8) & 255);
    let b = story_channel(argb & 255);
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let factor = 0.08 / luminance.max(0.08);
    Color {
        r: r * factor,
        g: g * factor,
        b: b * factor,
        a: 1.0,
    }
}

pub(super) fn viewer(s: &State) -> Option<El> {
    let story = s.story.as_ref()?;
    let m = &story.queue[story.index].message;
    let player = if m.kind == "video" {
        s.video.as_ref()
    } else {
        s.voice.as_ref().and_then(|v| v.player.as_ref())
    };
    let status = player.map(|p| p.status());
    let progress = status
        .as_ref()
        .map_or(story.elapsed / text_duration(m), |p| {
            p.duration.map_or(0.0, |d| p.position / d.max(0.1))
        })
        .clamp(0.0, 1.0);
    // Slides stay contiguous by author even when an expired item is removed.
    let group = story.queue[story.index].group;
    let start = story.queue.partition_point(|slide| slide.group < group);
    let end = story.queue.partition_point(|slide| slide.group <= group);
    let mut bars = row()
        .key("story-progress")
        .w_full()
        .gap((100.0 / (end - start) as f32).min(4.0));
    for i in start..end {
        let amount = if i < story.index {
            1.0
        } else if i == story.index {
            progress
        } else {
            0.0
        };
        bars = bars.child(
            el().grow(1.0)
                .h(3.0)
                .radius(2.0)
                .fill(Color::WHITE.alpha(0.2))
                .child(
                    el().w_frac(amount as f32)
                        .h_full()
                        .radius(2.0)
                        .fill(Color::WHITE),
                ),
        );
    }
    let name = if m.from_me {
        super::locale::tr("My status")
    } else {
        m.sender_name.clone()
    };
    let target = m.clone();
    let mut display = el()
        .on_secondary_press(move |s: &mut State, p, _| s.message_menu(target.clone(), p))
        .key(format!("story-content-{}-{}", m.sender, m.id))
        .transition(rune::Transition::opacity())
        .transition_motion(rune::tok::motion::SNAP, rune::Anim::INSTANT)
        .enter_in_instant()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .on_press(|s: &mut State| s.step_story(true))
        .clip_rounded(16.0)
        .fill(Color {
            r: 0.015,
            g: 0.04,
            b: 0.06,
            a: 1.0,
        });
    match m.kind.as_str() {
        "image" => {
            let (surface, state) = media::picture_surface(s, m, display);
            display = match state {
                media::PictureState::Ready => surface,
                media::PictureState::Loading => {
                    surface.child(media::viewer_notice("Loading image…", None))
                }
                media::PictureState::Unavailable => {
                    let key = image_key(m);
                    let error = s.image_failures.get(&key).and_then(|(_, e)| e.as_deref());
                    surface.child(media::viewer_notice(
                        error.unwrap_or("Status media is unavailable"),
                        None,
                    ))
                }
            };
        }
        "video" => {
            let status = status.as_ref().cloned().unwrap_or_default();
            display = media::video_surface(s, m, &status, display);
            if let Some(error) = s.video_error.as_ref().or(status.error.as_ref()) {
                display = display.child(media::viewer_notice(error, None));
            } else if s.video.is_none() || status.loading {
                display = display.child(media::viewer_notice("Loading video…", None));
            }
        }
        "audio" => {
            display = display.child(super::audio::view(s, m, super::audio::TRANSCRIPT_WIDTH));
        }
        _ => {
            if let Some(argb) = m.background_argb {
                display = display.fill(story_background(argb));
            }
            display = display
                .padding(28.0)
                .child(super::links::text(&m.text, 24.0).center());
        }
    }
    let mut card = col()
        .key("story-card")
        .w_full()
        .max_w(560.0)
        .h_full()
        .gap(12.0)
        .padding(18.0)
        .radius(22.0)
        .fill(PANEL.alpha(0.99))
        .border(1.0, BORDER)
        .on_press(|_: &mut State| {})
        .child(bars)
        .child(
            row()
                .key("story-header")
                .w_full()
                .gap(10.0)
                .center_y()
                .child(media::avatar(s, &m.sender, &name, 0, 34.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(title(&name, 14.0).truncate().help_when_truncated(&name))
                        .child(label(super::times::chat_date(m.timestamp), 11.0, MUTED)),
                )
                .child(
                    icon_button(
                        if story.paused {
                            &super::audio::PLAY
                        } else {
                            &super::audio::PAUSE
                        },
                        if story.paused {
                            "Resume status"
                        } else {
                            "Pause status"
                        },
                        |s, _| s.pause_story(),
                    )
                    // A modal normally focuses its first text field, which pauses playback.
                    .focusable(true)
                    .autofocus()
                    .help_keys([locale::tr("Space")]),
                )
                .child(
                    icon_button(&glyphs::CLOSE, "Close status", |s, _| s.close_story())
                        .focusable(true)
                        .help_keys(["Esc"]),
                ),
        )
        .child(display);
    if matches!(m.kind.as_str(), "image" | "video") && !m.text.is_empty() {
        let target = m.clone();
        card = card.child(
            col()
                .on_secondary_press(move |s: &mut State, p, _| s.message_menu(target.clone(), p))
                .key(format!("story-caption-{}", m.id))
                .max_h(96.0)
                .w_full()
                .scroll_edge_fade(6.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(super::links::text(&m.text, 14.0)),
        );
    }
    if m.kind == "audio"
        && let Some(error) = status.as_ref().and_then(|p| p.error.as_ref())
    {
        card = card.child(
            label(super::locale::tr(error), 12.0, MUTED)
                .key("story-audio-error")
                .wrap(),
        );
    }
    if let Some(at) = m.deleted_at {
        card = card.child(
            label(super::times::deleted_label(m.timestamp, at), 12.0, MUTED).key("story-deleted"),
        );
    }
    if !m.from_me && m.deleted_at.is_none() {
        let enabled =
            s.snapshot.connection.phase == crate::model::Phase::Connected && !story.replying;
        let edit = rune::text_input(&story.reply, super::locale::style(13.0, 450.0))
            .key("status-reply-input")
            .disabled(!enabled)
            .label(locale::tr("Reply to this status…"))
            .wrap_anywhere()
            .w_full()
            .color(INK)
            .placeholder(
                super::locale::tr(if enabled {
                    "Reply to this status…"
                } else if story.replying {
                    "Sending…"
                } else {
                    "Connect to reply to status"
                }),
                MUTED,
            )
            .caret(INK, kit().selection());
        let edit = if enabled {
            edit.on_edit(|s: &mut State| &mut s.story.as_mut().unwrap().reply)
                .on_submit(|s: &mut State, _| s.send_status_reply(None))
        } else {
            edit
        };
        let ready = enabled && !story.reply.text.trim().is_empty();
        card = card.child(
            row()
                .key("status-reply")
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    rune::auto_grow(edit, 1, 3)
                        .grow(1.0)
                        .min_w(0.0)
                        .padding(10.0)
                        .radius(12.0)
                        .fill(Color::WHITE.alpha(0.05))
                        .border(
                            1.0,
                            if enabled && story.reply.focused {
                                MINT.alpha(0.55)
                            } else {
                                CONTROL_BORDER
                            },
                        ),
                )
                .child(send_button("Send status reply", &SEND, ready, |s, _| {
                    s.send_status_reply(None)
                })),
        );
        let mut quick = row().key("status-quick-replies").gap(10.0).center();
        for emoji in ["❤️", "😂", "🔥", "👏", "😮", "😢"] {
            quick = quick.child(
                el().size(36.0, 32.0)
                    .center()
                    .radius(10.0)
                    .hover(Color::WHITE.alpha(0.06))
                    .role("button")
                    .label(super::locale::format(
                        "Reply with {emoji}",
                        &[("emoji", emoji.into())],
                    ))
                    .focusable(true)
                    .press_on_return()
                    .press(MINT.alpha(0.14))
                    .disabled(!enabled)
                    .opacity(if enabled { 1.0 } else { 0.45 })
                    .on_press(move |s: &mut State| s.send_status_reply(Some(emoji)))
                    .child(label(emoji, 21.0, INK)),
            );
        }
        card = card.child(quick);
        if story.reply_error {
            card = card.child(
                label(
                    super::locale::tr("Could not send status reply. Try again."),
                    12.0,
                    MUTED,
                )
                .key("story-reply-error")
                .role("alert")
                .wrap(),
            );
        }
        if story.replied {
            card = card.child(
                label(super::locale::tr("Reply sent"), 12.0, MINT)
                    .key("story-replied")
                    .role("status"),
            );
        }
    }
    let previous = icon_button(&glyphs::CHEVRON_LEFT, "Previous status", |s, _| {
        s.step_story(false)
    })
    .key("story-previous")
    .focusable(true)
    .size(44.0, 44.0)
    .radius(22.0)
    .help_keys(["←"]);
    let next = icon_button(
        &glyphs::CHEVRON_RIGHT,
        if story.index + 1 == story.queue.len() {
            "Close status"
        } else {
            "Next status"
        },
        |s, _| s.step_story(true),
    )
    .key("story-next")
    .focusable(true)
    .size(44.0, 44.0)
    .radius(22.0)
    .help_keys(["→"]);
    Some(
        el().key("status-viewer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(20.0)
            .fill(Color::BLACK.alpha(0.88))
            .center()
            .role("dialog")
            .label(super::locale::tr("Status viewer"))
            .modal(false, |s: &mut State| {
                if s.context_menu.is_some() || s.media_menu.is_some() {
                    s.close_context_menu()
                } else {
                    s.close_story()
                }
            })
            .on_press(|s: &mut State| s.close_story())
            .child(
                row()
                    .w_full()
                    .h_full()
                    .center()
                    .gap(18.0)
                    .child(previous)
                    .child(dialog_entrance(card))
                    .child(next),
            ),
    )
}
