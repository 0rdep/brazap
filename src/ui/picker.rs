use super::{Command, State, view::*};
use crate::{assets::AssetRequest, model::Message, stickers::Sticker};
use rune::{Color, El, Icon, Image, ScrollSpec, TextEdit, col, el, icon, row};
use rune_kit::{Placement, TextInput, glyphs};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::OnceLock,
};

const SMILE: Icon = Icon {
    name: "emoji-picker",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 14c2 3 6 3 8 0M8 9h.1M16 9h.1" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
const SYNC: Icon = Icon {
    name: "sticker-refresh",
    view: 24.0,
    body: r#"<path d="M3 12a9 9 0 0 1 9-9c2.5 0 4.9 1 6.7 2.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-9 9c-2.5 0-4.9-1-6.7-2.7L3 16M8 16H3v5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const GROUPS: [&str; 9] = [
    "Smileys & Emotion",
    "People & Body",
    "Animals & Nature",
    "Food & Drink",
    "Travel & Places",
    "Activities",
    "Objects",
    "Symbols",
    "Flags",
];
const GROUP_ICONS: [&str; 10] = ["😀", "👋", "🐻", "🍔", "🚗", "⚽", "💡", "🔣", "🏁", "◷"];
const ART: &[u8] = include_bytes!("../../assets/emoji/art.bin");
#[derive(Deserialize)]
struct Emoji {
    text: String,
    name: String,
    search: String,
    group: String,
    offset: usize,
    length: usize,
}
fn emojis() -> &'static [Emoji] {
    static CATALOG: OnceLock<Vec<Emoji>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../assets/emoji/index.json"))
            .expect("Bundled emoji catalog")
    })
}

pub(super) fn emoji_artwork(value: &str) -> Option<&'static [u8]> {
    let emoji = emojis().iter().find(|emoji| emoji.text == value)?;
    ART.get(emoji.offset..emoji.offset + emoji.length)
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Tab {
    #[default]
    Emoji,
    Stickers,
}

const STICKER_COLUMNS: usize = 4;
const FIRST_STICKER_ROWS: Range<usize> = 0..3;

#[derive(Deserialize)]
pub(super) struct Catalog {
    stickers: Vec<Sticker>,
    recent_emojis: Vec<String>,
}

#[derive(Default)]
pub(super) struct Panel {
    pub open: bool,
    pub for_attachment: bool,
    tab: Tab,
    query: TextEdit,
    rendered_query: String,
    category: usize,
    filter: usize,
    stickers: Vec<Sticker>,
    sticker_indices: Vec<usize>,
    sticker_version: u64,
    sticker_rows: Range<usize>,
    recent: Vec<String>,
    loading: bool,
    catalog_loaded: bool,
    syncing: bool,
    refresh_after_load: bool,
    error: Option<String>,
    target: Option<Message>,
    pub images: HashMap<usize, Image>,
    pub animation_keys: Vec<String>,
}
impl Panel {
    fn emoji_indices(&self) -> Vec<usize> {
        let query = self.query.text.trim().to_lowercase();
        if self.category == 9 && query.is_empty() {
            return self
                .recent
                .iter()
                .filter_map(|text| emojis().iter().position(|e| &e.text == text))
                .collect();
        }
        emojis()
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                if !query.is_empty() {
                    e.text == query || query.split_whitespace().all(|term| e.search.contains(term))
                } else {
                    self.category >= GROUPS.len() || e.group == GROUPS[self.category]
                }
            })
            .map(|(i, _)| i)
            .collect()
    }
    fn filter_stickers(&mut self) {
        let query = self.query.text.trim().to_lowercase();
        self.sticker_indices = self
            .stickers
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                (self.filter == 2
                    || (self.filter == 0 && s.recent_at > 0)
                    || (self.filter == 1 && s.favorite != 0))
                    && (query.is_empty()
                        || s.label.to_lowercase().contains(&query)
                        || s.emojis.contains(&query))
            })
            .map(|(i, _)| i)
            .collect();
        self.sticker_version = self.sticker_version.wrapping_add(1);
    }

    fn showing_stickers(&self) -> bool {
        self.open && self.tab == Tab::Stickers
    }
}
impl State {
    pub(super) fn open_picker(&mut self, tab: Tab, target: Option<Message>) {
        self.picker.open = true;
        self.picker.for_attachment = false;
        self.picker.tab = tab;
        self.picker.target = target;
        self.picker.query.clear();
        self.attachments_open = false;
        self.reaction_menu = None;
        if self.picker.recent.is_empty() && self.picker.category == 9 {
            self.picker.category = 0;
        }
        // Startup and app-state events keep the catalog in SQLite. A full
        // network sync is available separately, even if a local read is running.
        self.load_picker_catalog(false);
        self.picker.rendered_query.clear();
        self.warm_picker_from_top();
    }
    fn load_picker_catalog(&mut self, sync: bool) {
        let busy = if sync {
            &mut self.picker.syncing
        } else {
            &mut self.picker.loading
        };
        if *busy {
            return;
        }
        if self.tx.send(Command::Stickers(sync)).is_ok() {
            *busy = true;
            self.picker.error = None;
        }
    }

