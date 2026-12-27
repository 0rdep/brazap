use super::{State, view::*};
use crate::{assets::AssetRequest, model::Message};
use rune::{El, SurfaceFit, col, el, icon, row};
use rune_kit::glyphs;

pub(super) const DOWNLOAD: rune::Icon = rune::Icon {
    name: "save-original",
    view: 24.0,
    body: r#"<path d="M12 3v12m-5-5 5 5 5-5M4 16v5h16v-5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) fn avatar_key(jid: &str, version: i64) -> String {
    format!("avatar:{jid}:{version}")
}
pub(super) fn thumbnail_key(m: &Message) -> String {
    let has_media = m.kind != "video" && m.has_media;
    format!("thumb:{}:{}:{}:{has_media}", m.chat, m.sender, m.id)
}
pub(super) fn video_poster_key(m: &Message) -> String {
    format!("video-poster:{}:{}:{}", m.chat, m.sender, m.id)
}
pub(super) fn display_thumbnail_key(s: &State, m: &Message) -> String {
    if m.kind == "video" {
        let key = video_poster_key(m);
        if s.images
            .get(&key)
            .is_some_and(|image| image.error().is_none())
        {
            return key;
        }
    }
    thumbnail_key(m)
}
/// The picker's copy of a sticker, which a sticker being sent shows until its own loads.
fn sticker_key(m: &Message) -> Option<String> {
    (m.kind == "sticker")
        .then_some(m.sticker_hash.as_ref())
        .flatten()
        .map(|hash| format!("sticker:{hash}"))
}

pub(super) fn animated_thumbnail_key(s: &State, m: &Message) -> Option<String> {
    let thumb = display_thumbnail_key(s, m);
    if s.animations.contains(&thumb) {
        return Some(thumb);
    }
    sticker_key(m).filter(|key| s.animations.contains(key))
}

pub(super) fn avatar(s: &State, jid: &str, name: &str, _version: i64, size: f32) -> El {
    let base = el()
        .size(size, size)
        .radius(size * 0.32)
        .fill(MINT.alpha(0.10))
        .border(1.0, MINT.alpha(0.08))
        .center()
        .clip_rounded(size * 0.32);
    if let Some(image) = s.avatars.get(jid).filter(|image| image.error().is_none()) {
        base.pixels_fit(image.pixels(), SurfaceFit::Fill)
    } else {
        let initials: String = if name.starts_with('+') {
            name.chars()
                .filter(|c| c.is_ascii_digit())
                .rev()
                .take(2)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        } else {
            // Words only: a "-" or "|" between words is not an initial.
            name.split_whitespace()
                .filter_map(|p| p.chars().next())
                .filter(|c| !c.is_ascii_punctuation())
                .take(2)
                .collect()
        };
        base.child(label(initials.to_uppercase(), size * 0.32, MINT))
    }
}

pub(super) fn sender_avatar(s: &State, message: &Message) -> El {
    let contact = message.clone();
    let name = if message.sender_name.starts_with('+') {
        message.sender_name.clone()
    } else {
        message.sender_name.trim().chars().take(1).collect()
    };
    el().size(30.0, 30.0)
        .radius(15.0)
        .clip_rounded(15.0)
        .self_start()
        .mt(2.0)
        .help(&message.sender_name)
        .role("button")
        .label(super::locale::format(
            "View {name}",
            &[("name", message.sender_name.clone())],
        ))
        .on_press(move |s: &mut State| {
            let key = format!(
                "profile:{}:{}",
                contact.sender, contact.sender_photo_version
            );
            s.request_asset(
                key,
                AssetRequest::Profile {
                    jid: contact.sender.clone(),
                },
            );
            s.contact = Some(contact.clone());
        })
        .child(avatar(
            s,
            &message.sender,
            &name,
            message.sender_photo_version,
            30.0,
        ))
}

const MORE: rune::Icon = rune::Icon {
    name: "media-menu",
    view: 24.0,
    body: r#"<circle cx="5" cy="12" r="1.7" fill="currentColor"/><circle cx="12" cy="12" r="1.7" fill="currentColor"/><circle cx="19" cy="12" r="1.7" fill="currentColor"/>"#,
};

