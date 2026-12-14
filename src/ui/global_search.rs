use super::{
    Command, Section, State, locale, preferences::Page, search, sidebar, stories, view::*,
};
use crate::{
    model::{Call, Chat, ChatKind, Phase, SearchHit, StatusUpdate},
    phone_links::{self, PhoneTarget},
};
use rune::{
    Chord, ClipboardContent, Color, El, Icon, Key, KeyEvent, Live, ScrollSpec, Tx, col, icon, row,
};
use rune_kit::{Dialog, Keybind, TextInput, glyphs};

const INPUT: &str = "global-search-input";
const BODY: &str = "global-search-body";
const RESULTS: &str = "global-search-results";
const ACTIONS: &str = "global-search-action-list";
const SHORTCUT: &str = "mod+k";
const PREVIOUS_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "mod+alt+p"
} else {
    "mod+shift+p"
};

pub(super) fn capture_keys(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.mcp.awaiting() {
        return false;
    }
    if s.global_search.open && is_selection_key(event) && !tx.focus_within(BODY) {
        let key = s.global_search_actions.as_ref().map_or_else(
            || INPUT.to_owned(),
            |menu| format!("global-search-action-{}", menu.selected),
        );
        tx.focus(key, false);
        return true;
    }
    let palette_key = matches!(event.key, Key::Left | Key::Right | Key::Escape)
        || event.key == Key::Enter && (tx.focused().is_none() || tx.focus_within(INPUT))
        || s.global_search_actions.is_some() && matches!(event.key, Key::Text(_));
    if s.global_search.open && palette_key && navigate(s, event, tx) {
        return true;
    }
    if ![SHORTCUT, PREVIOUS_SHORTCUT]
        .into_iter()
        .any(|key| Chord::parse(key).is_ok_and(|chord| chord.matches_tx(event, tx)))
    {
        return false;
    }
    if s.global_search.open {
        if !tx.key_repeat() {
            close(s);
        }
        return true;
    }
    open(s, tx)
}