    pub(super) fn refresh_open_stickers(&mut self) {
        if self.picker.showing_stickers() {
            if self.picker.loading {
                self.picker.refresh_after_load = true;
            } else {
                self.load_picker_catalog(false);
            }
        }
    }

    pub(super) fn receive_stickers(&mut self, sync: bool, result: Result<Catalog, String>) -> bool {
        if sync {
            self.picker.syncing = false;
            match result {
                Ok(_) => self.refresh_open_stickers(),
                Err(error) => self.picker.error = Some(error),
            }
            return self.picker.showing_stickers();
        }
        self.picker.loading = false;
        let mut changed = self.picker.showing_stickers() && !self.picker.catalog_loaded;
        match result {
            Ok(catalog) => {
                self.picker.catalog_loaded = true;
                if self.picker.stickers != catalog.stickers {
                    self.picker.stickers = catalog.stickers;
                    self.picker.filter_stickers();
                    if self.picker.showing_stickers() {
                        self.warm_picker(self.picker.sticker_rows.clone());
                        changed = true;
                    }
                }
                if self.picker.recent != catalog.recent_emojis {
                    self.picker.recent = catalog.recent_emojis;
                    let showing_emoji = self.picker.open && self.picker.tab == Tab::Emoji;
                    changed |= showing_emoji;
                    if showing_emoji && self.picker.category == 9 {
                        self.warm_picker(0..12);
                    }
                }
            }
            Err(error) => {
                changed |= self.picker.error.as_ref() != Some(&error);
                self.picker.error = Some(error);
            }
        }
        if std::mem::take(&mut self.picker.refresh_after_load) {
            self.refresh_open_stickers();
        }
        changed
    }

    fn warm_picker_from_top(&mut self) {
        if self.picker.tab == Tab::Stickers {
            self.picker.filter_stickers();
            self.warm_picker(FIRST_STICKER_ROWS);
        } else {
            self.warm_picker(0..12);
        }
    }