const PLAY: rune::Icon = rune::Icon {
    name: "play-video",
    view: 24.0,
    body: r#"<path d="m9 5 11 7-11 7Z" fill="currentColor"/>"#,
};
const PAUSE: rune::Icon = rune::Icon {
    name: "pause-video",
    view: 24.0,
    body: r#"<path d="M7 5h4v14H7zm7 0h4v14h-4z" fill="currentColor"/>"#,
};
const SOUND: rune::Icon = rune::Icon {
    name: "video-sound",
    view: 24.0,
    body: r#"<path d="M3 9h4l5-4v14l-5-4H3Zm12-1c3 2 3 6 0 8m3-11c5 4 5 10 0 14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
const MUTED_SOUND: rune::Icon = rune::Icon {
    name: "video-muted",
    view: 24.0,
    body: r#"<path d="M3 9h4l5-4v14l-5-4H3Zm13 0 6 6m0-6-6 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};

const PREVIOUS: rune::Icon = rune::Icon {
    name: "album-previous",
    view: 24.0,
    body: r#"<path d="m15 5-7 7 7 7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const NEXT: rune::Icon = rune::Icon {
    name: "album-next",
    view: 24.0,
    body: r#"<path d="m9 5 7 7-7 7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

impl State {
    /// Opens the album item before or after the one in the viewer.
    pub(super) fn step_viewer(&mut self, forward: bool) -> bool {
        let Some(current) = self.viewer.clone() else {
            return false;
        };
        let items: Vec<Message> = album_items(self, &current).into_iter().cloned().collect();
        let Some(at) = items.iter().position(|item| item.id == current.id) else {
            return false;
        };
        let next = if forward {
            at + 1
        } else {
            match at.checked_sub(1) {
                Some(at) => at,
                None => return false,
            }
        };
        match items.get(next) {
            Some(item) => {
                self.open_image(item.clone());
                true
            }
            None => false,
        }
    }
}

fn available_media_width(s: &State, message: &Message) -> f32 {
    let actions = if s.forwarding.is_some() { 37.0 } else { 113.0 };
    let avatar = if !message.from_me && message.chat.ends_with("@g.us") {
        39.0
    } else {
        0.0
    };
    (s.chat_bounds[2] - 48.0 - 26.0 - actions - avatar).max(96.0)
}

pub(super) fn thumbnail(s: &State, message: &Message) -> El {
    let available = available_media_width(s, message);
    if message.kind == "sticker" {
        return sticker_tile(s, message, available.min(192.0));
    }
    let max_width = available.min(280.0);
    let max_height = 320.0_f32;
    let thumb = display_thumbnail_key(s, message);
    let dimensions = s
        .image_sizes
        .get(&thumb)
        .copied()
        .or_else(|| s.images.get(&thumb).and_then(|image| image.size()));
    let (w, h) = match dimensions.filter(|[w, h]| *w > 0 && *h > 0) {
        Some([w, h]) => {
            let scale = (max_width / w as f32).min(max_height / h as f32).min(1.0);
            (w as f32 * scale, h as f32 * scale)
        }
        None => (max_width, 180.0),
    };
    tile(s, message, w, h, "chat").instant_changes()
}

fn sticker_tile(s: &State, message: &Message, side: f32) -> El {
    // Keep the layout independent of the size of the decoded preview.
    let tile = tile(s, message, side, side, "chat").instant_changes();
    if !message.sticker_sound {
        return tile;
    }
    let m = message.clone();
    let on = s.sticker_sound_on(message);
    let name = if on {
        "Mute sticker"
    } else {
        "Play sticker sound"
    };
    let button = (side - 8.0).min(30.0);
    tile.child(
        el().key(format!("sticker-sound-{}-{}", message.sender, message.id))
            .absolute(side - button - 4.0, side - button - 4.0)
            .size(button, button)
            .radius(button / 2.0)
            .center()
            .fill(rune::Color::BLACK.alpha(if on { 0.7 } else { 0.5 }))
            .border(1.0, MINT.alpha(if on { 0.6 } else { 0.0 }))
            .hover(rune::Color::BLACK.alpha(0.75))
            .cursor(rune::Cursor::Pointer)
            .role("button")
            .label(super::locale::tr(name))
            .help(super::locale::tr(name))
            .on_press(move |s: &mut State| s.toggle_sticker_sound(m.clone()))
            .child(
                icon(if on { &SOUND } else { &MUTED_SOUND }, 16.0).color(if on {
                    MINT
                } else {
                    INK
                }),
            ),
    )
}

/// Stickers sent one after another share a bubble, up to three side by side.
const STICKERS_PER_ROW: usize = 3;

fn joins_stickers(previous: &Message, next: &Message) -> bool {
    previous.kind == "sticker"
        && next.kind == "sticker"
        && previous.chat == next.chat
        && previous.sender == next.sender
        && previous.from_me == next.from_me
        && next.quote.is_none()
        && next.timestamp.abs_diff(previous.timestamp) <= 300
        && super::times::day(previous.timestamp) == super::times::day(next.timestamp)
}

/// The timeline range of the sticker row that holds `index`.
pub(super) fn sticker_row_range(s: &State, index: usize) -> Option<std::ops::Range<usize>> {
    let timeline = &s.timeline;
    if timeline.get(index)?.kind != "sticker" {
        return None;
    }
    let mut first = index;
    while first > 0 && joins_stickers(&timeline[first - 1], &timeline[first]) {
        first -= 1;
    }
    let mut last = index;
    while last + 1 < timeline.len() && joins_stickers(&timeline[last], &timeline[last + 1]) {
        last += 1;
    }
    let start = first + (index - first) / STICKERS_PER_ROW * STICKERS_PER_ROW;
    Some(start..(start + STICKERS_PER_ROW).min(last + 1))
}

/// All the items drawn by a visible sticker row need a thumbnail and playback.
pub(super) fn include_grouped_stickers(
    s: &State,
    mut range: std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    if !range.is_empty() {
        if let Some(group) = sticker_row_range(s, range.start) {
            range.start = group.start;
        }
        if let Some(group) = sticker_row_range(s, range.end - 1) {
            range.end = group.end;
        }
    }
    range
}

/// The stickers of a row, side by side; a single sticker keeps its usual size.
pub(super) fn sticker_row(s: &State, message: &Message) -> El {
    let index = s
        .timeline
        .iter()
        .position(|m| m.id == message.id && m.sender == message.sender && m.chat == message.chat);
    let range = index.and_then(|index| sticker_row_range(s, index));
    match range {
        Some(range) if range.len() > 1 => {
            let gap = 6.0;
            let gaps = (range.len() - 1) as f32 * gap;
            let side = ((available_media_width(s, message) - gaps) / range.len() as f32).min(128.0);
            let mut stickers = row().gap(gap);
            for item in &s.timeline[range] {
                stickers = stickers.child(sticker_tile(s, item, side));
            }
            stickers
        }
        _ => thumbnail(s, message),
    }
}

/// Whether two messages are items of the same album.
pub(super) fn same_album(a: &Message, b: &Message) -> bool {
    a.album.is_some() && a.album == b.album && a.chat == b.chat && a.sender == b.sender
}

/// An album's items in timeline order.
pub(super) fn album_items<'a>(s: &'a State, message: &Message) -> Vec<&'a Message> {
    s.timeline
        .iter()
        .filter(|m| same_album(m, message) && matches!(m.kind.as_str(), "image" | "video"))
        .collect()
}

/// A grouped bubble should never hide a failure or say it was sent while one
/// of its items is still queued.
pub(super) fn grouped_status<'a>(s: &'a State, message: &'a Message) -> &'a str {
    let mut status = message.status.as_str();
    let mut include = |item: &'a Message| match (status, item.status.as_str()) {
        ("failed", _) => {}
        (_, "failed") => status = "failed",
        (_, "sending") => status = "sending",
        _ => {}
    };
    if message.album.is_some() {
        album_items(s, message).into_iter().for_each(&mut include);
    } else if message.kind == "sticker"
        && let Some(index) = s
            .timeline
            .iter()
            .position(|item| item.id == message.id && item.from_me)
        && let Some(range) = sticker_row_range(s, index)
    {
        s.timeline[range].iter().for_each(include);
    }
    status
}