pub(super) fn open(s: &mut State, tx: &mut Tx) -> bool {
    if !s.authenticated
        || s.mcp.awaiting()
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

pub(super) fn close(s: &mut State) {
    s.global_search.clear();
    s.global_search.edit.focused = false;
    s.global_search.open = false;
    s.global_search_actions = None;
}

pub(super) struct Actions {
    target: String,
    selected: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    OpenChat,
    SearchChat,
    VoiceCall,
    VideoCall,
    Jump,
    Copy,
}

impl Action {
    fn display(self) -> (&'static str, &'static Icon) {
        match self {
            Self::OpenChat => ("Open chat", &CHAT),
            Self::SearchChat => ("Search this chat", &glyphs::SEARCH),
            Self::VoiceCall => ("Voice call", &PHONE),
            Self::VideoCall => ("Video call", &super::calling::VIDEO),
            Self::Jump => ("Go to message", &glyphs::ARROW_RIGHT),
            Self::Copy => ("Copy text", &glyphs::COPY),
        }
    }
}

enum Hit<'a> {
    Destination(Destination),
    Chat(&'a Chat),
    Number(PhoneTarget),
    Message(&'a SearchHit),
    Call(&'a Call),
    Status(StatusUpdate),
    Setting(Page),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Messages,
    Calls,
    Status,
    Settings,
}

impl Destination {
    const ALL: [Self; 4] = [Self::Messages, Self::Calls, Self::Status, Self::Settings];

    fn current(s: &State) -> Self {
        if s.preferences.open {
            return Self::Settings;
        }
        match s.section {
            Section::Messages => Self::Messages,
            Section::Calls => Self::Calls,
            Section::Status => Self::Status,
        }
    }

    fn display(self) -> (&'static str, &'static str, &'static Icon) {
        match self {
            Self::Messages => ("Open messages", "Messages", &CHAT),
            Self::Calls => ("Open calls", "Calls", &PHONE),
            Self::Status => ("Open status", "Status", &stories::STATUS),
            Self::Settings => ("Open settings", "Settings", &super::preferences::SETTINGS),
        }
    }

    fn matches(self, query: &str) -> bool {
        let (title, section, _) = self.display();
        [title, section].into_iter().any(|name| {
            search::fold(name).starts_with(query)
                || search::fold(&locale::tr(name)).starts_with(query)
        })
    }

    fn open(self, s: &mut State, tx: &mut Tx) {
        use sidebar::Screen;
        match self {
            Self::Messages => {
                let kind = s.chat_kind;
                sidebar::show(s, Screen::Chats(kind), tx);
            }
            Self::Calls => sidebar::show(s, Screen::Calls, tx),
            Self::Status => sidebar::show(s, Screen::Status, tx),
            Self::Settings => s.open_preferences(tx),
        }
    }
}

impl Hit<'_> {
    fn actions(&self, s: &State) -> Vec<Action> {
        match self {
            Self::Chat(chat) => {
                let mut actions = vec![Action::OpenChat, Action::SearchChat];
                if ChatKind::of(chat) == ChatKind::Chats
                    && s.snapshot.connection.phase == crate::model::Phase::Connected
                {
                    actions.extend([Action::VoiceCall, Action::VideoCall]);
                }
                actions
            }
            Self::Message(hit) => {
                let mut actions = vec![Action::Jump];
                if !hit.message.text.is_empty() {
                    actions.push(Action::Copy);
                }
                actions
            }
            _ => Vec::new(),
        }
    }

    fn display(&self) -> (String, String, &'static Icon) {
        match self {
            Self::Destination(destination) => {
                let (title, _, icon) = destination.display();
                (locale::tr(title), String::new(), icon)
            }
            Self::Chat(chat) => (sidebar::chat_title(chat), String::new(), &CHAT),
            Self::Number(target) => (
                locale::format("Message {number}", &[("number", target.display.clone())]),
                String::new(),
                &CHAT,
            ),
            Self::Message(hit) => (
                hit.excerpt.clone(),
                sidebar::chat_title(&hit.chat),
                &glyphs::SEARCH,
            ),
            Self::Call(call) => (
                call.name.clone(),
                call.timestamp
                    .map(super::times::chat_date)
                    .unwrap_or_default(),
                if call.video {
                    &super::calling::VIDEO
                } else {
                    &PHONE
                },
            ),
            Self::Status(update) => (
                stories::status_name(&update.message),
                super::times::chat_date(update.message.timestamp),
                &stories::STATUS,
            ),
            Self::Setting(page) => (locale::tr(page.name()), String::new(), page.icon()),
        }
    }

    fn section(&self) -> &'static str {
        match self {
            Self::Destination(_) => "Navigation",
            Self::Chat(_) | Self::Number(_) => "Chats",
            Self::Message(_) => "Messages",
            Self::Call(_) => "Calls",
            Self::Status(_) => "Status",
            Self::Setting(_) => "Settings",
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Destination(destination) => {
                format!("global-search-destination-{}", destination.display().0)
            }
            Self::Chat(chat) => format!("global-search-chat-{}", chat.jid),
            Self::Number(target) => format!("global-search-number-{}", target.digits),
            Self::Message(hit) => format!(
                "global-search-message-{}-{}-{}",
                hit.message.chat, hit.message.sender, hit.message.id
            ),
            Self::Call(call) => format!("global-search-call-{}-{}", call.peer, call.id),
            Self::Status(update) => format!("global-search-status-{}", update.message.sender),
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
        Page::Transcription => &[
            "Transcribe voice messages",
            "Show re-transcribe button",
            "Speech model",
        ],
        Page::Storage => &["Photos", "Videos", "Stickers", "Audio", "Never delete"],
        Page::Mcp => &["Enable MCP server", "MCP · AI agents"],
        Page::Connection => &["Local", "Remote server", "Connect to server"],
        Page::Devices => &["Generate invitation", "Approve device"],
        Page::Shortcuts => &["Keyboard shortcuts"],
        Page::Debug => &["Memory diagnostics", "Clear cache", "Open logs folder"],
        Page::About => &["Update channel", "Stable", "Testing", "Project and credits"],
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
    let mut chats = s.snapshot.chats.iter();
    let current = Destination::current(s);
    let destinations = Destination::ALL
        .into_iter()
        .filter(|&destination| destination != current && destination.matches(&query))
        .map(Hit::Destination);
    if query.is_empty() {
        let current = s.snapshot.current_chat.as_ref();
        rows.extend(current.map(Hit::Chat));
        rows.extend(
            chats
                .filter(|chat| !chat.archived && current.is_none_or(|row| chat.jid != row.jid))
                .take(5 - rows.len())
                .map(Hit::Chat),
        );
        rows.extend(destinations);
    } else {
        rows.extend(destinations);
        let mut number_chat = None;
        if let Some(target) = phone_links::parse(&panel.edit.text, s.snapshot.region.as_deref()) {
            let jid = format!("{}@s.whatsapp.net", target.digits);
            number_chat = chats.find(|chat| chat.matches_jid(&jid));
            if let Some(chat) = number_chat
                && target.text.is_none()
            {
                rows.push(Hit::Chat(chat));
            } else {
                rows.push(Hit::Number(target));
            }
        }
        rows.extend(
            search::ranked_chats(&s.snapshot.chats, panel, ChatKind::All)
                .into_iter()
                .filter(|chat| number_chat.is_none_or(|row| chat.jid != row.jid))
                .take(8)
                .map(Hit::Chat),
        );
        if let Some(results) = panel.current_results() {
            rows.extend(
                results
                    .messages
                    .iter()
                    .filter(|hit| s.listed_chat(&hit.chat.jid))
                    .take(24)
                    .map(Hit::Message),
            );
        }
        rows.extend(
            s.snapshot
                .calls
                .iter()
                .filter(|call| !call.peer.is_empty() && search::fold(&call.name).contains(&query))
                .take(5)
                .map(Hit::Call),
        );
        rows.extend(
            stories::authors(s)
                .into_iter()
                .filter(|status| {
                    search::fold(&stories::status_name(&status.message)).contains(&query)
                })
                .take(5)
                .map(Hit::Status),
        );
    }
    let settings =
        query.is_empty() || query == search::fold(&locale::tr("Settings")) || query == "settings";
    rows.extend(
        Page::ALL
            .into_iter()
            .filter(|page| *page != Page::Devices || s.config.connect.is_some())
            .filter(|&page| settings || settings_match(page, &query))
            .map(Hit::Setting),
    );
    rows
}

fn choose(s: &mut State, key: &str, action: Option<Action>, tx: &mut Tx) {
    let rows = hits(s);
    let hit = rows.iter().find(|hit| hit.key() == key);
    if let Some(action) = action
        && !hit.is_some_and(|hit| hit.actions(s).contains(&action))
    {
        return;
    }
    match hit {
        Some(Hit::Destination(destination)) => {
            let destination = *destination;
            close(s);
            destination.open(s, tx);
        }
        Some(Hit::Chat(chat)) => {
            let jid = chat.jid.clone();
            close(s);
            s.select(jid.clone());
            if !s.is_current_chat(&jid) {
                return;
            }
            match action {
                Some(Action::SearchChat) => s.open_chat_search(tx),
                Some(Action::VoiceCall | Action::VideoCall) => {
                    s.start_call(action == Some(Action::VideoCall));
                }
                _ => {}
            }
            tx.instant();
        }
        Some(Hit::Number(_)) => {
            if s.busy {
                return;
            }
            if s.snapshot.connection.phase != Phase::Connected && !s.config.demo {
                s.error = Some("Connect to WhatsApp to message this number".into());
                close(s);
                return;
            }
            let address = s.global_search.edit.text.trim().to_owned();
            close(s);
            s.error = None;
            s.busy = s.tx.send(Command::Open(address)).is_ok();
            if !s.busy {
                s.error = Some("The local service stopped".into());
            }
        }
        Some(Hit::Message(hit)) => {
            if action == Some(Action::Copy) {
                let text = hit.message.text.clone();
                close(s);
                s.copy_generation = s.copy_generation.wrapping_add(1);
                tx.copy_rich(ClipboardContent::new(text));
                return;
            }
            let hit = (*hit).clone();
            close(s);
            s.jump(hit);
        }
        Some(Hit::Call(call)) => {
            let peer = call.peer.clone();
            close(s);
            s.select(peer);
        }
        Some(Hit::Status(update)) => {
            let sender = update.message.sender.clone();
            close(s);
            s.open_story(&sender);
        }
        Some(Hit::Setting(page)) => {
            let page = *page;
            close(s);
            s.open_preferences(tx);
            s.preferences_page(page);
            tx.focus(page.tab_key(), true);
        }
        None => {}
    }
}

fn show_actions(s: &mut State, key: String, tx: &mut Tx) -> bool {
    let rows = hits(s);
    let Some(index) = rows
        .iter()
        .position(|hit| hit.key() == key && !hit.actions(s).is_empty())
    else {
        return false;
    };
    s.global_search.selected = Some(index);
    s.global_search_actions = Some(Actions {
        target: key,
        selected: 0,
    });
    tx.instant();
    tx.focus("global-search-action-0", false);
    true
}

fn back(s: &mut State, tx: &mut Tx) {
    if let Some(actions) = s.global_search_actions.take() {
        s.global_search.selected = hits(s).iter().position(|hit| hit.key() == actions.target);
        tx.instant();
        tx.focus(INPUT, false);
        tx.scroll_into_view_in(RESULTS, actions.target);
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
    let number = match &event.key {
        Key::Text(text)
            if s.global_search_actions.is_some()
                && !event.mods.primary()
                && !event.mods.ctrl
                && !event.mods.alt
                && !event.mods.logo =>
        {
            match text.as_bytes() {
                [digit @ b'1'..=b'9'] => Some(usize::from(*digit - b'1')),
                _ => None,
            }
        }
        _ => None,
    };
    if event.mods != rune::Mods::default() && number.is_none() {
        return false;
    }
    if let Some(menu) = &s.global_search_actions {
        let key = menu.target.clone();
        let options = hits(s)
            .iter()
            .find(|hit| hit.key() == key)
            .map(|hit| hit.actions(s))
            .unwrap_or_default();
        if let Some(index) = number {
            if !tx.key_repeat()
                && let Some(&action) = options.get(index)
            {
                choose(s, &key, Some(action), tx);
            }
            return true;
        }
        let selected = menu.selected.min(options.len().saturating_sub(1));
        match event.key {
            Key::Left | Key::Escape if !tx.key_repeat() => back(s, tx),
            Key::Enter if !tx.key_repeat() => {
                if let Some(&action) = options.get(selected) {
                    choose(s, &key, Some(action), tx);
                } else {
                    back(s, tx);
                }
            }
            Key::Left | Key::Right | Key::Escape | Key::Enter => {}
            _ => return false,
        }
        return true;
    }
    let rows = hits(s);
    let selected = s
        .global_search
        .selected
        .unwrap_or(0)
        .min(rows.len().saturating_sub(1));
    match event.key {
        Key::Escape => close(s),
        Key::Enter if !tx.key_repeat() => {
            if let Some(hit) = rows.get(selected) {
                choose(s, &hit.key(), None, tx);
            }
        }
        Key::Enter => {}
        Key::Right if !tx.key_repeat() => {
            let key = rows.get(selected).map(Hit::key);
            return key.is_some_and(|key| show_actions(s, key, tx));
        }
        _ => return false,
    }
    true
}

fn move_selection(selected: usize, count: usize, key: &Key) -> usize {
    if *key == Key::Down {
        (selected + 1) % count
    } else {
        (selected + count - 1) % count
    }
}

struct SelectionRow {
    key: String,
    fill: Live<Color>,
}

impl SelectionRow {
    fn new(key: String, selected: bool) -> Self {
        let background = kit().c.layer_01;
        let fill = Live::new(if selected {
            background.mix(MINT, 0.13)
        } else {
            background
        });
        Self { key, fill }
    }
}

fn is_selection_key(event: &KeyEvent) -> bool {
    event.mods == rune::Mods::default() && matches!(event.key, Key::Up | Key::Down)
}

fn step_rows(
    s: &mut State,
    rows: &[SelectionRow],
    viewport: &str,
    event: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    if s.mcp.awaiting() || !is_selection_key(event) {
        return false;
    }
    tx.live_only();
    if rows.is_empty() {
        return true;
    }
    let menu = s.global_search_actions.as_mut();
    let selected = menu
        .as_ref()
        .map_or(s.global_search.selected.unwrap_or(0), |menu| menu.selected)
        .min(rows.len() - 1);
    let next = move_selection(selected, rows.len(), &event.key);
    if let Some(menu) = menu {
        menu.selected = next;
        tx.focus(rows[next].key.clone(), true);
    } else {
        s.global_search.selected = Some(next);
    }
    if selected != next {
        let background = kit().c.layer_01;
        rows[selected].fill.snap(background);
        rows[next].fill.snap(background.mix(MINT, 0.13));
    }
    tx.instant();
    tx.scroll_into_view_in(viewport, rows[next].key.clone());
    true
}

fn results(s: &State) -> (El, Vec<SelectionRow>) {
    let rows = hits(s);
    let selected = s
        .global_search
        .selected
        .unwrap_or(0)
        .min(rows.len().saturating_sub(1));
    let mut selection_rows = Vec::with_capacity(rows.len());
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
        let (name, detail, glyph) = hit.display();
        let mut text = col().grow(1.0).min_w(0.0).gap(2.0).child(
            title(name.clone(), 12.0)
                .truncate()
                .help_when_truncated(name.clone()),
        );
        if !detail.is_empty() {
            text = text.child(label(detail.clone(), 10.0, MUTED).truncate());
        }
        let key = hit.key();
        let choose_key = key.clone();
        let selection = SelectionRow::new(key.clone(), index == selected);
        let mut item = row()
            .key(key.clone())
            .w_full()
            .center_y()
            .radius(8.0)
            .live_fill(&selection.fill)
            .hover(Color::WHITE.alpha(0.07))
            .instant_changes()
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .center_y()
                    .gap(10.0)
                    .px(8.0)
                    .py(7.0)
                    .role("button")
                    .label(name)
                    .description(detail)
                    .focusable(true)
                    .press_on_return()
                    .on_press_tx(move |s: &mut State, tx| choose(s, &choose_key, None, tx))
                    .child(icon(glyph, 16.0).color(MINT).a11y_hidden())
                    .child(text),
            );
        if matches!(hit, Hit::Chat(_) | Hit::Message(_)) {
            item = item.child(
                icon_button(&glyphs::CHEVRON_RIGHT, "Result actions", move |s, tx| {
                    show_actions(s, key.clone(), tx);
                })
                .focusable(true)
                .press_on_return(),
            );
        }
        selection_rows.push(selection);
        list = list.child(item);
    }
    if s.global_search.searching() {
        list = list.child(label(locale::tr("Searching…"), 11.0, MUTED).padding(8.0));
    } else if s.global_search.error.is_some() {
        list = list
            .child(label(locale::tr("Could not search the archive."), 11.0, MUTED).padding(8.0));
    } else if rows.is_empty() {
        list = list.child(label(locale::tr("No results"), 11.0, MUTED).padding(8.0));
    }
    (list, selection_rows)
}

fn action_page(s: &State, menu: &Actions) -> (El, El, Vec<SelectionRow>) {
    let rows = hits(s);
    let hit = rows.iter().find(|hit| hit.key() == menu.target);
    let (name, detail, _) = hit
        .map(Hit::display)
        .unwrap_or_else(|| (locale::tr("No results"), String::new(), &CHAT));
    let mut heading = col().grow(1.0).min_w(0.0).gap(3.0).child(
        title(name.clone(), 13.0)
            .truncate()
            .help_when_truncated(name),
    );
    if !detail.is_empty() {
        heading = heading.child(label(detail, 11.0, MUTED).truncate());
    }
    let header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(
            icon_button(&glyphs::CHEVRON_LEFT, "Back to results", back)
                .focusable(true)
                .press_on_return(),
        )
        .child(heading);
    let mut list = col().w_full().gap(3.0);
    let mut selection_rows = Vec::new();
    if let Some(hit) = hit {
        let options = hit.actions(s);
        let selected = menu.selected.min(options.len().saturating_sub(1));
        for (index, action) in options.into_iter().enumerate() {
            let key = menu.target.clone();
            let (text, glyph) = action.display();
            let selection =
                SelectionRow::new(format!("global-search-action-{index}"), index == selected);
            let mut button = row()
                .key(selection.key.clone())
                .w_full()
                .center_y()
                .gap(10.0)
                .padding(8.0)
                .radius(8.0)
                .live_fill(&selection.fill)
                .hover(Color::WHITE.alpha(0.07))
                .role("button")
                .label(locale::tr(text))
                .focusable(true)
                .press_on_return()
                .on_press_tx(move |s: &mut State, tx| choose(s, &key, Some(action), tx))
                .child(icon(glyph, 16.0).color(MINT).a11y_hidden())
                .child(
                    title(locale::tr(text), 12.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                );
            if index < 9 {
                let number = (index + 1).to_string();
                button = button
                    .shortcut_hint(number.clone())
                    .child(Keybind::new(&[number]).build(kit()).a11y_hidden());
            }
            selection_rows.push(selection);
            list = list.child(button);
        }
    }
    (header, list, selection_rows)
}

pub(super) fn dialog(s: &State, layer: &mut Vec<El>) {
    if !s.global_search.open {
        return;
    }
    let (header, list, selection_rows, viewport, hint) =
        if let Some(menu) = &s.global_search_actions {
            let (header, list, selection_rows) = action_page(s, menu);
            (
                header,
                list,
                selection_rows,
                ACTIONS,
                "↑ ↓ Navigate · Enter or number to choose · ← Back",
            )
        } else {
            let input = TextInput::new(&s.global_search.edit)
                .leading_icon(&glyphs::SEARCH)
                .placeholder(locale::tr("Search or enter a phone number"))
                .width(None)
                .height(locale::scale(40.0))
                .on_edit(|s: &mut State| &mut s.global_search.edit)
                .on_key(navigate)
                .build(kit())
                .key(INPUT);
            let (list, selection_rows) = results(s);
            (
                input,
                list,
                selection_rows,
                RESULTS,
                "↑ ↓ Navigate · Enter Open · → Actions · Esc Close",
            )
        };
    Dialog::new("global-search", locale::tr("Search"))
        .open(true)
        .width(locale::scale(565.0))
        .height(480.0)
        .body_padded(true)
        .close_label(locale::tr("Close search"))
        .on_close(close)
        .child(
            col()
                .key(BODY)
                .on_key_preview(move |s, event, tx| {
                    step_rows(s, &selection_rows, viewport, event, tx)
                })
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .gap(8.0)
                .child(header)
                .child(
                    col()
                        .key(viewport)
                        .w_full()
                        .grow(1.0)
                        .shrink()
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(list),
                )
                .child(label(locale::tr(hint), 10.0, MUTED).wrap()),
        )
        .build(kit(), layer);
}