    pub(super) fn warm_picker(&mut self, range: Range<usize>) -> bool {
        if !self.picker.open {
            return false;
        }
        if self.picker.tab == Tab::Stickers {
            let visible_end = range.end * STICKER_COLUMNS;
            let end = ((range.end + 1) * STICKER_COLUMNS).min(self.picker.sticker_indices.len());
            let start = (range.start * STICKER_COLUMNS).min(end);
            let mut animation_keys = Vec::new();
            for offset in start..end {
                let index = self.picker.sticker_indices[offset];
                let hash = self.picker.stickers[index].hash.clone();
                let key = format!("sticker:{hash}");
                if offset < visible_end {
                    animation_keys.push(key.clone());
                }
                self.request_asset(key, AssetRequest::Sticker { hash });
            }
            self.picker.sticker_rows = range;
            self.picker.animation_keys = animation_keys;
            self.update_animations();
            return false;
        }
        self.picker.animation_keys.clear();
        let Some(cache) = &self.image_cache else {
            return false;
        };
        let indices = self.picker.emoji_indices();
        let visible: HashSet<_> = indices
            .into_iter()
            .skip(range.start * 8)
            .take((range.len() + 2) * 8)
            .collect();
        let mut changed = false;
        self.picker.images.retain(|i, _| visible.contains(i));
        for i in visible {
            if let std::collections::hash_map::Entry::Vacant(slot) = self.picker.images.entry(i) {
                let e = &emojis()[i];
                slot.insert(cache.load(ART[e.offset..e.offset + e.length].to_vec()));
                changed = true;
            }
        }
        changed
    }
    pub(super) fn update_picker_query(&mut self, tx: &mut rune::Tx) -> bool {
        if !self.picker.open || self.picker.rendered_query == self.picker.query.text {
            return false;
        }
        self.picker.rendered_query = self.picker.query.text.clone();
        self.warm_picker_from_top();
        tx.scroll_to_y("emoji-grid", 0.0);
        tx.scroll_to_y("sticker-grid", 0.0);
        tx.instant();
        true
    }
    fn pick_emoji(&mut self, index: usize) {
        let text = emojis()[index].text.clone();
        self.picker.recent.retain(|s| s != &text);
        self.picker.recent.insert(0, text.clone());
        self.picker.recent.truncate(32);
        let _ = self.tx.send(Command::RememberEmoji(text.clone()));
        if let Some(target) = self.picker.target.take() {
            self.picker.open = false;
            self.send_reaction(target, text);
        } else if self.picker.for_attachment {
            if let Some(panel) = &mut self.attachments
                && let Some(item) = panel.items.get_mut(panel.selected)
            {
                item.caption.insert(&text);
            }
        } else {
            self.draft.insert(&text);
        }
    }
}

pub(super) fn trigger(s: &State, layer: &mut Vec<El>) -> El {
    trigger_for(s, layer, false)
}

pub(super) fn attachment_trigger(s: &State, layer: &mut Vec<El>) -> El {
    trigger_for(s, layer, true)
}

fn trigger_for(s: &State, layer: &mut Vec<El>, attachment: bool) -> El {
    let key = if attachment {
        "attachment-emoji-trigger"
    } else {
        "expression-picker-trigger"
    };
    let label_ = if attachment {
        "Emoji"
    } else {
        "Emojis and stickers"
    };
    let button = icon_button(&SMILE, label_, move |s, _| {
        if s.recording.is_some()
            || (attachment
                && !s
                    .attachments
                    .as_ref()
                    .is_some_and(|p| p.caption_available()))
            || (s.attachments.is_some() && !attachment)
        {
            return;
        }
        if s.picker.open && s.picker.for_attachment == attachment {
            s.picker.open = false;
            s.picker.images.clear();
        } else {
            s.open_picker(Tab::Emoji, None);
            s.picker.for_attachment = attachment;
        }
    })
    .key(key)
    .help_above()
    .expanded(s.picker.open && s.picker.for_attachment == attachment);
    if s.picker.open && s.picker.for_attachment == attachment {
        layer.push(
            el().key("expression-picker-scrim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|s: &mut State| {
                    s.picker.open = false;
                    s.picker.images.clear();
                }),
        );
        let content = panel(view(s))
            .fill(PANEL.alpha(0.99))
            .radius(16.0)
            .role("dialog")
            .label(super::locale::tr(label_))
            .focus_return(key)
            .on_press(|_: &mut State| {})
            .on_key(|s: &mut State, event, _| {
                if event.key == rune::Key::Escape {
                    s.picker.open = false;
                    s.picker.images.clear();
                    true
                } else {
                    false
                }
            });
        layer.push(rune_kit::popover::anchored(
            kit(),
            content,
            key,
            Placement::TopStart,
            if attachment {
                8.0
            } else {
                composer_menu_gap(s)
            },
        ));
    }
    button
}