/// Photos and videos sent together, as phones show them: two side by side,
/// three as a pair over a wide one, four or more as a grid whose last tile
/// counts the rest. Each opens the viewer, which steps through the album.
pub(super) fn album(s: &State, message: &Message) -> El {
    let items = album_items(s, message);
    if items.len() < 2 {
        return thumbnail(s, message);
    }
    let gap = 3.0;
    let cell = 136.0;
    let pair = |a: &Message, b: &Message, h: f32| {
        row()
            .gap(gap)
            .child(tile(s, a, cell, h, "album"))
            .child(tile(s, b, cell, h, "album"))
    };
    let grid = col()
        .key(format!(
            "album-{}",
            message.album.as_deref().unwrap_or_default()
        ))
        .gap(gap);
    match items.as_slice() {
        [a, b] => grid.child(pair(a, b, cell * 1.35)),
        [a, b, c] => {
            grid.child(pair(a, b, cell))
                .child(tile(s, c, cell * 2.0 + gap, cell, "album"))
        }
        [a, b, c, d, rest @ ..] => {
            let mut last = tile(s, d, cell, cell, "album");
            if !rest.is_empty() {
                last = last.child(
                    el().absolute(0.0, 0.0)
                        .size(cell, cell)
                        .radius(10.0)
                        .center()
                        .fill(rune::Color::BLACK.alpha(0.55))
                        .child(title(format!("+{}", rest.len()), 26.0)),
                );
            }
            grid.child(pair(a, b, cell)).child(
                row()
                    .gap(gap)
                    .child(tile(s, c, cell, cell, "album"))
                    .child(last),
            )
        }
        _ => thumbnail(s, message),
    }
}

pub(super) fn tile(s: &State, message: &Message, w: f32, h: f32, scope: &str) -> El {
    let pending = s.media_send_pending(message);
    let fallback = sticker_key(message);
    let thumb = display_thumbnail_key(s, message);
    let image = s
        .images
        .get(&thumb)
        .or_else(|| fallback.as_ref().and_then(|key| s.images.get(key)))
        .filter(|image| image.error().is_none());
    let key = format!("media-{scope}-{}-{}", message.sender, message.id);
    let open = s.media_menu.as_ref().is_some_and(|(id, _)| id == &key);
    let m = message.clone();
    let context = message.clone();
    let mut preview = el()
        .on_secondary_press(move |s: &mut State, p, _| s.message_menu(context.clone(), p))
        .key(key.clone())
        .size(w, h)
        .radius(10.0)
        .center()
        .fill(if message.kind == "sticker" {
            rune::Color::TRANSPARENT
        } else {
            rune::Color::BLACK.alpha(0.14)
        })
        .role("button")
        .label(super::locale::tr(
            &(if message.kind == "video" {
                "Play video"
            } else {
                "Open image preview"
            }),
        ))
        .hover_group()
        .on_press_tx(move |s: &mut State, tx| {
            if !super::actions::selects_on_press(s, tx, &m) {
                s.open_image(m.clone());
            }
        });
    // Album tiles are cropped to their cell, as on phones.
    let fit = if scope == "album" {
        preview = preview.clip_rounded(10.0);
        SurfaceFit::Fill
    } else {
        SurfaceFit::Fit
    };
    if let Some(pixels) = animated_thumbnail_key(s, message)
        .as_deref()
        .and_then(|key| s.animations.pixels(key))
    {
        preview = preview.pixels_fit(pixels, fit);
    } else if let Some(image) = image {
        preview = preview.pixels_fit(image.pixels(), fit);
    } else {
        preview = preview.child(
            col()
                .gap(9.0)
                .center()
                .child(icon(&MEDIA, 26.0).color(MINT))
                .child(label(
                    super::locale::tr(
                        &(if s.image_failures.contains_key(&thumb) {
                            "Preview unavailable"
                        } else if pending {
                            if message.status == "failed" {
                                "Not sent"
                            } else {
                                "Sending"
                            }
                        } else if message.has_media {
                            "Loading preview…"
                        } else if message.kind == "video" {
                            "Play video"
                        } else {
                            "Downloading media…"
                        }),
                    ),
                    11.0,
                    MUTED,
                )),
        );
    }
    if message.kind == "video" && !pending {
        let play = message.clone();
        preview = preview.child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .role("button")
                .label(super::locale::tr("Play video"))
                .on_press_tx(move |s: &mut State, tx| {
                    if !super::actions::selects_on_press(s, tx, &play) {
                        s.open_image(play.clone());
                    }
                })
                .child(
                    el().size(48.0, 48.0)
                        .radius(24.0)
                        .center()
                        .fill(rune::Color::BLACK.alpha(0.65))
                        .border(1.0, rune::Color::WHITE.alpha(0.15))
                        .child(icon(&PLAY, 25.0).color(INK)),
                ),
        );
    }
    {
        let button_key = key.clone();
        let m = message.clone();
        preview = preview.child(
            el().key(format!("options-{key}"))
                .group_opacity(if open { 1.0 } else { 0.0 }, 1.0)
                .size(30.0, 30.0)
                .center()
                .radius(9.0)
                .fill(rune::Color::BLACK.alpha(0.65))
                .pin(None, Some(6.0), Some(6.0), None)
                .role("button")
                .label(super::locale::tr("Media options"))
                .help(super::locale::tr("Media options"))
                .on_press(move |s: &mut State| s.media_menu = Some((button_key.clone(), m.clone())))
                .child(icon(&MORE, 18.0).color(INK)),
        );
    }
    preview
}