fn empty_grid(s: &State, height: f32) -> El {
    let stickers = s.picker.tab == Tab::Stickers;
    let searching = !s.picker.query.text.trim().is_empty();
    let loading = stickers && (s.picker.syncing || (s.picker.loading && !s.picker.catalog_loaded));
    let message = if loading {
        if s.picker.syncing {
            "Syncing stickers…"
        } else {
            "Loading…"
        }
    } else if searching {
        "No results"
    } else if !stickers {
        "No recent emoji"
    } else if s.picker.filter == 1 {
        "No favorite stickers"
    } else if s.picker.filter == 0 {
        "No recent stickers"
    } else {
        "No stickers yet"
    };
    let mut empty = col().w_full().h(height).center().gap(12.0).child(
        label(super::locale::tr(message), 13.0, MUTED)
            .role("status")
            .wrap(),
    );
    if !loading {
        if stickers && s.picker.filter != 2 {
            let action = if searching {
                "Search all stickers"
            } else {
                "Show all stickers"
            };
            empty = empty.child(secondary(action, |s| {
                s.picker.filter = 2;
                s.warm_picker_from_top();
            }));
        } else if searching {
            empty = empty.child(secondary("Clear search", |s| s.picker.query.clear()));
        }
    }
    empty
}

fn view(s: &State) -> El {
    let search_label = super::locale::tr(if s.picker.tab == Tab::Emoji {
        "Search emoji"
    } else {
        "Search stickers"
    });
    let mut search = TextInput::new(&s.picker.query)
        .leading_icon(&glyphs::SEARCH)
        .placeholder(search_label.clone())
        .width(None)
        .on_edit(|s: &mut State| &mut s.picker.query);
    if !s.picker.query.text.is_empty() {
        search = search.trailing(
            el().size(24.0, 24.0)
                .center()
                .role("button")
                .label(super::locale::tr("Clear search"))
                .help(super::locale::tr("Clear search"))
                .focusable(true)
                .press_on_return()
                .on_press(|s: &mut State| s.picker.query.clear())
                .child(icon(&glyphs::CLOSE, 14.0).color(MUTED)),
        );
    }
    let mut body = col().w(364.0).gap(10.0).padding(12.0).child(
        search
            .build(kit())
            .label(search_label)
            .h(super::locale::scale(36.0))
            .press(Color::TRANSPARENT),
    );
    if s.picker.tab == Tab::Emoji {
        let mut groups = row().key("emoji-categories").w_full().gap(2.0);
        for (i, text) in GROUP_ICONS.iter().enumerate() {
            let category = super::locale::tr(if i == 9 { "Recent" } else { GROUPS[i] });
            groups = groups.child(
                label(*text, 19.0, INK)
                    .size(32.0, 32.0)
                    .align(rune::Align::Center)
                    .center()
                    .radius(8.0)
                    .fill(
                        if i == s.picker.category && s.picker.query.text.trim().is_empty() {
                            MINT.alpha(0.16)
                        } else {
                            Color::TRANSPARENT
                        },
                    )
                    .role("button")
                    .checked(i == s.picker.category && s.picker.query.text.trim().is_empty())
                    .label(&category)
                    .help(category)
                    .hover(Color::WHITE.alpha(0.06))
                    .press(MINT.alpha(0.14))
                    .focusable(true)
                    .press_on_return()
                    .on_press_tx(move |s: &mut State, tx| {
                        s.picker.category = i;
                        s.picker.query.clear();
                        s.warm_picker(0..12);
                        tx.scroll_to_y("emoji-grid", 0.0);
                        tx.instant();
                    }),
            );
        }
        body = body.child(groups);
        let indices = s.picker.emoji_indices();
        let count = indices.len();
        let rows = count.div_ceil(8);
        let height = 246.0;
        body = body.child(if count == 0 {
            empty_grid(s, height)
        } else {
            col()
                .key("emoji-grid")
                .h(height)
                .scroll_edge_fade(8.0)
                .w_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .w_full()
                        .growth(rune::GrowthSpec::default())
                        .virtual_rows(
                            rows,
                            41.0,
                            |_: &State, i| format!("emoji-row-{i}").into(),
                            move |s: &State, r| {
                                let mut line = row().gap(2.0).h(41.0);
                                for &i in indices.iter().skip(r * 8).take(8) {
                                    let mut cell = el()
                                        .size(40.0, 40.0)
                                        .radius(8.0)
                                        .center()
                                        .role("button")
                                        .label(&emojis()[i].name)
                                        .help(&emojis()[i].name)
                                        .focusable(true)
                                        .press_on_return()
                                        .press(MINT.alpha(0.2))
                                        .hover(MINT.alpha(0.12))
                                        .on_press(move |s: &mut State| s.pick_emoji(i));
                                    cell =
                                        cell.child(if let Some(image) = s.picker.images.get(&i) {
                                            el().size(30.0, 30.0).pixels(image.pixels())
                                        } else {
                                            label(&emojis()[i].text, 27.0, INK)
                                        });
                                    line = line.child(cell);
                                }
                                line
                            },
                        )
                        .on_visible_rows(|s: &mut State, range| s.warm_picker(range)),
                )
        });
    } else {
        let mut filters = row().key("sticker-filters").center_y().gap(6.0);
        for (i, name) in ["Recent", "Favorites", "All"].iter().enumerate() {
            filters = filters.child(
                label(
                    super::locale::tr(name),
                    12.0,
                    if s.picker.filter == i { MINT } else { MUTED },
                )
                .px(8.0)
                .grow(1.0)
                .align(rune::Align::Center)
                .py(7.0)
                .radius(10.0)
                .fill(if s.picker.filter == i {
                    MINT.alpha(0.12)
                } else {
                    Color::TRANSPARENT
                })
                .role("button")
                .checked(s.picker.filter == i)
                .hover(Color::WHITE.alpha(0.06))
                .press(MINT.alpha(0.14))
                .focusable(true)
                .press_on_return()
                .on_press_tx(move |s: &mut State, tx| {
                    s.picker.filter = i;
                    s.warm_picker_from_top();
                    tx.scroll_to_y("sticker-grid", 0.0);
                    tx.instant();
                }),
            );
        }
        filters = filters.child(
            icon_button(
                &SYNC,
                if s.picker.syncing {
                    "Syncing stickers…"
                } else {
                    "Sync stickers"
                },
                |s, _| {
                    if !s.picker.syncing {
                        s.load_picker_catalog(true)
                    }
                },
            )
            .key("sticker-sync")
            .focusable(true)
            .disabled(s.picker.syncing)
            .opacity(if s.picker.syncing { 0.55 } else { 1.0 }),
        );
        body = body.child(filters);
        let count = s.picker.sticker_indices.len();
        let height = 242.0;
        body = body.child(if count == 0 {
            empty_grid(s, height)
        } else {
            col()
                .key("sticker-grid")
                .scroll_edge_fade(8.0)
                .h(height)
                .w_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .w_full()
                        .growth(rune::GrowthSpec::default())
                        .virtual_rows(
                            count.div_ceil(STICKER_COLUMNS),
                            84.0,
                            |s: &State, i| {
                                let index = s.picker.sticker_indices[i * STICKER_COLUMNS];
                                s.picker.stickers[index].hash.as_str().into()
                            },
                            |s: &State, r| {
                                let mut line = row().gap(4.0).h(84.0);
                                let indices = &s.picker.sticker_indices;
                                let start = (r * STICKER_COLUMNS).min(indices.len());
                                let end = (start + STICKER_COLUMNS).min(indices.len());
                                for &i in &indices[start..end] {
                                    let sticker = &s.picker.stickers[i];
                                    let hash = sticker.hash.clone();
                                    let key = format!("sticker:{hash}");
                                    let remove_hash = hash.clone();
                                    let description = if sticker.label.is_empty() {
                                        super::locale::tr("Send sticker")
                                    } else {
                                        super::locale::format(
                                            "Send sticker {name}",
                                            &[("name", sticker.label.clone())],
                                        )
                                    };
                                    let mut cell = el()
                                        .size(80.0, 80.0)
                                        .center()
                                        .radius(10.0)
                                        .hover(MINT.alpha(0.10))
                                        .hover_group_focus()
                                        .role("button")
                                        .label(&description)
                                        .help(description)
                                        .focusable(true)
                                        .press_on_return()
                                        .press(MINT.alpha(0.16))
                                        .on_press_tx(move |s: &mut State, tx| {
                                            if let Some(chat) = s.selected.clone() {
                                                s.picker.open = false;
                                                s.picker.images.clear();
                                                s.send_sticker(chat, hash.clone(), tx);
                                            }
                                        });
                                    cell = cell.child(
                                        if let Some(pixels) = s.animations.pixels(&key) {
                                            el().size(72.0, 72.0)
                                                .pixels_fit(pixels, rune::SurfaceFit::Fit)
                                        } else if let Some(image) = s.images.get(&key) {
                                            el().size(72.0, 72.0)
                                                .pixels_fit(image.pixels(), rune::SurfaceFit::Fit)
                                        } else {
                                            icon(&super::view::STICKER, 24.0).color(MUTED)
                                        },
                                    );
                                    cell = cell.child(
                                        el().key(format!("remove-{key}"))
                                            .pin(None, Some(2.0), Some(2.0), None)
                                            .size(24.0, 24.0)
                                            .center()
                                            .radius(7.0)
                                            .fill(Color::BLACK.alpha(0.72))
                                            .hover(Color::BLACK.alpha(0.90))
                                            .group_opacity(0.0, 1.0)
                                            .role("button")
                                            .label(super::locale::tr("Remove from My stickers"))
                                            .help(super::locale::tr("Remove from My stickers"))
                                            .focusable(true)
                                            .press_on_return()
                                            .on_press(move |s: &mut State| {
                                                s.remove_picker_sticker(remove_hash.clone())
                                            })
                                            .child(icon(&glyphs::CLOSE, 13.0).color(INK)),
                                    );
                                    line = line.child(cell);
                                }
                                line
                            },
                        )
                        .virtual_rows_version(s.picker.sticker_version)
                        .on_visible_rows(|s: &mut State, range| s.warm_picker(range)),
                )
        });
        if let Some(error) = &s.picker.error {
            body = body.child(label(super::locale::tr(error), 11.0, MUTED).wrap());
        }
    }
    let mut tabs = row()
        .key("expression-tabs")
        .w_full()
        .center()
        .gap(4.0)
        .role("tablist")
        .label(super::locale::tr("Emojis and stickers"))
        .padding(4.0)
        .radius(13.0)
        .border(1.0, BORDER)
        .fill(Color::BLACK.alpha(0.18));
    for (tab, name) in [(Tab::Emoji, "Emoji"), (Tab::Stickers, "Stickers")]
        .into_iter()
        .filter(|(tab, _)| !s.picker.for_attachment || *tab == Tab::Emoji)
    {
        tabs = tabs.child(
            label(
                super::locale::tr(name),
                12.0,
                if s.picker.tab == tab { MINT } else { MUTED },
            )
            .grow(1.0)
            .align(rune::Align::Center)
            .py(9.0)
            .radius(9.0)
            .fill(if s.picker.tab == tab {
                MINT.alpha(0.12)
            } else {
                Color::TRANSPARENT
            })
            .role("tab")
            .checked(s.picker.tab == tab)
            .focusable(true)
            .press_on_return()
            .hover(Color::WHITE.alpha(0.04))
            .press(MINT.alpha(0.09))
            .on_press(move |s: &mut State| {
                let target = s.picker.target.clone();
                s.open_picker(tab, target);
            }),
        );
    }
    body.child(tabs)
}