pub(super) fn menu(s: &State) -> Vec<El> {
    super::context_menu::menu(s)
}

pub(super) fn viewer(s: &State) -> Option<El> {
    let message = s.viewer.as_ref()?;
    let (name, save, media) = if message.kind == "video" {
        ("Video preview", "Download video", video_viewer(s, message))
    } else {
        ("Image preview", "Save original", picture_viewer(s, message))
    };
    let header = viewer_header(s, message, name, save);
    let content = col()
        .w_full()
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .child(header);
    Some(viewer_shell(s, message, name, content.child(media)))
}

fn viewer_header(s: &State, message: &Message, name: &str, save_label: &str) -> El {
    let save = message.clone();
    let mut header = row().key("media-viewer-header").gap(10.0).center_y().child(
        title(
            super::locale::tr(if message.kind == "video" {
                "Video"
            } else {
                name
            }),
            16.0,
        )
        .min_w(0.0)
        .grow(1.0)
        .truncate(),
    );
    // An album's photos and videos are browsed in place: ←/→ or these buttons.
    let items = album_items(s, message);
    if items.len() > 1
        && let Some(at) = items.iter().position(|item| item.id == message.id)
    {
        header = header
            .child(
                icon_button(&PREVIOUS, "Previous", |s, _| {
                    s.step_viewer(false);
                })
                .focusable(true)
                .help_keys(["←"])
                .disabled(at == 0)
                .opacity(if at == 0 { 0.4 } else { 1.0 }),
            )
            .child(label(format!("{} / {}", at + 1, items.len()), 12.0, MUTED))
            .child(
                icon_button(&NEXT, "Next", |s, _| {
                    s.step_viewer(true);
                })
                .focusable(true)
                .help_keys(["→"])
                .disabled(at + 1 == items.len())
                .opacity(if at + 1 == items.len() { 0.4 } else { 1.0 }),
            );
    }
    header
        .child(
            icon_button(&DOWNLOAD, save_label, move |s, tx| {
                save_file(s, tx, save.clone())
            })
            .focusable(true),
        )
        .child(
            icon_button(&glyphs::CLOSE, "Close preview", |s, _| s.close_viewer())
                .focusable(true)
                .help_keys(["Esc"]),
        )
}

pub(super) fn image_request(message: &Message) -> AssetRequest {
    AssetRequest::Image {
        chat: message.chat.clone(),
        sender: message.sender.clone(),
        id: message.id.clone(),
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PictureState {
    #[default]
    Loading,
    Ready,
    Unavailable,
}

fn asset_pixels<'a>(s: &'a State, key: &str) -> Option<&'a rune::Pixels> {
    s.animations
        .pixels(key)
        .or_else(|| s.images.get(key).map(rune::Image::pixels))
}

pub(super) fn picture_state(s: &State, key: &str) -> PictureState {
    if asset_pixels(s, key).is_some_and(|pixels| {
        let (width, height) = pixels.size();
        width > 0 && height > 0
    }) {
        PictureState::Ready
    } else if s.image_failures.contains_key(key)
        || s.images
            .get(key)
            .is_some_and(|image| image.error().is_some())
    {
        PictureState::Unavailable
    } else {
        PictureState::Loading
    }
}

pub(super) fn poll_picture(s: &mut State) -> bool {
    let Some(message) = s.viewer.as_ref().filter(|message| message.kind != "video") else {
        return false;
    };
    let state = picture_state(s, &image_request(message).key());
    if state == s.viewer_picture {
        return false;
    }
    s.viewer_picture = state;
    true
}

fn picture_viewer(s: &State, message: &Message) -> El {
    let target = message.clone();
    let display = el()
        .key("media-picture-display")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .fill(rune::Color::BLACK)
        .on_secondary_press(move |s: &mut State, p, _| s.message_menu(target.clone(), p));
    let (display, state) = zoomable(s, message, display);
    let display = match state {
        PictureState::Ready => display,
        PictureState::Loading => display.child(viewer_notice("Loading full image…", None)),
        PictureState::Unavailable => {
            let key = image_request(message).key();
            let error = s.image_failures.get(&key).and_then(|(_, e)| e.as_deref());
            display.child(viewer_notice(
                error.unwrap_or("Preview unavailable"),
                Some((message.clone(), "Retry image")),
            ))
        }
    };
    col()
        .key("media-picture-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(12.0)
        .child(display)
        .child(zoom_controls(
            s.viewer_zoom.scale,
            state == PictureState::Ready,
        ))
}

fn zoom_controls(scale: f32, ready: bool) -> El {
    let can_zoom_out = ready && scale > 1.001;
    let can_zoom_in = ready && scale < MAX_ZOOM;
    let percent = format!("{:.0}%", scale * 100.0);
    row()
        .key("picture-zoom")
        .center()
        .w_full()
        .gap(6.0)
        .child(
            icon_button(&glyphs::MINUS, "Zoom out", move |s, _| {
                if can_zoom_out {
                    s.viewer_zoom.zoom_center(0.8)
                }
            })
            .focusable(can_zoom_out)
            .disabled(!can_zoom_out)
            .opacity(if can_zoom_out { 1.0 } else { 0.45 }),
        )
        .child(
            el().size(76.0, 36.0)
                .radius(10.0)
                .center()
                .role("button")
                .label(super::locale::format(
                    "Zoom {percent} · Fit to window",
                    &[("percent", percent.clone())],
                ))
                .help(super::locale::tr("Fit to window"))
                .hover(rune::Color::WHITE.alpha(0.06))
                .press(MINT.alpha(0.12))
                .press_on_return()
                .focusable(can_zoom_out)
                .disabled(!can_zoom_out)
                .on_press(|s: &mut State| s.viewer_zoom.zoom_center(0.0))
                .child(label(
                    percent,
                    13.0,
                    if can_zoom_out { MINT } else { MUTED },
                )),
        )
        .child(
            icon_button(&glyphs::PLUS, "Zoom in", move |s, _| {
                if can_zoom_in {
                    s.viewer_zoom.zoom_center(1.25)
                }
            })
            .focusable(can_zoom_in)
            .disabled(!can_zoom_in)
            .opacity(if can_zoom_in { 1.0 } else { 0.45 }),
        )
}

/// The image viewer's zoom: the wheel or a pinch zooms about the pointer, a drag pans
/// while zoomed and a double click toggles between fitting and 2×.
#[derive(Clone, Copy, Debug)]
pub(super) struct Zoom {
    scale: f32,
    pan: [f32; 2],
    size: [f32; 2],
    /// The pan when the current drag began.
    grab: [f32; 2],
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pan: [0.0; 2],
            size: [0.0; 2],
            grab: [0.0; 2],
        }
    }
}

const MAX_ZOOM: f32 = 8.0;
/// A notched wheel reports 40 points per step; each step zooms by 20%.
const WHEEL_ZOOM: f32 = 0.004_558;

impl Zoom {
    fn zoom_center(&mut self, factor: f32) {
        self.zoom_at(factor, self.size[0] / 2.0, self.size[1] / 2.0);
    }

    /// Scale by `factor`, keeping the image point under (`x`, `y`) where it is.
    fn zoom_at(&mut self, factor: f32, x: f32, y: f32) {
        let scale = (self.scale * factor).clamp(1.0, MAX_ZOOM);
        let ratio = scale / self.scale;
        let [cx, cy] = [self.size[0] / 2.0, self.size[1] / 2.0];
        self.pan = [
            x - cx - ratio * (x - cx - self.pan[0]),
            y - cy - ratio * (y - cy - self.pan[1]),
        ];
        self.scale = scale;
        self.clamp();
    }
    fn clamp(&mut self) {
        for axis in 0..2 {
            let limit = (self.scale - 1.0) * self.size[axis] / 2.0;
            self.pan[axis] = self.pan[axis].clamp(-limit, limit);
        }
    }
}

fn zoomable(s: &State, message: &Message, display: El) -> (El, PictureState) {
    let zoom = s.viewer_zoom;
    let zoomed = zoom.scale > 1.001;
    let mut display = display
        .clip_rounded(8.0)
        .on_layout(|s: &mut State, [_, _, w, h]| {
            s.viewer_zoom.size = [w, h];
            s.viewer_zoom.clamp();
        })
        .on_wheel(|s: &mut State, e, _| {
            if e.dy != 0.0 {
                s.viewer_zoom.zoom_at((e.dy * WHEEL_ZOOM).exp(), e.x, e.y);
            }
            true
        })
        .on_magnify(|s: &mut State, e, _| {
            s.viewer_zoom.zoom_at(1.0 + e.delta, e.x, e.y);
            true
        })
        .on_double_press_tx(|s: &mut State, _| {
            let factor = if s.viewer_zoom.scale > 1.001 {
                0.0
            } else {
                2.0
            };
            s.viewer_zoom.zoom_center(factor);
        })
        .help(super::locale::tr("Scroll to zoom · Double-click to reset"));
    if zoomed {
        display = display
            .cursor(rune::Cursor::Grab)
            .on_drag(|s: &mut State, d, _| {
                let zoom = &mut s.viewer_zoom;
                if d.phase == rune::Phase::Down {
                    zoom.grab = zoom.pan;
                }
                zoom.pan = [zoom.grab[0] + d.dx, zoom.grab[1] + d.dy];
                zoom.clamp();
            });
    }
    let picture = el()
        .key("media-picture")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .animated_changes()
        .transition(rune::Transition::identity())
        .scale(zoom.scale)
        .offset(zoom.pan[0], zoom.pan[1])
        .motion(rune::tok::motion::SNAPPY);
    let (picture, state) = picture_surface(s, message, picture);
    (display.child(picture), state)
}

pub(super) fn picture_surface(s: &State, message: &Message, mut display: El) -> (El, PictureState) {
    let key = image_request(message).key();
    let state = picture_state(s, &key);
    if state != PictureState::Ready
        && let Some(poster) = asset_pixels(s, &thumbnail_key(message))
    {
        display = display.pixels_fit(poster, SurfaceFit::Fit);
    }
    if let Some(pixels) = asset_pixels(s, &key) {
        // Pending pixels paint nothing. Keep the decoded image in the same
        // slot and leave the thumbnail underneath until that slot is ready.
        display = display.child(
            el().key("media-original")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .transition(rune::Transition::identity())
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }
    (display, state)
}

fn video_viewer(s: &State, message: &Message) -> El {
    let status = s.video.as_ref().map(|v| v.status()).unwrap_or_default();
    let error = s.video_error.as_ref().or(status.error.as_ref());
    let target = message.clone();
    let mut display = el()
        .key("media-video-display")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(rune::Color::BLACK)
        .role("button")
        .label(super::locale::tr("Play or pause video"))
        .on_press(|s: &mut State| {
            if let Some(video) = &s.video {
                video.toggle();
            }
        })
        .on_secondary_press(move |s: &mut State, p, _| s.message_menu(target.clone(), p));
    display = video_surface(s, message, &status, display);
    if let Some(error) = error {
        display = display.child(viewer_notice(error, Some((message.clone(), "Retry video"))));
    } else if !status.has_frame {
        display = display.child(viewer_notice(
            if s.video.is_none() {
                "Preparing video…"
            } else {
                "Loading video…"
            },
            None,
        ));
    }
    let duration = status.duration.filter(|d| *d > 0.0).unwrap_or_default();
    let progress = if duration > 0.0 {
        (status.position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let seek = el()
        .key("video-seek")
        .w_full()
        .h(24.0)
        .center_y()
        .role("slider")
        .label(super::locale::tr("Video position"))
        .disabled(duration == 0.0)
        .range_value(status.position.clamp(0.0, duration), 0.0, duration)
        .range_step(5.0)
        .on_step(move |s: &mut State, step, _| {
            if let Some(video) = &s.video {
                video.seek((video.status().position + 5.0 * step as f64).clamp(0.0, duration));
            }
        })
        .help(super::locale::tr("Click or drag to seek"))
        .on_drag(|s: &mut State, d, _| {
            if d.phase == rune::Phase::Up
                && !d.cancelled()
                && let Some(video) = &s.video
                && let Some(duration) = video.status().duration
            {
                video.seek((d.x / d.w.max(1.0)).clamp(0.0, 1.0) as f64 * duration);
            }
        })
        .child(
            el().w_full()
                .h(4.0)
                .radius(2.0)
                .fill(rune::Color::WHITE.alpha(0.12))
                .child(el().w_frac(progress).h(4.0).radius(2.0).fill(MINT)),
        );
    col()
        .key("media-video-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(12.0)
        .child(display)
        .child(seek)
        .child(
            row()
                .center_y()
                .gap(12.0)
                .child(
                    icon_button(
                        if status.playing { &PAUSE } else { &PLAY },
                        if status.playing {
                            "Pause · Space"
                        } else if status.ended {
                            "Replay · Space"
                        } else {
                            "Play · Space"
                        },
                        |s, _| {
                            if let Some(video) = &s.video {
                                video.toggle();
                            }
                        },
                    )
                    .focusable(true)
                    .autofocus(),
                )
                .child(label(
                    format!(
                        "{} / {}",
                        clock(status.position),
                        status.duration.map(clock).unwrap_or_else(|| "–:––".into())
                    ),
                    12.0,
                    INK,
                ))
                .child(el().grow(1.0))
                .child(icon_button(
                    if status.muted { &MUTED_SOUND } else { &SOUND },
                    if status.muted { "Unmute" } else { "Mute" },
                    |s, _| {
                        if let Some(video) = &s.video {
                            video.toggle_mute();
                        }
                    },
                ))
                .child(volume_control(status.volume, status.muted)),
        )
}

pub(super) fn video_surface(
    s: &State,
    message: &Message,
    status: &crate::playback::Status,
    mut display: El,
) -> El {
    if !status.has_frame
        && let Some(poster) = asset_pixels(s, &display_thumbnail_key(s, message))
    {
        display = display.pixels_fit(poster, SurfaceFit::Fit);
    }
    if let Some(video) = &s.video {
        display = display.child(video.view().key("video-frame").absolute(0.0, 0.0));
    }
    display
}

pub(super) fn viewer_notice(text: &str, retry: Option<(Message, &'static str)>) -> El {
    let mut card = col()
        .max_w(420.0)
        .gap(10.0)
        .padding(14.0)
        .radius(10.0)
        .fill(rune::Color::BLACK.alpha(0.82))
        .child(label(super::locale::tr(text), 13.0, INK).wrap());
    if let Some((message, action)) = retry {
        card = card.child(button(action, move |s, _| s.open_image(message.clone())));
    }
    el().key("media-viewer-notice")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .padding(16.0)
        .center()
        .child(card)
}

fn viewer_shell(s: &State, message: &Message, name: &str, content: El) -> El {
    let [x, y, width, height] = preview_bounds(s);
    // Reserve one rectangle before any bytes arrive. A loading hint, an
    // error, or the actual image/video cannot change its dimensions.
    let (natural_w, natural_h, chrome) = if message.kind == "sticker" {
        (420.0, 420.0, 128.0)
    } else {
        (
            960.0,
            720.0,
            if message.kind == "video" {
                164.0
            } else {
                128.0
            },
        )
    };
    let max_width = (width - 64.0).max(240.0).min(1040.0);
    let max_height = (height - 56.0).max(chrome + 100.0);
    let scale = (max_width - 32.0).min(natural_w) / natural_w;
    let scale = scale.min((max_height - chrome) / natural_h).max(0.01);
    let card_width = (natural_w * scale + 32.0).max(280.0).min(max_width);
    let card_height = natural_h * scale + chrome;
    el().key("media-viewer")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .instant_changes()
        .transition(rune::Transition::identity())
        .fill(rune::Color::BLACK.alpha(0.78))
        .role("dialog")
        .label(super::locale::tr(name))
        .modal(false, |s: &mut State| {
            if s.context_menu.is_some() || s.media_menu.is_some() {
                s.close_context_menu();
            } else {
                s.close_viewer();
            }
        })
        .on_press(|s: &mut State| s.close_viewer())
        .child(
            // Keep the tint and border; live backdrop blur redraws the whole
            // window on every video frame.
            panel(content)
                .key("media-viewer-card")
                .fill(PANEL.alpha(1.0))
                .absolute(
                    x + (width - card_width) / 2.0,
                    y + (height - card_height) / 2.0,
                )
                .size(card_width, card_height)
                .on_press(|_: &mut State| {}),
        )
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn volume_control(volume: f64, muted: bool) -> El {
    let amount = if muted { 0.0 } else { volume as f32 };
    el().key("video-volume")
        .w(92.0)
        .h(24.0)
        .center_y()
        .role("slider")
        .label(super::locale::tr("Volume"))
        .help(super::locale::format(
            "{volume}% volume",
            &[("volume", format!("{:.0}", amount * 100.0))],
        ))
        .on_drag(|s: &mut State, d, tx| {
            if !d.cancelled() {
                if let Some(player) = &s.video {
                    player.set_volume((d.x / d.w.max(1.0)).clamp(0.0, 1.0) as f64);
                    tx.instant();
                }
            }
        })
        .on_step(|s: &mut State, step, _| {
            if let Some(player) = &s.video {
                player.set_volume((player.status().volume + step as f64 * 0.05).clamp(0.0, 1.0));
            }
        })
        .child(
            el().w_full()
                .h(4.0)
                .radius(2.0)
                .fill(rune::Color::WHITE.alpha(0.15))
                .child(el().w_frac(amount).h(4.0).radius(2.0).fill(MINT)),
        )
}
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn volume_control(_: f64, _: bool) -> El {
    el()
}
