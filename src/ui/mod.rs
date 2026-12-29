mod actions;
mod alerts;
mod animation;
mod attachments;
mod audio;
mod background;
mod business;
mod calling;
mod chat_actions;
mod context_menu;
mod details;
mod diagnostics;
mod fonts;
mod formatting;
mod global_search;
mod links;
mod locale;
mod mcp;
mod media;
mod mentions;
mod offline;
mod phone;
mod picker;
mod preferences;
mod qr;
mod recording;
mod render;
mod search;
mod sidebar;
mod startup;
mod stories;
mod times;
mod updates;
mod view;

use crate::playback as video;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use anyhow::Result;
use rune::{App, AppSpec, Image, ImageCache, TextEdit, Tx, Waker};
use serde_json::{Value, json};

use crate::{
    assets::AssetRequest,
    config::Config,
    ipc,
    model::{
        Chat, MediaPage, Message, MessageCursor, MessagePage, Phase, SearchHit, SearchResults,
        Snapshot,
    },
};

static IMAGE_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static IMAGE_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static MESSAGE_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static VIDEO_STATUS: std::sync::Mutex<Option<video::Status>> = std::sync::Mutex::new(None);
static VOICE_STATUS: std::sync::Mutex<Option<video::Status>> = std::sync::Mutex::new(None);

const SNAPSHOT_LOAD_ERROR: &str =
    "The local service is taking too long to load your conversations. Try again.";
const SSH_LOAD_ERROR: &str = "Cannot reach the Brazap server. Check the connection and try again.";

pub(crate) fn memory_report() -> Value {
    use std::sync::atomic::Ordering::Relaxed;
    json!({"renderer":render::report(),"decoded_image_estimate_bytes":IMAGE_BYTES.load(Relaxed),"image_count":IMAGE_COUNT.load(Relaxed),"timeline_messages":MESSAGE_COUNT.load(Relaxed),"video":VIDEO_STATUS.lock().unwrap_or_else(|e|e.into_inner()).clone(),"voice":VOICE_STATUS.lock().unwrap_or_else(|e|e.into_inner()).clone(),"sticker_animations":animation::report()})
}

#[derive(Default)]
struct UiWake {
    waker: Option<Waker>,
    app: Option<rune::AppHandle<State>>,
}

enum Command {
    Durable(String, Box<Command>),
    Revise(String, Option<String>),
    Deselect,
    ManageChat(u64, String, chat_actions::Change),
    /// A sticker from the picker for a chat: its upload runs beside other work.
    /// A reaction (empty removes yours), shown at once and confirmed by the service.
    React(String, MessageCursor, String),
    /// Chat, sticker hash and the id its local copy shows under.
    SendSticker(String, String, String, Option<MessageCursor>),
    CopyMedia(u64, Message),
    /// Sticker work that takes seconds: the tool, its arguments and what to say when done.
    Sticker(&'static str, Value, &'static str),
    CopyProfile(u64, String),
    SaveProfile(String, std::path::PathBuf),
    ReplyStatus(String, String, String, String),
    ViewStatus(String, String),
    NextAudio(u64, Message),
    Refresh,
    Update,
    UpdateServer(String),
    Call(&'static str, Value),
    Search(search::Request),
    Members(String),
    Stickers(bool),
    RememberEmoji(String),
    Jump(Message, u64),
    Gallery(String, String, Option<MessageCursor>),
    Business(String),
    Prefetch(String, Vec<(String, String)>),
    Asset(String, AssetRequest, bool),
    Video(u64, Message, bool),
    Audio(u64, Message),
    /// Voice messages on screen to transcribe: generation (shared, so a newer
    /// request stops older polling), chat, messages, messages to retry and
    /// whether those are transcribed again even when finished.
    Transcribe(
        Arc<std::sync::atomic::AtomicU64>,
        u64,
        String,
        Vec<(String, String)>,
        Vec<(String, String)>,
        bool,
    ),
    SendVoice(Message, Option<Message>, recording::VoiceSource),
    PrepareAttachment(u64, u64, attachments::Source),
    SendAttachments(String, Option<String>, i64, Vec<attachments::Upload>),
    Preferences(&'static str, Value),
    LinkDevice(String),
    CancelLink,
    /// MCP client authorization: `clients`, `decide`, or `revoke` and its arguments.
    Mcp(&'static str, Value),
    Diagnostics,
    Select(String, u64),
    Viewing(Option<String>),
    Focused(bool),
    NotificationSettings(crate::settings::NotificationSettings, String),
    CallDevices(crate::settings::CallSettings),
    ListDevices,
    DeviceCheck(calling::CheckCommand),
    /// Whether the window is on screen; hidden windows refresh less often.
    Visible(bool),
    Tool(&'static str, Value),
    Send(Message, Option<MessageCursor>, bool),
    /// Edit one of your messages: the message as shown before and its new text.
    Edit(Message, String),
    Forward(String, String, Vec<MessageCursor>),
    /// Remove selected messages: chat, targets, and whether everyone is affected.
    DeleteMessages(
        String,
        Vec<MessageCursor>,
        crate::message_actions::DeleteScope,
    ),
    Open(String),
    Older(String, MessageCursor, u64),
    Newer(String, MessageCursor, u64),
}
enum Event {
    Queued(Vec<(offline::Job, bool)>),
    Cancelled(String),
    LinkDevice(String, bool),
    LinkCode(String),
    LinkFailed,
    /// A reaction's send finished: its message and the outcome.
    Reacted((String, String), Result<(), String>),
    MediaCopied(u64, Result<rune::ClipboardContent, String>),
    StickerDone(Result<&'static str, String>),
    StatusReplied(String, Result<Message, String>),
    NextAudio(u64, Result<Option<Message>, String>),
    Activate(Option<String>),
    Call(Result<Value, String>),
    CallFrame(
        String,
        bool,
        crate::calling::PreviewFrame,
        Arc<std::sync::atomic::AtomicBool>,
    ),
    CallStatus(String, crate::calling::CallStatus),
    Devices(Option<crate::calling::devices::Devices>),
    DeviceCheck(
        Box<calling::CheckReport>,
        Arc<std::sync::atomic::AtomicBool>,
    ),
    Snapshot(Snapshot, Instant),
    ChatManaged(u64, Instant, Result<(), String>),
    Conversation(String, u64, Result<MessagePage, String>),
    SnapshotFailed(String),
    Update(Result<crate::updates::UpdateState, String>),
    ServerUpdateRejected(String),
    DesktopUpdate(crate::updates::UpdateState),
    Search(search::Request, Result<SearchResults, String>),
    Members(String, Result<Vec<crate::model::Member>, String>),
    Stickers(bool, Result<picker::Catalog, String>),
    Jump(Message, u64, Result<MessagePage, String>),
    Gallery(String, String, Result<MediaPage, String>),
    Business(
        String,
        Result<Option<crate::model::BusinessProfile>, String>,
    ),
    Asset(String, Result<Option<Vec<u8>>, String>),
    Video(u64, Result<Arc<tempfile::TempPath>, String>),
    VideoPoster(String, image::RgbaImage),
    Audio(u64, Result<tempfile::TempPath, String>),
    Transcripts(String, Vec<crate::transcription::Item>),
    AttachmentPrepared(u64, u64, Result<attachments::Prepared, String>),
    Preferences(&'static str, Result<Value, String>),
    Mcp(&'static str, Result<Value, String>),
    Diagnostics(Result<Value, String>),
    Done(Result<Value, String>),
    Sent(String, Result<Message, String>),
    /// A voice message the service rejected before staging; its recording is
    /// still usable, and the reply target returns with it.
    VoiceFailed(Message, String, crate::recording::Recorded, Option<Message>),
    Edited(Message, Result<Message, String>),
    Forward(Result<crate::model::ForwardResult, String>),
    Deleted(
        crate::message_actions::DeleteScope,
        Result<crate::message_actions::DeleteResult, String>,
    ),
    Opened(Result<(String, Option<String>), String>),
    Older(String, u64, Result<MessagePage, String>),
    Newer(String, u64, Result<MessagePage, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Messages,
    Calls,
    Status,
}

struct PairingQr {
    image: Image,
    size: [u32; 2],
    logo: Option<qr::Logo>,
}

pub(super) struct State {
    context_menu: Option<context_menu::Open>,
    delete_chat: Option<Chat>,
    chat_actions: Vec<chat_actions::Pending>,
    chat_action_id: u64,
    viewport: [f32; 2],
    copy_generation: u64,
    story: Option<stories::Playback>,
    background: background::Background,
    config: Config,
    preferences: preferences::Panel,
    desktop_update: Option<crate::updates::UpdateState>,
    updating_server: Option<updates::Pending>,
    /// Waiting for a password, or for the system to install the package.
    installing_update: bool,
    mcp: mcp::Panel,
    picker: picker::Panel,
    contact: Option<Message>,
    typing_text: String,
    typing_sent_at: i64,
    window: Arc<std::sync::Mutex<Option<rune::WindowHandle>>>,
    reply: Option<Message>,
    /// The message being edited in the composer, and the draft it replaced.
    editing: Option<(Message, String)>,
    reaction_menu: Option<Message>,
    forwarding: Option<actions::Forwarding>,
    forward_search: TextEdit,
    voice: Option<audio::Voice>,
    voice_generation: u64,
    voice_next_tick: Option<f64>,
    voice_rate: f64,
    call: calling::Panel,
    devices: calling::DevicePanel,
    floating: Option<calling::Floating>,
    recording: Option<recording::Panel>,
    attachments: Option<attachments::Panel>,
    /// Batches whose preview closed but whose items the service has not staged yet.
    sending_attachments: Vec<attachments::Sending>,
    /// Rejected batches waiting for their chat to be open again.
    pending_attachments: Vec<attachments::Sending>,
    /// Rejected voice recordings waiting for their chat to be open again.
    pending_voices: Vec<recording::Recovered>,
    attachment_drag_over: bool,
    attachment_generation: u64,
    attachment_sequence: u64,
    diagnostics: diagnostics::Panel,
    section: Section,
    call_filter: sidebar::CallFilter,
    sidebar: rune_kit::shell::PaneState,
    /// The density the sidebar was sized for, so a settings change can resize it.
    compact_layout: bool,
    search: search::Panel,
    chat_search: search::Panel,
    global_search: search::Panel,
    global_search_actions: Option<global_search::Actions>,
    composer_focus_at: Option<std::time::Instant>,
    search_focus_at: Option<std::time::Instant>,
    history_focus: bool,
    highlighted: Option<String>,
    history_notice: Option<String>,
    attachments_open: bool,
    viewer: Option<Message>,
    viewer_zoom: media::Zoom,
    viewer_picture: media::PictureState,
    chat_bounds: [f32; 4],
    viewer_generation: u64,
    video: Option<video::Player>,
    video_status: Option<video::Status>,
    video_next_tick: Option<f64>,
    video_error: Option<String>,
    avatars: HashMap<String, Image>,
    avatar_versions: HashMap<String, i64>,
    images: HashMap<String, Image>,
    animations: animation::Player,
    image_sizes: HashMap<String, [u32; 2]>,
    image_order: VecDeque<String>,
    image_pending: HashSet<String>,
    image_failures: HashMap<String, (i64, Option<String>)>,
    logo: Option<Image>,
    startup_art: Vec<Image>,
    startup_error: Option<String>,
    snapshot: Snapshot,
    selected: Option<String>,
    draft: TextEdit,
    phone: TextEdit,
    sync_id: Option<String>,
    link_code: Option<String>,
    sync_edit: TextEdit,
    connection: preferences::ConnectionPanel,
    linking: bool,
    phone_country: phone::Picker,
    drafts: HashMap<String, String>,
    pending_sends: HashMap<String, (Message, Option<MessageCursor>)>,
    /// Your reactions shown before a snapshot carries them, by chat and message id.
    pending_reactions: HashMap<(String, String), (String, std::time::Instant)>,
    queued_reactions: HashSet<(String, String)>,
    queued_edits: HashMap<(String, String), String>,
    /// Each group's members for `@` mentions, asked for once per session.
    members: HashMap<String, Vec<crate::model::Member>>,
    members_pending: HashSet<String>,
    /// The highlighted member while typing a mention, the mention it belongs to,
    /// and one closed with Esc (by its `@` position).
    mention_index: usize,
    mention_seen: Option<(usize, String)>,
    mention_dismissed: Option<usize>,
    /// The `@Name` tags picked in each chat's draft and whom they name.
    draft_mentions: HashMap<String, Vec<(String, crate::model::Member)>>,
    /// The sticker whose sound is on (chat, sender, ID): it plays with the
    /// animation and both start over together.
    sticker_sound: Option<(String, String, String)>,
    phone_mode: bool,
    details: bool,
    gallery: Vec<Message>,
    gallery_kind: String,
    gallery_next: Option<MessageCursor>,
    gallery_loading: bool,
    /// The open chat details' business profile, by chat; `None` inside when it is not a business.
    business: Option<(String, Option<crate::model::BusinessProfile>)>,
    media_menu: Option<(String, Message)>,
    detached: bool,
    show_archived: bool,
    chat_kind: sidebar::ChatKind,
    search_kind: sidebar::ChatKind,
    chat_filter_open: bool,
    badge: Option<u32>,
    #[cfg(target_os = "windows")]
    taskbar_scale: f64,
    /// A WhatsApp link opened from outside, waiting for the connection.
    pending_link: Option<String>,
    /// A short confirmation shown at the bottom, and when it disappears.
    notice: Option<(String, Option<f64>)>,
    /// The last successful-catch-up token the interface has acted on.
    sync_completed: Option<u64>,
    sticker_jobs: usize,
    /// The viewport's message slice and the row version it was measured against.
    visible_timeline: (u64, std::ops::Range<usize>),
    prefetched: HashSet<String>,
    /// Latest known transcripts, by `transcript_key`, overriding loaded messages.
    transcripts: HashMap<String, crate::transcription::Transcript>,
    /// Transcripts shown in full instead of their beginning.
    transcripts_open: HashSet<String>,
    /// The on-screen voice messages last sent for transcription.
    transcript_request: Vec<(String, String)>,
    transcript_generation: Arc<std::sync::atomic::AtomicU64>,
    scroll_height: std::rc::Rc<std::cell::Cell<f32>>,
    scroll_thumb: rune::Live<[f32; 4]>,
    scroll_metrics: rune::Live<[f32; 2]>,
    busy: bool,
    queued: HashMap<String, bool>,
    offline: bool,
    authenticated: bool,
    focused: bool,
    /// The modifiers held down now, refreshed by `App::on_modifiers` wherever focus is and
    /// cleared on release, blur or focus loss. Shortcut hints and Shift-click affordances
    /// read this one copy instead of each installing a modifier callback.
    held_mods: rune::Mods,
    /// The pointer is over the message list.
    messages_hovered: bool,
    /// The pointer moved or entered the message list since Shift went down, so holding
    /// Shift to type never previews the selection by itself.
    pointer_since_shift: bool,
    /// The window is on screen (not minimized, hidden in the tray or covered).
    window_visible: bool,
    viewing_sent: Option<String>,
    second: i64,
    next_tick: Option<f64>,
    timeline: Vec<crate::model::Message>,
    /// Changes when message row identities or their order change, not on receipt edits.
    timeline_version: u64,
    loading_chat: bool,
    loading_older: bool,
    has_older: bool,
    has_newer: bool,
    loading_newer: bool,
    history_generation: u64,
    error: Option<String>,
    tx: tokio::sync::mpsc::UnboundedSender<Command>,
    rx: mpsc::Receiver<Event>,
    image_cache: Option<ImageCache>,
    qr: Option<PairingQr>,
    qr_payload: Option<String>,
    wake: Arc<std::sync::Mutex<UiWake>>,
}

/// The sidebar width that matches the chosen density. Switching density at
/// runtime resets any hand-dragged width to this profile's default.
fn density_sidebar(compact: bool) -> rune_kit::shell::PaneState {
    rune_kit::shell::PaneState::new(if compact { 294.0 } else { 380.0 })
        .range(if compact { 240.0 } else { 270.0 }, 500.0)
}

pub fn run(config: Config, initial_chat: Option<String>) -> Result<()> {
    let mut activate_on_ready = crate::updates::activate_after_install(&config);
    let window_title = if config
        .connect
        .as_deref()
        .is_some_and(|h| h.starts_with("wss://"))
    {
        if config.demo {
            "Brazap — WSS · Demo"
        } else {
            "Brazap — WSS"
        }
    } else if config.connect.is_some() {
        if config.demo {
            "Brazap — SSH · Demo"
        } else {
            "Brazap — SSH"
        }
    } else if config.demo {
        "Brazap — Demo"
    } else {
        "Brazap"
    };

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (events, incoming) = mpsc::channel();
    let wake = Arc::new(std::sync::Mutex::new(UiWake::default()));
    let thread_wake = wake.clone();
    let activation_events = events.clone();
    let ready = Arc::new(tokio::sync::Notify::new());
    let worker_ready = ready.clone();
    let ui_config = config.clone();
    let worker = std::thread::Builder::new()
        .name("brazap-service".into())
        .spawn(move || {
            procwatch::alloc::tag_thread("service");
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .on_thread_start(|| procwatch::alloc::tag_thread("async workers"))
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(worker(
                    config,
                    rx,
                    events,
                    thread_wake,
                    initial_chat,
                    worker_ready,
                )),
                Err(error) => {
                    log::error!("Could not start application runtime: {error}");
                }
            }
        })?;
    // Rune's headless snapshots have no native on_ready callback. Demo mode
    // never connects to WhatsApp, so its service can start immediately.
    if ui_config.demo {
        ready.notify_one();
    }
    let window = Arc::new(std::sync::Mutex::new(None));
    let window_created = window.clone();
    let compact_demo = ui_config.compact_demo();
    let mut state = State {
        context_menu: None,
        delete_chat: None,
        chat_actions: Vec::new(),
        chat_action_id: 0,
        viewport: [1180.0, 800.0],
        copy_generation: 0,
        background: Default::default(),
        connection: preferences::ConnectionPanel::new(&ui_config),
        config: ui_config,
        preferences: Default::default(),
        desktop_update: None,
        updating_server: None,
        installing_update: false,
        mcp: Default::default(),
        picker: Default::default(),
        contact: None,
        typing_text: String::new(),
        typing_sent_at: 0,
        window,
        reply: None,
        editing: None,
        reaction_menu: None,
        forwarding: None,
        forward_search: TextEdit::new(""),
        voice: None,
        voice_generation: 0,
        voice_next_tick: None,
        voice_rate: 1.0,
        call: Default::default(),
        devices: Default::default(),
        floating: None,
        recording: None,
        attachments: None,
        sending_attachments: Vec::new(),
        pending_attachments: Vec::new(),
        pending_voices: Vec::new(),
        attachment_drag_over: false,
        attachment_generation: 0,
        attachment_sequence: 0,
        diagnostics: diagnostics::Panel::default(),
        section: Section::Messages,
        call_filter: sidebar::CallFilter::All,
        story: None,
        sidebar: density_sidebar(compact_demo),
        compact_layout: compact_demo,
        search: search::Panel::default(),
        chat_search: search::Panel::default(),
        global_search: search::Panel::default(),
        global_search_actions: None,
        composer_focus_at: None,
        search_focus_at: None,
        history_focus: false,
        highlighted: None,
        history_notice: None,
        attachments_open: false,
        viewer: None,
        viewer_zoom: media::Zoom::default(),
        viewer_picture: media::PictureState::default(),
        chat_bounds: [333.0, 16.0, 831.0, 768.0],
        viewer_generation: 0,
        video: None,
        video_status: None,
        video_next_tick: None,
        video_error: None,
        avatars: HashMap::new(),
        avatar_versions: HashMap::new(),
        images: HashMap::new(),
        animations: Default::default(),
        image_sizes: HashMap::new(),
        image_order: VecDeque::new(),
        image_pending: HashSet::new(),
        image_failures: HashMap::new(),
        logo: None,
        startup_art: Vec::new(),
        startup_error: None,
        snapshot: Snapshot::default(),
        selected: None,
        draft: TextEdit::new(""),
        phone: TextEdit::new(""),
        sync_id: None,
        link_code: None,
        sync_edit: TextEdit::new(""),
        linking: false,
        phone_country: phone::Picker::default(),
        drafts: HashMap::new(),
        pending_sends: HashMap::new(),
        pending_reactions: HashMap::new(),
        queued_reactions: HashSet::new(),
        queued_edits: HashMap::new(),
        members: HashMap::new(),
        members_pending: HashSet::new(),
        mention_index: 0,
        mention_seen: None,
        mention_dismissed: None,
        draft_mentions: HashMap::new(),
        sticker_sound: None,
        phone_mode: false,
        details: false,
        gallery: Vec::new(),
        gallery_kind: "media".into(),
        gallery_next: None,
        gallery_loading: false,
        business: None,
        media_menu: None,
        detached: false,
        show_archived: false,
        chat_kind: sidebar::ChatKind::All,
        search_kind: sidebar::ChatKind::All,
        chat_filter_open: false,
        badge: None,
        #[cfg(target_os = "windows")]
        taskbar_scale: 0.0,
        pending_link: None,
        notice: None,
        sync_completed: None,
        sticker_jobs: 0,
        visible_timeline: (0, 0..0),
        prefetched: HashSet::new(),
        transcripts: HashMap::new(),
        transcripts_open: HashSet::new(),
        transcript_request: Vec::new(),
        transcript_generation: Default::default(),
        scroll_height: std::rc::Rc::new(std::cell::Cell::new(1.0)),
        scroll_thumb: rune::Live::new([0.0; 4]),
        scroll_metrics: rune::Live::new([0.0; 2]),
        busy: false,
        queued: Default::default(),
        offline: false,
        authenticated: false,
        focused: false,
        held_mods: rune::Mods::default(),
        messages_hovered: false,
        pointer_since_shift: false,
        window_visible: true,
        viewing_sent: None,
        second: crate::model::now(),
        next_tick: None,
        timeline: Vec::new(),
        timeline_version: 0,
        loading_chat: false,
        loading_older: false,
        has_older: true,
        has_newer: false,
        loading_newer: false,
        history_generation: 0,
        error: (cfg!(windows) && std::env::args_os().any(|a| a == "--update-failed"))
            .then(|| "Could not install the update. Try again.".into()),
        tx,
        rx: incoming,
        image_cache: None,
        qr: None,
        qr_payload: None,
        wake,
    };
    if state.config.connect.is_some()
        && let Ok(Some(local)) = crate::settings::DesktopSettings::load(&state.config)
    {
        local.overlay(&mut state.preferences.value);
    }
    let spec = AppSpec {
        fonts: fonts::registered(),
        families: (
            "Inter, 'Brazap Emoji'",
            "ui-monospace, Inter, 'Brazap Emoji'",
        ),
        min_size: Some((860.0, 620.0)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new(window_title, (1180.0, 800.0), unreachable_state, view::view)
    };
    let mut app = App::new(spec)
        .maximized(true)
        .on_key_capture(global_search::capture_keys)
        .emoji_family("Brazap Emoji")
        // Bounded 4-8 MiB suballocation blocks keep the GPU memory a mostly idle chat window
        // reserves small. Buffers and textures still grow with their content.
        .gpu_memory_policy(rune::GpuMemoryPolicy::Manual {
            block_size: 4 * 1024 * 1024..8 * 1024 * 1024,
        })
        .on_visibility(|s, visible, _| s.set_visibility(visible))
        .on_focus(|s, focused, _| {
            s.focused = focused;
            if !focused {
                // A hover is over as soon as the window loses focus; don't leave the
                // selection preview stuck on when it comes back.
                s.messages_hovered = false;
                s.pointer_since_shift = false;
            }
            let _ = s.tx.send(Command::Focused(focused));
            s.update_viewing();
            s.sync_floating();
            // Windows drops the overlay when the taskbar button is recreated after a hide.
            s.badge = None;
            s.update_badge();
        })
        // Hear modifiers wherever focus is, including inside the composer, and with none held
        // on blur. Hints read the one copy; `on_key` remains the only place a chord runs.
        .on_modifiers(|s, mods, _| {
            // A fresh Shift press alone must not preview anything until the pointer moves
            // over the messages again; typing capitals keeps it still.
            if !mods.shift || !s.held_mods.shift {
                s.pointer_since_shift = false;
            }
            s.held_mods = mods;
        })
        .compositor(render::Renderer::default())
        .on_window(move |handle| {
            #[cfg(target_os = "windows")]
            crate::windows_integration::set_window_icon(handle);
            // The call window is created through this app too; keep the main one.
            if handle.key() != "floating-call"
                && let Ok(mut window) = window_created.lock()
            {
                *window = Some(handle.clone());
            }
        })
        .on_ready(move |handle| {
            // Rune also fires this on tray restores and for the call window.
            if handle.key() != "floating-call" && std::mem::take(&mut activate_on_ready) {
                handle.open();
            }
            ready.notify_one();
        });
    #[cfg(target_os = "windows")]
    {
        app = app.on_window_geometry(|s, geometry, _| {
            if geometry.scale_factor != s.taskbar_scale {
                s.taskbar_scale = geometry.scale_factor;
                s.badge = None;
                s.update_badge();
            }
            false
        });
    }
    let activation_app = app.handle();
    let activation_wake = state.wake.clone();
    crate::desktop_notifications::initialize(&state.config, move |chat, token| {
        emit(
            &activation_events,
            &activation_wake,
            Event::Activate(Some(chat)),
        );
        if let Some(token) = token {
            activation_app.activate(token);
        } else {
            activation_app.open();
        }
    });
    state.background.attach(app.handle(), state.config.demo);
    if state.background.tray.is_some() {
        app = app
            .keep_running()
            .release_gpu_when_closed()
            .on_close(background::close);
    }
    if let Ok(mut wake) = state.wake.lock() {
        wake.app = Some(app.handle());
    }
    state.floating = Some(calling::Floating::attach(&mut app));
    app.init(move || state)
        .try_run()
        .map_err(|error| anyhow::anyhow!("Could not open the desktop window: {error}"))?;
    // Quit drops the last command sender and flushes the shared session. A tray
    // close only hides the window; its state and service stay alive.
    let _ = worker.join();
    Ok(())
}

fn transcript_key(chat: &str, sender: &str, id: &str) -> String {
    format!("{chat}\u{1f}{sender}\u{1f}{id}")
}

fn unreachable_state() -> State {
    unreachable!("App::init supplies the application state")
}

fn setup(state: &mut State, wake: Waker) {
    let cache = ImageCache::new(wake.clone());
    let (width, height, pixels) =
        startup::embedded_pixels(include_bytes!(concat!(env!("OUT_DIR"), "/logo-192.rgba")));
    state.logo = Some(cache.rgba(width, height, pixels));
    state.image_cache = Some(cache);
    startup::sync_art(state);
    state.load_phone_flags(false);
    if let Ok(mut slot) = state.wake.lock() {
        slot.waker = Some(wake);
    }
}

fn emit(sender: &mpsc::Sender<Event>, wake: &Arc<std::sync::Mutex<UiWake>>, event: Event) {
    let app = wake.lock().ok().and_then(|wake| wake.app.clone());
    if let Some(app) = app {
        match event {
            Event::Snapshot(snapshot, started) => {
                app.update_if(move |state, tx| {
                    let changed = receive_snapshot(state, snapshot, started, tx);
                    if changed {
                        state.sync_floating();
                    }
                    changed
                });
                return;
            }
            Event::Call(result) => {
                app.update(move |state, _| state.receive_call_result(result));
                return;
            }
            Event::CallFrame(id, local, frame, pending) => {
                // Pixels wakes every window actually showing this stream; only
                // a new picture shape needs another layout.
                app.update_if(move |state, _| state.receive_call_frame(id, local, frame, pending));
                return;
            }
            Event::CallStatus(id, status) => {
                app.update_if(move |state, _| state.receive_call_status(&id, status));
                return;
            }
            Event::Devices(list) => {
                app.update_if(move |state, _| state.receive_devices(list));
                return;
            }
            Event::DeviceCheck(report, pending) => {
                app.update_if(move |state, _| state.receive_device_check(*report, &pending));
                return;
            }
            event => {
                if sender.send(event).is_ok()
                    && let Ok(wake) = wake.lock()
                    && let Some(waker) = &wake.waker
                {
                    waker();
                }
                return;
            }
        }
    }
    if sender.send(event).is_ok()
        && let Ok(wake) = wake.lock()
        && let Some(waker) = &wake.waker
    {
        waker();
    }
}

fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((1u64 << failures.saturating_sub(1).min(4)).min(15))
}

/// The watch notices when a server returns, so it retries sooner than a full
/// sync. The jitter keeps several desktops from returning at the same instant.
fn watch_delay(failures: u32) -> Duration {
    let jitter = 0.75 + f64::from(uuid::Uuid::new_v4().as_bytes()[0]) / 510.0;
    retry_delay(failures)
        .min(Duration::from_secs(4))
        .mul_f64(jitter)
}

async fn worker(
    config: Config,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    events: mpsc::Sender<Event>,
    wake: Arc<std::sync::Mutex<UiWake>>,
    initial_chat: Option<String>,
    ready: Arc<tokio::sync::Notify>,
) {
    let wss = config
        .connect
        .as_deref()
        .is_some_and(|host| host.starts_with("wss://"));
    let mut new_device = wss && !config.data_dir.join("sync.key").exists();
    let (instance, device_id) = loop {
        let open = async {
            let id = wss.then(|| ipc::devices::local_id(&config)).transpose()?;
            let instance = ipc::open_or_connect(config.clone(), Some(ready.clone())).await?;
            Ok::<_, anyhow::Error>((instance, id))
        };
        match open.await {
            Ok(pair) => break pair,
            Err(error) => {
                log::warn!("Could not open service: {error:#}");
                let message = if wss {
                    "Could not read or save this device’s key. Check folder permissions and try again."
                } else {
                    "Could not start the local service. Try again."
                };
                emit(&events, &wake, Event::SnapshotFailed(message.into()));
                loop {
                    match commands.recv().await {
                        Some(Command::Refresh) => break,
                        Some(_) => {}
                        None => return,
                    }
                }
            }
        }
    };
    let remote = instance.remote.clone();
    let mut queue = match offline::Queue::open(&config, events.clone(), wake.clone()) {
        Ok(q) => Some(q),
        Err(e) => {
            log::warn!("Offline queue unavailable: {e:#}");
            None
        }
    };
    let mut deliveries = tokio::task::JoinSet::new();
    let mut denied = false;
    let mut enrollment = tokio::task::JoinSet::new();
    let mut retry_queue = tokio::time::interval(Duration::from_secs(1));
    retry_queue.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    if let Some(service) = &instance.owned {
        match service.desktop_bootstrap().await {
            Ok(Some(mut snapshot)) => {
                if let Some(q) = queue.as_mut() {
                    if let Err(e) = q.observe(&snapshot) {
                        log::warn!("Offline storage: {e:#}");
                        snapshot.delivery_scope = None;
                    }
                    q.connected = false;
                } else {
                    snapshot.delivery_scope = None;
                }
                emit(&events, &wake, Event::Snapshot(snapshot, Instant::now()))
            }
            Ok(None) => {}
            Err(error) => log::debug!("Could not read the initial chat list: {error:#}"),
        }
    } else if config.connect.is_some()
        && let Some(q) = queue.as_mut()
    {
        // Never shown here: it only spares the first sync the rows that did not change.
        match tokio::task::block_in_place(|| q.saved_list()) {
            Ok(saved) => remote.resume(saved),
            Err(error) => log::warn!("Could not read the saved chat list: {error:#}"),
        }
    }
    if let Some(chat) = initial_chat {
        emit(&events, &wake, Event::Activate(Some(chat)));
    }
    let mut selected = None;
    let mut viewing = None;
    let mut focused = false;
    let mut visible = true;
    let mut alerts = alerts::Alerts::new(&config);
    let attachment_slots = Arc::new(tokio::sync::Semaphore::new(1));
    let avatar_slots = Arc::new(tokio::sync::Semaphore::new(2));
    let media_slots = Arc::new(tokio::sync::Semaphore::new(4));
    // Remote photo and sticker thumbnails without retained media may wait
    // for a download. Limit them before they queue for the four media slots.
    let download_slots = Arc::new(tokio::sync::Semaphore::new(3));
    let sticker_slots = Arc::new(tokio::sync::Semaphore::new(2));
    let mut assets = tokio::task::JoinSet::new();
    let network = config.connect.is_some();
    let (update_target, targets) = tokio::sync::watch::channel(None);
    let follow_updates =
        network && (!config.demo || std::env::var("BRAZAP_DEMO_UPDATE").as_deref() == Ok("check"));
    if follow_updates {
        let events = events.clone();
        let wake = wake.clone();
        assets.spawn(crate::updates::desktop::follow(
            config.clone(),
            targets,
            move |update| {
                emit(&events, &wake, Event::DesktopUpdate(update));
            },
        ));
    }
    let desktop_calls = Arc::new(crate::calling::DesktopCalls::default());
    if network && let Ok(Some(local)) = crate::settings::DesktopSettings::load(&config) {
        desktop_calls.configure(local.calls);
    }
    let (device_checks, checks) = tokio::sync::mpsc::unbounded_channel();
    assets.spawn(calling::run_checks(
        checks,
        config.demo,
        events.clone(),
        wake.clone(),
    ));
    let mut interval = tokio::time::interval(if network {
        Duration::from_secs(10)
    } else {
        Duration::from_millis(700)
    });
    let (dirty, mut changes) = tokio::sync::mpsc::channel(1);
    if network {
        let profile = config.clone();
        let (sender, ui) = (events.clone(), wake.clone());
        assets.spawn(async move {
            if let Err(error) =
                ipc::serve_activation(&profile, |chat| emit(&sender, &ui, Event::Activate(chat)))
                    .await
            {
                log::warn!("Local desktop activation failed: {error:#}");
            }
        });
        let watcher = remote.clone();
        assets.spawn(async move {
            let mut cursor = Value::Null;
            let mut failures = 0u32;
            let mut connected: Option<Instant> = None;
            loop {
                let watch = watcher.request("brazap/watch", cursor.clone());
                match tokio::time::timeout(Duration::from_secs(40), watch).await {
                    Ok(Ok(next)) => {
                        // The first connection of a launch is not a recovery.
                        let recovered = cursor.is_null() && failures > 0;
                        connected.get_or_insert_with(Instant::now);
                        if next != cursor {
                            cursor = next;
                            let _ = dirty.send(recovered).await;
                        }
                    }
                    _ => {
                        // Every return costs a full list. A link that dropped
                        // again within seconds starts at the longest delay.
                        failures = match connected.take() {
                            Some(at) if at.elapsed() >= retry_delay(u32::MAX) => 1,
                            Some(_) => 3,
                            None => failures.saturating_add(1),
                        };
                        tokio::time::sleep(watch_delay(failures)).await;
                        cursor = Value::Null;
                    }
                }
            }
        });
    }
    let mut refresh_again = false;
    let mut force_refresh = false;
    // Resuming after sleep must not replay every missed polling tick.
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut snapshot_retry_at = None;
    let mut snapshot_failures = 0u32;
    let mut snapshot_loaded = false;
    // A complete, accepted local snapshot can be reused until the service
    // changes. Bound the interval for clock-based state such as timed mutes.
    let mut local_snapshot: Option<(u64, Instant)> = None;
    let mut local_revisions = instance
        .owned
        .as_ref()
        .filter(|_| !network)
        .map(|service| service.revision_handle().subscribe());
    let mut next_local_wake = tokio::time::Instant::now();
    let (snapshot_done, mut snapshot_results) = tokio::sync::mpsc::unbounded_channel::<(
        u64,
        Option<String>,
        Instant,
        Result<Option<Snapshot>, anyhow::Error>,
        Value,
    )>();
    let mut snapshot_generation = 0u64;
    let mut snapshot_pending = false;
    // The pending request started before the server came back.
    let mut snapshot_outdated = false;
    let mut last_recovery: Option<Instant> = None;
    let mut call_tick = tokio::time::interval(Duration::from_millis(100));
    call_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut preview_call: Option<crate::calling::LiveCall> = None;
    let mut expiry_tick = tokio::time::interval(Duration::from_secs(1));
    expiry_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let sequences = Arc::new(std::sync::Mutex::new([0u64; 2]));
    // At most one unconsumed preview per direction, including minimized windows.
    let frame_pending: [Arc<std::sync::atomic::AtomicBool>; 2] =
        std::array::from_fn(|_| Arc::new(std::sync::atomic::AtomicBool::new(false)));
    // Previews are fetched off this loop, so a slow service never delays chat
    // selection, sends or call controls behind a video frame.
    let frames_in_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Pictures decoded in this process have a task of their own: nothing this
    // loop waits for may hold back a frame.
    let in_process = network || instance.owned.is_some();
    let (shown_call, watched_call) = tokio::sync::watch::channel(None);
    if in_process {
        let owned = instance.owned.clone();
        let calls = desktop_calls.clone();
        let (events, wake, pending) = (events.clone(), wake.clone(), frame_pending.clone());
        assets.spawn(calling::show_pictures(
            watched_call,
            move |id: &str, local, after| match &owned {
                Some(service) if !network => service.call_preview_now(id, local, after),
                _ => calls.preview(id, local, after),
            },
            pending,
            move |event| emit(&events, &wake, event),
        ));
    }
    loop {
        shown_call.send_replace(preview_call.clone().filter(|c| !c.ended()));
        tokio::select! {
            _=retry_queue.tick(),if queue.as_ref().is_some_and(|q|q.pending && q.connected && q.online)=>{
                if let Some(q)=queue.as_mut() && let Err(e)=q.start(&remote,&mut deliveries) {log::warn!("Delivery: {e:#}");}
            }
            Some(result)=deliveries.join_next(),if !deliveries.is_empty()=>{
                if let Ok((scope,job,outcome))=result && let Some(q)=queue.as_mut(){
                    if let Err(e)=q.finish(scope,job,outcome){log::warn!("Delivery result: {e:#}");}
                    if let Err(e)=q.start(&remote,&mut deliveries){log::warn!("Delivery: {e:#}");}
                    force_refresh=true;
                    interval.reset_immediately();
                }
            }
            Some(result)=enrollment.join_next(),if !enrollment.is_empty()=>{
                if matches!(result,Ok(Ok(()))){
                    denied=false;force_refresh=true;snapshot_retry_at=None;interval.reset_immediately();
                }else if !result.is_err_and(|e|e.is_cancelled()){
                    emit(&events,&wake,Event::LinkFailed);
                }
            }
            Some(recovered)=changes.recv(),if network && !denied=>{
                // The server is back: skip the wait. An unstable link gets this
                // only once per longest delay and otherwise keeps backing off.
                if recovered && last_recovery.is_none_or(|at| at.elapsed()>=retry_delay(u32::MAX)) {
                    last_recovery=Some(Instant::now());
                    snapshot_retry_at=None;
                    snapshot_outdated=snapshot_pending;
                    if let Some(q)=queue.as_mut() && let Err(e)=q.resume() {log::warn!("Offline queue: {e:#}");}
                }
                if snapshot_pending { refresh_again=true; } else { interval.reset_immediately(); }
            }
            command=commands.recv()=>{
                if matches!(&command,Some(Command::Refresh|Command::Focused(_)|Command::Visible(_)|Command::Viewing(_)|Command::Select(..)|Command::Deselect)) {
                    refresh_again|=snapshot_pending;
                    force_refresh|=!network || matches!(&command,Some(Command::Refresh));
                }
                match command {
                    Some(Command::LinkDevice(code))=>{
                        if !denied || !enrollment.is_empty(){continue;}
                        let (config,events,wake)=(config.clone(),events.clone(),wake.clone());
                        enrollment.spawn(async move {
                            if code.is_empty(){
                                ipc::devices::ask(&config,move |code|emit(&events,&wake,Event::LinkCode(code))).await
                            }else{
                                ipc::devices::pair(&config,&code).await
                            }
                        });
                        continue;
                    }
                    Some(Command::CancelLink)=>{enrollment.abort_all();continue;}
                    Some(Command::Durable(scope,command))=>{
                        if let Some(q)=queue.as_mut(){
                            if let Err(e)=q.accept(scope,*command).await { log::warn!("Queue: {e:#}");}
                            if let Err(e)=q.start(&remote,&mut deliveries){log::warn!("Delivery: {e:#}");}
                        }
                        continue;
                    }
                    Some(Command::Revise(id,text))=>{
                        if let Some(q)=queue.as_mut() && q.revise(id,text).is_err(){
                            emit(&events,&wake,Event::Done(Err("This message is already being sent.".into())));
                        }
                        continue;
                    }
                    Some(Command::Deselect)=>{
                        selected=None;viewing=None;snapshot_generation=snapshot_generation.wrapping_add(1);
                        snapshot_retry_at=None;interval.reset_immediately();continue;
                    }
                    Some(Command::ManageChat(id,jid,change))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=change.execute(&remote,&jid).await;
                            emit(&events,&wake,Event::ChatManaged(id,Instant::now(),result));
                        });continue;
                    }
                    Some(Command::SendSticker(chat,hash,id,reply))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("send_sticker",json!({"chat":chat,"hash":hash,"message_id":id,"reply_to":reply})).await
                                .and_then(|v|Ok(serde_json::from_value(v["message"].clone())?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Sent(id,result));
                        });continue;
                    }
                    Some(Command::CopyMedia(generation,message))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();let config=config.clone();
                        assets.spawn(async move {
                            let result=context_menu::prepare_copy(&remote,&config,message).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::MediaCopied(generation,result));
                        });continue;
                    }
                    Some(Command::Sticker(name,args,done))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call(name,args).await.map(|result|{
                                if result["sync_pending"].as_bool()==Some(true) {
                                    "My stickers updated on this device. WhatsApp sync is pending."
                                } else {
                                    done
                                }
                            }).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::StickerDone(result));
                        });continue;
                    }
                    Some(Command::CopyProfile(generation,jid))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=context_menu::copy_profile(&remote,jid).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::MediaCopied(generation,result));
                        });continue;
                    }
                    Some(Command::SaveProfile(jid,path))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=context_menu::save_profile(&remote,jid,path).await.map(|_|json!({"saved":true})).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Done(result));
                        });continue;
                    }
                    Some(Command::ReplyStatus(sender,id,text,message_id))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("reply_status",json!({"sender":sender,"id":id,"text":text,"message_id":message_id})).await
                                .and_then(|v|Ok(serde_json::from_value(v["message"].clone())?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::StatusReplied(message_id,result));
                        });continue;
                    }
                    Some(Command::ViewStatus(sender,id))=>{
                        let remote=remote.clone();
                        assets.spawn(async move {
                            if let Err(error)=remote.call("view_status",json!({"sender":sender,"id":id})).await { log::debug!("Could not mark status viewed: {error}"); }
                        });continue;
                    }
                    Some(Command::NextAudio(generation,message))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("next_audio",json!({"chat":message.chat,"cursor":message.cursor()})).await
                                .and_then(|v|Ok(serde_json::from_value(v["message"].clone())?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::NextAudio(generation,result));
                        });continue;
                    }
                    None=>break,
                    Some(Command::Refresh)=>{
                        snapshot_retry_at=None;
                        interval.reset_immediately();
                        continue;
                    }
                    Some(Command::UpdateServer(version))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            // The connection may drop before the acknowledgement. Never replay
                            // the install request. Only a fresh sync can confirm success.
                            let request=remote.request("brazap/updates/install",json!({"version":version}));
                            match tokio::time::timeout(Duration::from_secs(60),request).await {
                                Ok(Ok(value)) if value["restarting"] == true => return,
                                Ok(Err(error)) if !error.is::<ipc::RemoteRejection>() => {
                                    log::warn!("Lost server update response: {error:#}");
                                    return;
                                }
                                Err(_) => return,
                                response => log::warn!("Server refused update: {response:?}"),
                            }
                            emit(&events,&wake,Event::ServerUpdateRejected(version));
                        });continue;
                    }
                    Some(Command::Update)=>{
                        if follow_updates { update_target.send_modify(|_|{}); }
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.request("brazap/updates",json!({"download":true})).await
                                .and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Update(result));
                        });continue;
                    }
                    Some(Command::Call(name,args))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        if network {
                            let calls=desktop_calls.clone();
                            let demo=config.demo;
                            assets.spawn(async move{
                                let mut granted=None;
                                let result=calls.action(&remote,name,args,demo,|id|{
                                    granted=Some(id);
                                    emit(&events,&wake,Event::Call(Ok(Value::Null)));
                                }).await;
                                if let Some(id)=&granted && result.is_err(){
                                    emit(&events,&wake,Event::Call(Ok(json!({"disconnected":id}))));
                                }else if granted.is_none(){
                                    emit(&events,&wake,Event::Call(result.map(|_|Value::Null).map_err(|e|e.to_string())));
                                }
                            });
                            continue;
                        }
                        assets.spawn(async move {
                            let result=remote.call(name,args).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Call(result));
                        });continue;
                    }
                    Some(Command::Business(chat))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("business_profile",json!({"chat":chat})).await.and_then(|v|Ok(serde_json::from_value(v["business"].clone())?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Business(chat,result));
                        });continue;
                    }
                    Some(Command::Gallery(chat,kind,cursor))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("chat_media",json!({"chat":chat,"kind":kind,"cursor":cursor})).await.and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Gallery(chat,kind,result));
                        });continue;
                    }
                    Some(Command::Transcribe(current,generation,chat,items,retry,redo))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            use std::sync::atomic::Ordering::Relaxed;
                            let mut pending=items;
                            let mut retry=retry;
                            // Poll until every message is finished or a newer view replaces this one.
                            while current.load(Relaxed)==generation && !pending.is_empty() {
                                match remote.call("transcribe",json!({"chat":chat,"items":pending,"visible":true,"retry":retry,"redo":redo && !retry.is_empty()})).await
                                    .and_then(|v|Ok(serde_json::from_value::<Vec<crate::transcription::Item>>(v["items"].clone())?)) {
                                    Ok(results)=>{
                                        pending=results.iter().filter(|item|item.transcript.as_ref().is_some_and(|t|!t.finished())).map(|item|(item.sender.clone(),item.id.clone())).collect();
                                        if current.load(Relaxed)==generation {
                                            emit(&events,&wake,Event::Transcripts(chat.clone(),results));
                                        }
                                    }
                                    Err(error)=>{
                                        log::debug!("Could not request transcripts: {error:#}");
                                        break;
                                    }
                                }
                                retry=Vec::new();
                                tokio::time::sleep(Duration::from_millis(1200)).await;
                            }
                        });continue;
                    }
                    Some(Command::Prefetch(chat,items))=>{
                        let remote=remote.clone();
                        assets.spawn(async move {if let Err(error)=remote.call("prepare_media",json!({"chat":chat,"items":items})).await{log::debug!("Could not prepare media: {error}");}});
                        continue;
                    }
                    Some(Command::Members(chat))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("group_members",json!({"chat":chat})).await.and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Members(chat,result));
                        });continue;
                    }
                    Some(Command::Search(request))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("search",json!({"query":request.query,"chat":request.chat,"cursor":request.cursor,"kind":request.kind})).await.and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Search(request,result));
                        });continue;
                    }
                    Some(Command::Jump(message, generation))=>{
                        selected=Some(message.chat.clone());
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("message_window",json!({"chat":message.chat,"sender":message.sender,"id":message.id})).await.and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Jump(message,generation,result));
                        });continue;
                    }
                    Some(Command::Stickers(sync))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let name=if sync {"sync_stickers"} else {"sticker_catalog"};
                            let result=remote.call(name,json!({})).await
                                .and_then(|value| Ok(serde_json::from_value(value)?))
                                .map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Stickers(sync,result));
                        });continue;
                    }
                    Some(Command::RememberEmoji(emoji))=>{
                        let remote=remote.clone();assets.spawn(async move {let _=remote.call("remember_emoji",json!({"emoji":emoji})).await;});continue;
                    }
                    Some(Command::Asset(key,request,may_download))=>{
                        let slots=match &request {
                            AssetRequest::Avatar{..}|AssetRequest::Profile{..}=>avatar_slots.clone(),
                            AssetRequest::Sticker{..}=>sticker_slots.clone(),
                            _=>media_slots.clone(),
                        };
                        let downloads=(network && may_download).then(||download_slots.clone());
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let _download=match downloads {
                                Some(slots)=>Some(slots.acquire_owned().await),
                                None=>None,
                            };
                            let _permit=slots.acquire_owned().await;
                            let result=remote.asset(request).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Asset(key,result));
                        });
                        continue;
                    },
                    Some(Command::Video(generation,message,need_poster))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=async {
                                let file=tempfile::Builder::new().prefix("brazap-video-").suffix(".mp4").tempfile()?.into_temp_path();
                                remote.call("save_attachment",json!({"chat":message.chat,"sender":message.sender,"id":message.id,"path":file.to_string_lossy()})).await?;
                                Ok::<_,anyhow::Error>(Arc::new(file))
                            }.await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Video(generation,result.clone()));
                            if need_poster && let Ok(file)=result {
                                match crate::playback::loaded_video_poster(file).await {
                                    Ok(frame)=>emit(&events,&wake,Event::VideoPoster(media::video_poster_key(&message),frame)),
                                    Err(error)=>log::debug!("Could not read first video frame: {error:#}"),
                                }
                            }
                        });continue;
                    }
                    Some(Command::Audio(generation,message))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=async {
                                let suffix=match message.mime.as_deref(){Some("audio/mpeg")=>".mp3",Some("audio/mp4")=>".m4a",Some("audio/wav")=>".wav",_=>".ogg"};
                                let file=tempfile::Builder::new().prefix("brazap-audio-").suffix(suffix).tempfile()?.into_temp_path();
                                // A sticker with sound plays the audio inside the sticker.
                                let method=if message.kind=="sticker" {"save_sticker_sound"} else {"save_attachment"};
                                remote.call(method,json!({"chat":message.chat,"sender":message.sender,"id":message.id,"path":file.to_string_lossy()})).await?;
                                tokio::task::spawn_blocking(move||crate::playback::prepare_audio(file)).await?
                            }.await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Audio(generation,result));
                        });continue;
                    }
                    Some(Command::PrepareAttachment(generation,id,source))=>{
                        let events=events.clone();let wake=wake.clone();let slots=attachment_slots.clone();
                        assets.spawn(async move {
                            let _permit=slots.acquire_owned().await;
                            let result=attachments::prepare(source).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::AttachmentPrepared(generation,id,result));
                        });continue;
                    }
                    Some(Command::SendAttachments(chat,album,timestamp,uploads))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            // Photos and videos sent together go as one album, opened before its first item.
                            let videos=uploads.iter().filter(|u|u.album&&u.kind=="video").count();
                            let images=uploads.iter().filter(|u|u.album).count()-videos;
                            let mut album_result=None;
                            for upload in uploads {
                                let result=async {
                                    let mut album_id=None;
                                    if let Some(album)=album.as_ref().filter(|_|upload.album) {
                                        if album_result.is_none() {
                                            album_result=Some(remote.call("start_album",json!({"chat":chat,"images":images,"videos":videos,"identity":{"message_id":album,"timestamp":timestamp}})).await.map_err(|e|format!("{e:#}")));
                                        }
                                        album_result.as_ref().unwrap().as_ref().map_err(|e|anyhow::anyhow!("{e}"))?;
                                        album_id=Some(album);
                                    }
                                    // Start the next upload once this one has its ordered
                                    // send slot and owns an open handle to its source.
                                    let value=remote.call_upload("send_attachment",json!({"chat":chat,"path":upload.path,"kind":upload.kind,"caption":upload.caption,"view_once":upload.view_once,"mentions":upload.mentions,"mention_everyone":upload.mention_everyone,"album":album_id,"reply_to":upload.reply,"identity":{"message_id":upload.id,"timestamp":timestamp},"early":true})).await?;
                                    anyhow::Ok(serde_json::from_value(value["message"].clone())?)
                                }.await.map_err(|e|format!("{e:#}"));
                                emit(&events,&wake,Event::Sent(upload.id,result));
                            }
                        });continue;
                    }
                    Some(Command::SendVoice(message,reply,source))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let reply_to=reply.as_ref().map(Message::cursor);
                            let note=match source {
                                recording::VoiceSource::Ready(note)=>Ok(note),
                                recording::VoiceSource::Capture(capture)=>
                                    tokio::task::spawn_blocking(move||capture.finished()).await
                                        .map_err(|e|format!("{e}"))
                                        .and_then(|result|result.map_err(|e|format!("{e}"))),
                            };
                            let note=match note {
                                Ok(note)=>note,
                                Err(error)=>{
                                    emit(&events,&wake,Event::Sent(message.id,Err(error)));
                                    return;
                                }
                            };
                            let value=remote.call_upload("send_voice",json!({
                                "chat": &message.chat, "path": note.path.to_string_lossy(),
                                "duration_seconds": note.duration_seconds, "waveform": &note.waveform,
                                "reply_to": reply_to, "view_once": message.kind == "view_once",
                                "identity": {"message_id": &message.id, "timestamp": message.timestamp},
                            })).await;
                            match value {
                                Ok(value)=>{
                                    let result=serde_json::from_value(value["message"].clone())
                                        .map_err(|e|format!("{e:#}"));
                                    emit(&events,&wake,Event::Sent(message.id,result));
                                }
                                // `early` means a rejected upload never reached the
                                // archive, so the recording is still the draft's.
                                Err(error)=>emit(&events,&wake,Event::VoiceFailed(
                                    message,format!("{error:#}"),note,reply,
                                )),
                            }
                        });continue;
                    }
                    Some(Command::Preferences(action,args))=>{
                        if action=="logout" {
                            if let Some(q)=queue.as_mut(){let _=q.clear();}
                            local_snapshot=None;
                            snapshot_generation=snapshot_generation.wrapping_add(1);
                            selected=None;
                            viewing=None;
                            preview_call=None;
                            snapshot_retry_at=None;
                            interval.reset_immediately();
                        }
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let method=match action {"devices"|"device_decide"|"revoke"|"invite"=>"brazap/devices","get"|"usage"=>"brazap/settings","save"=>"brazap/settings/save","patch"=>"brazap/settings/patch","privacy"=>"brazap/privacy","privacy_set"=>"brazap/privacy/set","clear"=>"brazap/cache/clear","logout"=>"brazap/logout","typing"=>"brazap/typing",_=>"brazap/updates"};
                            let mut result=remote.request(method,args).await.map_err(|e|format!("{e:#}"));
                            if action=="privacy_set" && result.is_ok(){result=remote.request("brazap/privacy",json!({})).await.map_err(|e|format!("{e:#}"));}
                            if action!="typing" {emit(&events,&wake,Event::Preferences(action,result));}
                        });continue;
                    }
                    Some(Command::Mcp(action,args))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let method=match action {"status"=>"brazap/mcp/status","decide"=>"brazap/mcp_decide","revoke"=>"brazap/mcp_revoke",_=>"brazap/mcp_clients"};
                            let result=remote.request(method,args).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Mcp(action,result));
                        });continue;
                    }
                    Some(Command::Diagnostics)=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.request("brazap/diagnostics",json!({})).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Diagnostics(result));
                        });continue;
                    }
                    Some(Command::Viewing(chat))=>{viewing=chat;}
                    Some(Command::NotificationSettings(options,language))=>{alerts.configure(options,language); continue;}
                    Some(Command::CallDevices(settings))=>{desktop_calls.configure(settings); continue;}
                    Some(Command::DeviceCheck(command))=>{let _=device_checks.send(command); continue;}
                    Some(Command::ListDevices)=>{
                        let (events,wake,demo)=(events.clone(),wake.clone(),config.demo);
                        assets.spawn(async move {
                            let list=tokio::task::spawn_blocking(move||crate::calling::devices::list(demo)).await;
                            emit(&events,&wake,Event::Devices(list.ok()));
                        });
                        continue;
                    }
                    Some(Command::Focused(now))=>{focused=now;interval.reset_immediately();}
                    Some(Command::Visible(now))=>{visible=now;}
                    Some(Command::Select(chat,generation))=>{
                        selected=Some(chat.clone());
                        snapshot_retry_at=None;
                        if network && let Some(q)=queue.as_mut() && !q.online
                            && let Ok(Some(snapshot))=q.cached(Some(&chat))
                            // A chat without a saved page has to come from the service.
                            && !snapshot.messages.is_empty(){
                            emit(&events,&wake,Event::Snapshot(snapshot,Instant::now()));
                            interval.reset_immediately();continue;
                        }
                        let reader=remote.clone();let loaded=events.clone();let ready=wake.clone();let requested=chat.clone();
                        assets.spawn(async move {
                            let result=reader.call("read_messages",json!({"chat":requested,"limit":crate::history::CHAT_PAGE_SIZE})).await
                                .and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&loaded,&ready,Event::Conversation(requested,generation,result));
                        });
                        // Only the focused, visible conversation advances read state
                        // via the heartbeat. Selection alone can come from a deep link.
                    }
                    // Nothing here waits on the service: a slow call never holds up the
                    // snapshot, images or other commands behind it.
                    Some(Command::React(chat,target,emoji))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let key=(chat.clone(),target.id.clone());
                            let result=remote.call("react_message",json!({"chat":chat,"target":target,"emoji":emoji})).await.map(|_|()).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Reacted(key,result));
                        });continue;
                    }
                    Some(Command::Tool(name,args))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call(name,args).await.map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Done(result));
                        });continue;
                    }
                    Some(Command::Send(message,reply,_))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("send_message",json!({"chat":message.chat,"text":message.text,"reply_to":reply,"message_id":message.id,"timestamp":message.timestamp,"mentions":message.mentions.iter().map(|m|m.jid.as_str()).collect::<Vec<_>>(),"mention_everyone":message.mentions_everyone})).await
                                .and_then(|v|Ok(serde_json::from_value(v["message"].clone())?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Sent(message.id,result));
                        });
                    }
                    Some(Command::Edit(message,text))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("edit_message",json!({"chat":message.chat,"id":message.id,"text":text})).await
                                .and_then(|v|Ok(serde_json::from_value(v["message"].clone())?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Edited(message,result));
                        });
                    }
                    Some(Command::Forward(source,destination,targets))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("forward_messages",json!({"source":source,"destination":destination,"targets":targets})).await.and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Forward(result));
                        });continue;
                    }
                    Some(Command::DeleteMessages(chat,targets,scope))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        let scope_name=match &scope {crate::message_actions::DeleteScope::ForMe=>"me",crate::message_actions::DeleteScope::ForEveryone=>"everyone"};
                        assets.spawn(async move {
                            let result=remote.call("delete_messages",json!({"chat":chat,"targets":targets,"scope":scope_name})).await.and_then(|v|Ok(serde_json::from_value(v)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Deleted(scope,result));
                        });continue;
                    }
                    // The opened chat comes back as a selection, which sets `selected`.
                    Some(Command::Open(address))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("open_chat",json!({"address":address})).await.and_then(|value|{
                                let chat=value["chat"].as_str().map(str::to_owned).ok_or_else(||anyhow::anyhow!("Missing chat address"))?;
                                Ok((chat,value["text"].as_str().map(str::to_owned)))
                            }).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Opened(result));
                        });continue;
                    }
                    Some(Command::Newer(chat,cursor,generation))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("newer_messages",json!({"chat":chat,"cursor":cursor,"limit":crate::history::CHAT_PAGE_SIZE})).await
                                .and_then(|value|Ok(serde_json::from_value(value)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Newer(chat,generation,result));
                        });continue;
                    }
                    Some(Command::Older(chat,cursor,generation))=>{
                        let remote=remote.clone();let events=events.clone();let wake=wake.clone();
                        assets.spawn(async move {
                            let result=remote.call("older_messages",json!({"chat":chat,"cursor":cursor})).await
                                .and_then(|value|Ok(serde_json::from_value(value)?)).map_err(|e|format!("{e:#}"));
                            emit(&events,&wake,Event::Older(chat,generation,result));
                        });continue;
                    }
                }
                interval.reset_immediately();
            }
            Some(_)=assets.join_next(), if !assets.is_empty()=>{},
            Some((generation,requested,started,result,activation))=snapshot_results.recv()=>{
                // A chat switch invalidates the page, not this device's notifications.
                let active_chat = if alerts::foreground(focused, visible) {viewing.as_deref()} else {None};
                let settings = result.as_ref().ok().and_then(Option::as_ref).map(|s| &s.settings);
                alerts.messages(&activation,active_chat,settings);
                snapshot_pending=false;
                let outdated=std::mem::take(&mut snapshot_outdated);
                if std::mem::take(&mut refresh_again){interval.reset_immediately();}
                if generation != snapshot_generation || requested != selected { force_refresh=true;interval.reset_immediately();continue; }
                match result {
                    Ok(None)=>continue,
                    Ok(Some(mut snapshot))=>{
                        new_device=false;
                        if let Some(q)=queue.as_mut() {
                            if let Err(e)=q.observe(&snapshot){ log::warn!("Offline storage: {e:#}"); q.online=false; snapshot.delivery_scope=None; }
                        }else{snapshot.delivery_scope=None;}
                        if follow_updates {
                            crate::updates::desktop::Target::observe(&update_target,&snapshot,snapshot_failures>0);
                        }
                        if network {
                            desktop_calls.observe(&mut snapshot.live_call);
                        } else {
                            // Keep active calls, typing expiry and startup on the
                            // original cadence, even between revision changes.
                            let connection = &snapshot.connection;
                            local_snapshot = ((connection.phase == Phase::Connected
                                // Offline with a restored session. Pairing and errors keep polling.
                                || (connection.phase == Phase::Reconnecting && connection.has_session))
                                && !connection.initial_sync
                                && snapshot.live_call.as_ref().is_none_or(|call| call.ended())
                                && snapshot.presence.as_ref().is_none_or(|p| p.activity.is_empty()))
                                .then_some((snapshot.revision, started));
                        }
                        snapshot_retry_at=None;
                        snapshot_failures=0;
                        snapshot_loaded=true;
                        alerts.call(snapshot.live_call.as_ref());
                        preview_call=snapshot.live_call.clone();
                        emit(&events,&wake,Event::Snapshot(snapshot,started));
                    },
                    Err(error)=>{
                        if let Some(q)=queue.as_mut(){q.online=false;}
                        if error.is::<ipc::devices::NotLinked>() && let Some(id)=device_id.as_ref(){
                            if let Some(q)=queue.as_mut(){let _=q.clear();}
                            alerts.call(None);preview_call=None;
                            selected=None;viewing=None;denied=true;
                            emit(&events,&wake,Event::LinkDevice(id.clone(),std::mem::take(&mut new_device)));
                            continue;
                        }
                        if network && !snapshot_loaded && let Some(q)=queue.as_mut()
                            && let Ok(Some(snapshot))=q.cached(selected.as_deref()){
                            snapshot_loaded=true;
                            emit(&events,&wake,Event::Snapshot(snapshot,started));
                            let _=q.report();
                        }
                        log::warn!("Could not load snapshot: {error}");
                        snapshot_failures=snapshot_failures.saturating_add(1);
                        // A request spanning suspend can expire as soon as the
                        // machine wakes. Keep the cached conversation and give
                        // a fresh request a chance before showing an error.
                        let delay=retry_delay(if outdated {1} else {snapshot_failures});
                        snapshot_retry_at=Some(tokio::time::Instant::now()+delay);
                        if network {interval.reset_after(delay);}
                        if !snapshot_loaded || snapshot_failures>1 {
                            let message = if config.connect.is_some() { SSH_LOAD_ERROR } else { SNAPSHOT_LOAD_ERROR };
                            emit(&events,&wake,Event::SnapshotFailed(message.into()));
                        }
                    },
                }
            },
            _=expiry_tick.tick(), if preview_call.is_some()=>{
                if preview_call.as_ref().is_some_and(|call| call.expired()) {
                    preview_call=None;
                    alerts.call(None);
                    if let Some(app)=wake.lock().ok().and_then(|w|w.app.clone()){
                        app.update_if(|state,_|state.expire_call());
                    }
                }
            },
            _=call_tick.tick(), if preview_call.as_ref().is_some_and(|c| !c.ended() && (c.camera || c.phase=="active"))=>{
                use std::sync::atomic::Ordering;
                let Some(call)=preview_call.clone() else { continue };
                if frames_in_flight.swap(true,Ordering::AcqRel) { continue; }
                let (remote,events,wake,sequences,frame_pending,in_flight)=(remote.clone(),events.clone(),wake.clone(),sequences.clone(),frame_pending.clone(),frames_in_flight.clone());
                let calls=desktop_calls.clone();
                let demo=config.demo;
                assets.spawn(async move {
                    let status=if network {
                        calls.status(&call.id,demo)
                    }else{
                        remote.request("brazap/call/status",json!({"id":call.id})).await.ok()
                            .and_then(|mut value|serde_json::from_value(value["status"].take()).ok().flatten())
                    };
                    if let Some(status)=status { emit(&events,&wake,Event::CallStatus(call.id.clone(),status)); }
                    // The service runs in another process and sends encoded pictures.
                    for (index,local) in [false,true].into_iter().enumerate() {
                        if in_process || frame_pending[index].load(Ordering::Acquire) || !(if local { call.camera } else { call.peer_camera }) { continue; }
                        let after=sequences.lock().unwrap_or_else(|e|e.into_inner())[index];
                        let Ok(mut value)=remote.request("brazap/call/frame",json!({"id":call.id,"local":local,"after":after})).await else { continue };
                        let Ok(Some(frame))=serde_json::from_value::<Option<crate::calling::EncodedFrame>>(value["frame"].take()) else { continue };
                        // Sequences are process-wide, so a reply that outlives its call is harmless.
                        sequences.lock().unwrap_or_else(|e|e.into_inner())[index]=frame.sequence;
                        let Ok(frame)=frame.decode() else { continue };
                        frame_pending[index].store(true,Ordering::Release);
                        let frame=if local { frame } else { calling::rotated(frame) };
                        emit(&events,&wake,Event::CallFrame(call.id.clone(),local,frame,frame_pending[index].clone()));
                    }
                    in_flight.store(false,Ordering::Release);
                });
            },
            // Watch keeps the latest revision unread during a snapshot or burst.
            // Wake immediately after idle, then keep the normal polling cadence.
            changed=async {
                if next_local_wake > tokio::time::Instant::now() {
                    tokio::time::sleep_until(next_local_wake).await;
                }
                local_revisions.as_mut().unwrap().changed().await
            },if local_revisions.is_some() && !snapshot_pending && !denied=>{
                if changed.is_err() {
                    local_revisions=None;
                } else {
                    next_local_wake=tokio::time::Instant::now()+interval.period();
                    interval.reset_immediately();
                }
            }
            _=interval.tick(),if !denied=>{
                // Keep a single cursor in flight, even in the tray. Unchanged
                // revisions below need only a heartbeat, not a full snapshot.
                if snapshot_pending || snapshot_retry_at.is_some_and(|at| tokio::time::Instant::now() < at) { continue; }
                // A scheduled poll can win the race with the revision wake.
                // Consume only changes already covered by this upcoming read.
                if let Some(rx)=&mut local_revisions && rx.borrow_and_update().has_changed() {
                    next_local_wake=tokio::time::Instant::now()+interval.period();
                }
                snapshot_pending=true;
                let notices=alerts.request();
                let focused=alerts::foreground(focused,visible);
                let force=std::mem::take(&mut force_refresh)||snapshot_failures>0;
                let generation=snapshot_generation;
                let owned=instance.owned.clone();
                let previous=local_snapshot.filter(|(_,at)| !force && at.elapsed()<Duration::from_secs(15));
                let remote=remote.clone();let done=snapshot_done.clone();let requested=selected.clone();let viewing=viewing.clone();let events=events.clone();let wake=wake.clone();
                // Keep the worker available for chat selection and page loads
                // while the complete sidebar snapshot is being assembled.
                assets.spawn(async move {
                    let mut activation = Value::Null;
                    if network {
                        let started=Instant::now();
                        let fetch=async {
                            // This exchange has a progress deadline and its own overall
                            // bound below. The ordinary RPC timeout can cut off an active transfer.
                            let mut value=remote.request_wait("brazap/sync",json!({"pid":std::process::id(),"viewing":viewing,"chat":requested,"focused":focused,"force":force,"notices":notices}),None).await?;
                            activation=value["activation"].take();
                            if activation["activate"]==true{
                                emit(&events,&wake,Event::Activate(activation["chat"].as_str().map(str::to_owned)));
                            }
                            if activation["pending"]==true {
                                let clients=tokio::time::timeout(Duration::from_secs(18),remote.request("brazap/mcp_clients",json!({}))).await?.map_err(|e|format!("{e:#}"));
                                emit(&events,&wake,Event::Mcp("clients",clients));
                            }
                            Ok::<Option<Snapshot>,anyhow::Error>(serde_json::from_value(value["snapshot"].take())?)
                        };
                        // The channel gives up on silence much sooner. This only
                        // bounds a first list that is still arriving.
                        let result=match tokio::time::timeout(Duration::from_secs(300),fetch).await{
                            Ok(result)=>result,
                            Err(error)=>Err(error.into()),
                        };
                        let _=done.send((generation,requested,started,result,activation));
                        return;
                    }
                    if let Ok(Ok(heartbeat)) = tokio::time::timeout(Duration::from_secs(3), remote.request("brazap/desktop",json!({"pid":std::process::id(),"chat":viewing,"focused":focused,"notices":notices}))).await {
                        activation=heartbeat;
                        if activation["activate"]==true {
                            emit(&events,&wake,Event::Activate(activation["chat"].as_str().map(str::to_owned)));
                        }
                        // Older services omit the revision and keep the full poll.
                        if previous.is_some_and(|(revision,_)| activation["revision"].as_u64()==Some(revision)) {
                            let _=done.send((generation,requested,Instant::now(),Ok(None),activation));
                            return;
                        }
                    }
                    let started=Instant::now();
                    let fetch=async {
                        match owned {
                            Some(service) => service.snapshot(requested.clone()).await,
                            None => remote.snapshot(requested.as_deref()).await,
                        }
                    };
                    let result=match tokio::time::timeout(Duration::from_secs(15),fetch).await {
                        Ok(result)=>result.map(Some),
                        Err(error)=>Err(error.into()),
                    };
                    let _=done.send((generation,requested,started,result,activation));
                });
            }
        }
    }
    assets.abort_all();
    while assets.join_next().await.is_some() {}
    if let Some(service) = instance.owned {
        service.shutdown().await;
    }
}

fn poll(state: &mut State, elapsed: f64, tx: &mut Tx) -> bool {
    locale::configure(&state.preferences.value.appearance);
    state.poll_mentions();
    // Notices stay for a few seconds once shown; "Creating sticker…" stays until it is done.
    if state.sticker_jobs == 0
        && let Some((_, expiry)) = &mut state.notice
    {
        match *expiry {
            None => {
                *expiry = Some(elapsed + 3.0);
                tx.wake_after(Duration::from_secs(3));
            }
            Some(at) if elapsed >= at => state.notice = None,
            Some(_) => {}
        }
    }
    state
        .background
        .localize(&state.preferences.value.appearance.language);
    use std::sync::atomic::Ordering::Relaxed;
    IMAGE_BYTES.store(
        state
            .images
            .values()
            .chain(state.avatars.values())
            .chain(state.logo.iter())
            .chain(state.startup_art.iter())
            .chain(state.picker.images.values())
            .chain(
                state
                    .attachments
                    .iter()
                    .flat_map(|p| p.items.iter())
                    .filter_map(|i| i.image.as_ref()),
            )
            .filter_map(|image| image.size())
            .map(|[w, h]| u64::from(w) * u64::from(h) * 16 / 3)
            .sum::<u64>()
            + animation::report()["estimated_bytes"].as_u64().unwrap_or(0),
        Relaxed,
    );
    IMAGE_COUNT.store(
        state.images.len()
            + state.avatars.len()
            + state.startup_art.len()
            + state.picker.images.len()
            + state
                .attachments
                .iter()
                .flat_map(|p| p.items.iter())
                .filter(|i| i.image.is_some())
                .count(),
        Relaxed,
    );
    MESSAGE_COUNT.store(state.timeline.len(), Relaxed);
    crate::diagnostics::IMAGE_TEXTURES.set(IMAGE_BYTES.load(Relaxed) as usize);
    let mut changed = updates::poll_server(state, tx);
    changed |= preferences::search::poll(state);
    while let Ok(event) = state.rx.try_recv() {
        match event {
            Event::MediaCopied(generation, result) => {
                if generation == state.copy_generation {
                    match result {
                        Ok(content) => tx.copy_rich(content),
                        Err(error) => {
                            log::warn!("Could not copy media: {error}");
                            state.error = Some("Could not copy media. Try again.".into());
                        }
                    }
                    changed = true;
                }
            }
            Event::StickerDone(result) => {
                state.sticker_jobs = state.sticker_jobs.saturating_sub(1);
                match result {
                    Ok(done) => {
                        state.notice = Some((done.into(), None));
                        state.refresh_open_stickers();
                    }
                    Err(error) => {
                        state.notice = None;
                        state.error = Some(error);
                    }
                }
                changed = true;
            }
            Event::StatusReplied(id, result) => {
                state.receive_status_reply(id, result);
                changed = true;
            }
            Event::Transcripts(chat, items) => {
                for item in items {
                    if let Some(transcript) = item.transcript {
                        state
                            .transcripts
                            .insert(transcript_key(&chat, &item.sender, &item.id), transcript);
                    }
                }
                changed = true;
            }
            Event::NextAudio(generation, result) => {
                if generation == state.voice_generation && state.story.is_none() {
                    match result {
                        Ok(Some(message)) if state.selected.as_deref() == Some(&message.chat) => {
                            state.play_voice(message)
                        }
                        Err(error) => log::debug!("Could not load next audio message: {error}"),
                        _ => {}
                    }
                    changed = true;
                }
            }
            Event::AttachmentPrepared(generation, id, result) => {
                state.receive_attachment(generation, id, result);
                changed = true;
            }
            Event::Call(result) => {
                state.receive_call_result(result);
                changed = true;
            }
            Event::CallFrame(id, local, frame, pending) => {
                changed |= state.receive_call_frame(id, local, frame, pending);
            }
            Event::CallStatus(id, status) => changed |= state.receive_call_status(&id, status),
            Event::Devices(list) => changed |= state.receive_devices(list),
            Event::DeviceCheck(report, pending) => {
                changed |= state.receive_device_check(*report, &pending);
            }
            Event::Activate(chat) => {
                match chat {
                    // A WhatsApp link opened from the browser or another app.
                    Some(link) if link.starts_with("whatsapp:") => {
                        state.pending_link = Some(link);
                        state.open_pending_link();
                    }
                    Some(chat) => state.select(chat),
                    None => {}
                }
                if let Ok(window) = state.window.lock()
                    && let Some(window) = window.as_ref()
                {
                    window.open();
                }
                changed = true;
            }
            Event::Preferences(action, result) => {
                state.receive_preferences(action, result);
                changed = true;
            }
            Event::Mcp(action, result) => {
                state.receive_mcp(action, result);
                changed = true;
            }
            Event::Diagnostics(result) => {
                state.diagnostics.receive(result);
                changed = true;
            }
            Event::Snapshot(snapshot, started) => {
                changed |= receive_snapshot(state, snapshot, started, tx);
            }
            Event::ChatManaged(id, at, result) => {
                state.receive_chat_action(id, at, result);
                changed = true;
            }
            Event::Conversation(chat, generation, result) => {
                if state.selected.as_deref() == Some(&chat)
                    && state.history_generation == generation
                    && state.loading_chat
                    && !state.history_focus
                {
                    match result {
                        Ok(page) => {
                            state.loading_chat = false;
                            state.has_older = page.has_older;
                            state.history_notice = page.notice;
                            state.merge_messages(page.messages);
                            state.request_chat_media();
                            tx.instant();
                            tx.scroll_to_bottom_instant("messages");
                        }
                        Err(error) => {
                            log::warn!("Could not load conversation: {error}");
                            state.history_notice =
                                Some("Could not load this conversation. Retrying…".into());
                        }
                    }
                    changed = true;
                }
            }
            Event::Queued(jobs) => {
                state.queued(jobs);
                changed = true;
            }
            Event::Cancelled(id) => {
                state.drop_local_send(&id);
                changed = true;
            }
            Event::LinkCode(code) => {
                if state.linking {
                    state.link_code = Some(code);
                }
                changed = true;
            }
            Event::LinkFailed => {
                state.link_code = None;
                state.linking = false;
                state.startup_error =
                    Some("Access was not granted. Try again or use an invitation.".into());
                changed = true;
            }
            Event::LinkDevice(id, request) => {
                state.authenticated = false;
                state.offline = false;
                state.snapshot = Snapshot::default();
                state.selected = None;
                state.clear_delivery_state();
                state.sync_id = Some(id);
                state.link_code = None;
                state.linking = request;
                state.startup_error = None;
                if request {
                    let _ = state.tx.send(Command::LinkDevice(String::new()));
                }
                changed = true;
            }
            Event::SnapshotFailed(error) => {
                state.linking = false;
                if state.authenticated
                    && error == SSH_LOAD_ERROR
                    && state.snapshot.delivery_scope.is_some()
                {
                    state.offline = true;
                    changed = true;
                    continue;
                }
                if state.updating_server.is_some() && error == SSH_LOAD_ERROR {
                    continue;
                }
                if state.authenticated || state.qr.is_some() {
                    state.error = Some(error);
                } else {
                    state.startup_error = Some(error);
                }
                changed = true;
            }
            Event::ServerUpdateRejected(version) => {
                if state
                    .updating_server
                    .as_ref()
                    .is_some_and(|p| p.version == version)
                {
                    state.updating_server = None;
                    state.error = Some("Could not update the server. Try again.".into());
                    let _ = state.tx.send(Command::Refresh);
                    changed = true;
                }
            }
            Event::DesktopUpdate(update) => {
                if update.channel == state.snapshot.settings.update_channel {
                    let server = &mut state.snapshot.updates;
                    // A desktop can discover a release just after the server's
                    // periodic check. Request the matching server download now.
                    if update.downloaded
                        && update.newer_than(&server.current)
                        && server.channel == update.channel
                        && server.server_ready == Some(false)
                        && !server.newer_than(&server.current)
                        && !matches!(server.status.as_str(), "checking" | "downloading")
                    {
                        server.status = "checking".into();
                        let _ = state.tx.send(Command::Update);
                    }
                    state.desktop_update = Some(update);
                    changed = true;
                }
            }
            Event::Update(result) => {
                match result {
                    Ok(update) if update.channel == state.snapshot.settings.update_channel => {
                        state.snapshot.updates = update;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("Could not download update: {error}");
                        state.snapshot.updates.status = "error".into();
                        state.error =
                            Some("Could not download update. It will retry automatically.".into());
                    }
                }
                changed = true;
            }
            Event::Business(chat, result) => {
                if state.details && state.selected.as_deref() == Some(&chat) {
                    match result {
                        Ok(profile) => {
                            for product in profile.iter().flat_map(|p| &p.products) {
                                if !product.image.is_empty() {
                                    state.request_asset(
                                        business::product_key(&chat, &product.id),
                                        AssetRequest::Product {
                                            chat: chat.clone(),
                                            id: product.id.clone(),
                                        },
                                    );
                                }
                            }
                            state.business = Some((chat, profile));
                        }
                        // The profile is extra detail; the chat details stay useful without it.
                        Err(error) => log::debug!("Business profile unavailable: {error}"),
                    }
                    changed = true;
                }
            }
            Event::Gallery(chat, kind, result) => {
                if state.details
                    && state.selected.as_deref() == Some(&chat)
                    && state.gallery_kind == kind
                {
                    state.gallery_loading = false;
                    match result {
                        Ok(page) => {
                            state.gallery_next = page.next;
                            for item in page.items {
                                if !state
                                    .gallery
                                    .iter()
                                    .any(|m| m.id == item.id && m.sender == item.sender)
                                {
                                    state.gallery.push(item);
                                }
                            }
                            state.request_gallery_media();
                        }
                        Err(error) => state.error = Some(error),
                    }
                    changed = true;
                }
            }
            Event::Stickers(sync, result) => {
                changed |= state.receive_stickers(sync, result);
            }
            Event::Search(request, result) => {
                let result = result.map(|mut results| {
                    chat_actions::retain_search_results(
                        &state.chat_actions,
                        &state.snapshot.chats,
                        [&mut results],
                    );
                    results
                });
                if request.global {
                    global_search::receive(state, &request, result);
                } else if request.kind.is_some() {
                    state.search.receive(&request, result);
                } else {
                    state.chat_search.receive(&request, result);
                }
                changed = true;
            }
            Event::Jump(message, generation, result) => {
                if state.selected.as_deref() == Some(&message.chat)
                    && state.highlighted.as_deref() == Some(&message.id)
                    && state.history_generation == generation
                {
                    state.loading_older = false;
                    match result {
                        Ok(page) => {
                            state.has_older = page.has_older;
                            state.has_newer = page.has_newer;
                            state.history_focus = page.has_newer;
                            state.replace_timeline(page.messages);
                            state.request_chat_media();
                            let sender = state
                                .timeline
                                .iter()
                                .find(|m| {
                                    m.id == message.id
                                        && (m.sender == message.sender || message.sender.is_empty())
                                })
                                .or_else(|| state.timeline.iter().find(|m| m.id == message.id))
                                .map(|m| m.sender.as_str())
                                .unwrap_or(&message.sender);
                            tx.scroll_center_in(
                                "messages",
                                format!("message-{}-{}", sender, message.id),
                            );
                        }
                        Err(error) => {
                            state.history_focus = false;
                            state.error = Some(error);
                        }
                    }
                    changed = true;
                }
            }
            Event::Members(chat, result) => {
                state.members_pending.remove(&chat);
                match result {
                    Ok(members) => {
                        state.members.insert(chat, members);
                    }
                    Err(error) => log::debug!("Group members unavailable: {error}"),
                }
                changed = true;
            }
            Event::Asset(key, result) => {
                state.image_pending.remove(&key);
                match result {
                    Ok(Some(bytes)) => {
                        if let Some(cache) = &state.image_cache {
                            if let Some(identity) =
                                key.strip_prefix("avatar:").and_then(|k| k.rsplit_once(':'))
                            {
                                state
                                    .avatars
                                    .insert(identity.0.to_owned(), cache.load(bytes));
                                state
                                    .avatar_versions
                                    .insert(identity.0.to_owned(), identity.1.parse().unwrap_or(0));
                            } else {
                                // Header dimensions are available before Rune's async
                                // decoder uploads pixels, so layout gets the correct
                                // aspect ratio in the same state update as the asset.
                                if let Some((width, height)) =
                                    image::ImageReader::new(std::io::Cursor::new(&bytes))
                                        .with_guessed_format()
                                        .ok()
                                        .and_then(|r| r.into_dimensions().ok())
                                {
                                    state.image_sizes.insert(key.clone(), [width, height]);
                                }
                                let bytes: Arc<[u8]> = bytes.into();
                                if animation::is_animated(&bytes)
                                    && state.animations.load(key.clone(), bytes.clone())
                                {
                                    state.update_animations();
                                } else {
                                    state.images.insert(key.clone(), cache.load(bytes));
                                    state.image_order.retain(|k| k != &key);
                                    state.image_order.push_back(key);
                                }
                                state.trim_images();
                            }
                        }
                    }
                    Ok(None) => {
                        // The photo was removed or hidden: stop showing the one loaded before.
                        if let Some((jid, version)) =
                            key.strip_prefix("avatar:").and_then(|k| k.rsplit_once(':'))
                            && state
                                .avatar_versions
                                .get(jid)
                                .is_some_and(|v| *v <= version.parse().unwrap_or(0))
                        {
                            state.avatars.remove(jid);
                            state.avatar_versions.remove(jid);
                        }
                        state
                            .image_failures
                            .insert(key, (crate::model::now(), None));
                    }
                    Err(error) => {
                        state
                            .image_failures
                            .insert(key, (crate::model::now(), Some(error)));
                    }
                }
                changed = true;
            }
            Event::Video(generation, result) => {
                if generation == state.viewer_generation && state.viewer.is_some() {
                    match result {
                        Ok(file) => {
                            let wake = state.wake.lock().ok().and_then(|w| w.waker.clone());
                            if let Some(wake) = wake {
                                state.video = Some(video::Player::new(file, wake));
                            }
                        }
                        Err(error) => state.video_error = Some(error),
                    }
                    changed = true;
                }
            }
            Event::VideoPoster(key, frame) => {
                if let Some(cache) = &state.image_cache {
                    let (width, height) = frame.dimensions();
                    let image = cache.rgba(width, height, frame.into_raw());
                    state.images.insert(key.clone(), image);
                    state.image_sizes.insert(key.clone(), [width, height]);
                    state.image_order.retain(|k| k != &key);
                    state.image_order.push_back(key);
                    state.trim_images();
                    changed = true;
                }
            }
            Event::Audio(generation, result) => {
                if generation == state.voice_generation
                    && let Some(voice) = &mut state.voice
                {
                    match result {
                        Ok(file) => {
                            if let Some(wake) = state.wake.lock().ok().and_then(|w| w.waker.clone())
                            {
                                let player = video::Player::new_audio(file, wake);
                                let sticker = voice.message.kind == "sticker";
                                // A sticker's sound keeps its own pace, from its first frame.
                                player.set_rate(if sticker { 1.0 } else { state.voice_rate });
                                voice.player = Some(player);
                                if sticker {
                                    let message = voice.message.clone();
                                    state.restart_sticker(&message);
                                }
                            }
                        }
                        Err(error) => voice.error = Some(error),
                    }
                    changed = true;
                }
            }
            Event::Reacted(key, result) => {
                if let Err(error) = result {
                    // Undo the local copy; the next snapshot shows what WhatsApp has.
                    state.pending_reactions.remove(&key);
                    state.error = Some(error);
                    let _ = state.tx.send(Command::Refresh);
                }
                changed = true;
            }
            Event::Done(result) => {
                state.busy = false;
                state.error = result.err();
                changed = true;
            }
            Event::Edited(original, result) => {
                state
                    .queued_edits
                    .remove(&(original.chat.clone(), original.id.clone()));
                let message = match result {
                    Ok(message) => message,
                    Err(error) => {
                        state.error = Some(error);
                        original
                    }
                };
                if state.selected.as_deref() == Some(&message.chat) {
                    state.merge_messages(vec![message]);
                }
                changed = true;
            }
            Event::Sent(id, result) => {
                let recovering = state.attachment_send_result(&id, &result);
                match result {
                    Ok(message) => {
                        if state.selected.as_ref() == Some(&message.chat)
                            || state.pending_sends.get(&id).is_some_and(|(pending, _)| {
                                state.selected.as_ref() == Some(&pending.chat)
                            })
                        {
                            state.merge_messages(vec![message]);
                        } else if crate::outbox::confirmed(&message.status) {
                            state.pending_sends.remove(&id);
                        }
                    }
                    Err(error) => {
                        if !recovering {
                            state.fail_local_send(&id, error);
                        }
                    }
                }
                changed = true;
            }
            Event::VoiceFailed(message, error, note, reply) => {
                state.recover_voice(message, error, note, reply);
                changed = true;
            }
            Event::Forward(result) => {
                match result {
                    Ok(result) if result.error.is_none() => {
                        state.forwarding = None;
                        state.select(result.destination);
                        tx.scroll_to_bottom("messages");
                    }
                    Ok(result) => {
                        if let Some(flow) = &mut state.forwarding {
                            flow.sending = false;
                            flow.selected.retain(|m| {
                                !result
                                    .sent
                                    .iter()
                                    .any(|sent| sent.id == m.id && sent.sender == m.sender)
                            });
                            flow.error = result.error;
                        }
                    }
                    Err(error) => {
                        if let Some(flow) = &mut state.forwarding {
                            flow.sending = false;
                            flow.error = Some(error);
                        }
                    }
                }
                changed = true;
            }
            Event::Deleted(scope, result) => {
                let everyone = matches!(scope, crate::message_actions::DeleteScope::ForEveryone);
                match result {
                    Ok(result) => {
                        let deleted = result.deleted;
                        let failures = result.failed.len();
                        if !everyone {
                            state.forget_messages(&deleted);
                        }
                        if let Some(flow) = &mut state.forwarding {
                            flow.deleting = false;
                            flow.confirm = None;
                            flow.delete_menu = false;
                            flow.selected.retain(|message| {
                                !deleted.iter().any(|gone| {
                                    gone.id == message.id && gone.sender == message.sender
                                })
                            });
                            flow.error = (failures > 0).then(|| {
                                locale::format(
                                    if failures == 1 {
                                        "1 message could not be deleted. Try again."
                                    } else {
                                        "{count} messages could not be deleted. Try again."
                                    },
                                    &[("count", failures.to_string())],
                                )
                            });
                        }
                        if everyone {
                            // Revocation becomes the conversation's tombstone after a refresh.
                            let _ = state.tx.send(Command::Refresh);
                        }
                        if !deleted.is_empty() {
                            state.notice = Some((
                                locale::format(
                                    if deleted.len() == 1 {
                                        "{count} message deleted"
                                    } else {
                                        "{count} messages deleted"
                                    },
                                    &[("count", deleted.len().to_string())],
                                ),
                                None,
                            ));
                        }
                        if state
                            .forwarding
                            .as_ref()
                            .is_some_and(|flow| flow.selected.is_empty())
                        {
                            state.forwarding = None;
                            if actions::unobstructed(state) {
                                state.defer_composer_focus(tx);
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(flow) = &mut state.forwarding {
                            flow.deleting = false;
                            flow.confirm = None;
                            flow.error = Some(error);
                        }
                    }
                }
                changed = true;
            }
            Event::Opened(result) => {
                state.busy = false;
                match result {
                    Ok((chat, text)) => {
                        state.close_search();
                        state.select(chat.clone());
                        // A link's message becomes the draft, without replacing one already typed.
                        if let Some(text) = text
                            && state.is_current_chat(&chat)
                            && state.draft.text.trim().is_empty()
                        {
                            state.draft = TextEdit::new(text);
                            state.draft.focus = state.draft.text.len();
                            state.draft.anchor = state.draft.focus;
                        }
                    }
                    Err(e) => state.error = Some(e),
                }
                changed = true;
            }
            Event::Newer(chat, generation, result) => {
                if state.selected.as_deref() == Some(&chat)
                    && state.history_generation == generation
                {
                    state.loading_newer = false;
                    match result {
                        Ok(page) => {
                            state.has_newer = page.has_newer;
                            state.history_focus = page.has_newer;
                            state.history_notice = None;
                            state.merge_messages(page.messages);
                            state.request_chat_media();
                        }
                        Err(error) => state.history_notice = Some(error),
                    }
                    changed = true;
                }
            }
            Event::Older(chat, generation, result) => {
                if state.selected.as_deref() == Some(&chat)
                    && state.history_generation == generation
                {
                    state.loading_older = false;
                    match result {
                        Ok(page) => {
                            state.has_older = page.has_older;
                            state.history_notice = page.notice;
                            state.merge_messages(page.messages);
                            state.request_chat_media();
                        }
                        Err(error) => state.error = Some(error),
                    }
                    changed = true;
                }
            }
        }
    }
    if let Some(call) = state.snapshot.live_call.as_ref()
        && call.phase != "elsewhere"
        && elapsed >= state.call.next_tick
    {
        if !state.expire_call() {
            state.call.next_tick = elapsed + 1.0;
            tx.wake_after(Duration::from_secs(1));
        }
        changed = true;
    }
    changed |= startup::sync_art(state);
    state.update_viewing();
    changed |= state.update_picker_query(tx);
    let visible = tx.window_visible();
    state.set_visibility(visible);
    state.poll_mcp(elapsed, tx);
    state.poll_devices(elapsed, tx);
    if visible {
        state.update_animations();
    } else {
        // Minimized, covered or in the tray: stop decoding sticker frames no one
        // sees. Each visibility change wakes this poll, which resumes them.
        state.animations.activate(Vec::new());
    }
    if state.diagnostics.open
        && !state.diagnostics.pending
        && elapsed >= state.diagnostics.next_sample
    {
        state.diagnostics.pending = true;
        state.diagnostics.next_sample = elapsed + 1.0;
        let _ = state.tx.send(Command::Diagnostics);
        tx.wake_after(Duration::from_secs(1));
    }
    // A sticker with its sound on loops: sound and animation start over together.
    let sticker_loop = state.voice.as_ref().and_then(|voice| {
        let player = voice.player.as_ref()?;
        let status = player.status();
        (status.ended
            && status.error.is_none()
            && !voice.last_status.as_ref().is_some_and(|s| s.ended)
            && state.sticker_sound_on(&voice.message))
        .then(|| voice.message.clone())
    });
    if let Some(message) = sticker_loop {
        if let Some(player) = state.voice.as_ref().and_then(|v| v.player.as_ref()) {
            player.seek(0.0);
            player.toggle();
        }
        state.restart_sticker(&message);
        if let Some(voice) = &mut state.voice {
            voice.last_status = None;
        }
    }
    if let Some(voice) = &mut state.voice
        && let Some(player) = &voice.player
    {
        let status = player.status();
        if status.ended
            && status.error.is_none()
            && !voice.last_status.as_ref().is_some_and(|s| s.ended)
            && state.story.is_none()
            // A sticker's sound plays once; it does not start the next voice message.
            && voice.message.kind != "sticker"
        {
            let _ = state.tx.send(Command::NextAudio(
                state.voice_generation,
                voice.message.clone(),
            ));
        }
        if status.playing
            && state
                .voice_next_tick
                .is_none_or(|due| elapsed + 0.01 >= due)
        {
            state.voice_next_tick = Some(elapsed + 0.1);
            tx.wake_after(Duration::from_millis(100));
        } else if !status.playing {
            state.voice_next_tick = None;
        }
        if voice.last_status.as_ref() != Some(&status) {
            *VOICE_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.clone());
            voice.last_status = Some(status);
            changed = true;
        }
    }
    if let Some(video) = &state.video {
        let status = video.status();
        if status.playing
            && state
                .video_next_tick
                .is_none_or(|due| elapsed + 0.01 >= due)
        {
            state.video_next_tick = Some(elapsed + 0.1);
            tx.wake_after(Duration::from_millis(100));
        } else if !status.playing {
            state.video_next_tick = None;
        }
        if state.video_status.as_ref() != Some(&status) {
            *VIDEO_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.clone());
            state.video_status = Some(status);
            changed = true;
        }
    }
    changed |= media::poll_picture(state);
    changed |= stories::expire(state, tx);
    changed |= stories::poll(state, elapsed, tx);
    changed |= search::poll(state, elapsed, tx);
    if let Some(at) = state.composer_focus_at {
        if let Some(delay) = at.checked_duration_since(std::time::Instant::now()) {
            tx.wake_after(delay);
        } else {
            state.composer_focus_at = None;
            state.focus_composer();
            changed = true;
        }
    }
    if let Some(at) = state.search_focus_at {
        if let Some(delay) = at.checked_duration_since(std::time::Instant::now()) {
            tx.wake_after(delay);
        } else {
            state.search_focus_at = None;
            if state.chat_search.open {
                state.focus_chat_search();
                changed = true;
            }
        }
    }
    let second = crate::model::now();
    if state.typing_text != state.draft.text {
        state.typing_text = state.draft.text.clone();
        if state.preferences.value.privacy.send_typing
            && second - state.typing_sent_at >= 4
            && state.authenticated
            && state.editing.is_none()
        {
            if let Some(chat) = state.selected.clone() {
                let _ = state.tx.send(Command::Preferences(
                    "typing",
                    json!({"chat":chat,"active":!state.draft.text.is_empty()}),
                ));
                state.typing_sent_at = second;
            }
        }
        tx.wake_after(Duration::from_secs(5));
    } else if state.typing_sent_at > 0 && second - state.typing_sent_at >= 5 {
        if let Some(chat) = state.selected.clone() {
            let _ = state.tx.send(Command::Preferences(
                "typing",
                json!({"chat":chat,"active":false}),
            ));
        }
        state.typing_sent_at = 0;
    }
    if times::day(second) != times::day(state.second) {
        changed = true;
    }
    if state.attachments.as_ref().is_some_and(|p| {
        !state.authenticated
            || (state.selected.as_ref() != Some(&p.chat)
                && !state
                    .snapshot
                    .current_chat
                    .as_ref()
                    .is_some_and(|c| c.matches_jid(&p.chat)))
    }) {
        state.cancel_attachments();
        changed = true;
    }
    if !state.authenticated
        && (!state.pending_attachments.is_empty() || !state.pending_voices.is_empty())
    {
        state.pending_attachments.clear();
        state.pending_voices.clear();
        changed = true;
    }
    if state.restore_pending_attachments() {
        changed = true;
    }
    changed |= state.restore_pending_voice();
    changed |= state.poll_recording(elapsed, tx);
    let connection = &state.snapshot.connection;
    let ticking = !state.authenticated
        && state.phone_mode
        && [connection.code_expires_at, connection.pair_retry_at]
            .into_iter()
            .flatten()
            .any(|expires| expires > second);
    if ticking {
        // Keep one countdown wake pending. Scheduling on every animation frame
        // would turn those wakes into a permanent stream of redraws.
        if state.next_tick.is_none_or(|due| elapsed + 0.01 >= due) {
            state.next_tick = Some(elapsed + 1.0);
            tx.wake_after(Duration::from_secs(1));
        }
        if second != state.second {
            state.second = second;
            changed = true;
        }
    } else {
        if state.next_tick.take().is_some() && state.second != second {
            changed = true;
        }
        state.second = second;
    }
    if changed {
        state.sync_floating();
    }
    changed
}

fn receive_snapshot(
    state: &mut State,
    mut snapshot: Snapshot,
    started: Instant,
    tx: &mut Tx,
) -> bool {
    // An in-flight pre-logout snapshot must not reopen cached chats while the
    // unlink request runs in the background. Fresh pairing snapshots are safe.
    if state.preferences.logging_out
        && (snapshot.connection.has_session
            || snapshot.connection.phase == crate::model::Phase::Connected)
    {
        return false;
    }
    let mut recovered = state.startup_error.take().is_some();
    recovered |= state.offline != snapshot.offline;
    state.offline = snapshot.offline;
    if !snapshot.offline {
        recovered |= updates::confirm_server(state, &snapshot, tx);
    }
    if state.snapshot.delivery_scope.is_some()
        && state.snapshot.delivery_scope != snapshot.delivery_scope
    {
        state.clear_delivery_state();
    }
    if state.snapshot.device_requests != snapshot.device_requests {
        state.preferences.decision_error = false;
        if state.preferences.open && state.preferences.page == preferences::Page::Devices {
            let _ = state
                .tx
                .send(Command::Preferences("devices", json!({"action":"devices"})));
        }
    }
    if state.sync_id.take().is_some() {
        state.link_code = None;
        state.sync_edit = TextEdit::new("");
        state.linking = false;
        recovered = true;
    }
    if state.config.connect.is_some()
        && state.snapshot.server_instance.is_some()
        && state.snapshot.server_instance != snapshot.server_instance
    {
        state.preferences.settings_revision = 0;
        state.preferences.mcp_override = None;
        state.mcp = Default::default();
        state.sync_completed = None;
    }
    // Clear only the refresh error: a successful poll must not dismiss an
    // unrelated send, attachment, or update failure. Do this even when the
    // snapshot itself is unchanged so the recovery schedules a redraw.
    if matches!(
        state.error.as_deref(),
        Some(SNAPSHOT_LOAD_ERROR | SSH_LOAD_ERROR)
    ) {
        state.error = None;
        recovered = true;
    }
    if let Some(viewing) = state.viewing_sent.as_deref() {
        for chat in &mut snapshot.chats {
            if chat.matches_jid(viewing) {
                chat.unread = 0;
            }
        }
        if let Some(chat) = &mut snapshot.current_chat
            && chat.matches_jid(viewing)
        {
            chat.unread = 0;
        }
    }
    // Older servers retain the ended call until manually dismissed.
    snapshot.live_call = snapshot.live_call.filter(|call| !call.expired());
    let previous = state.snapshot.live_call.clone();
    let call_changed = previous != snapshot.live_call;
    state.update_call(previous.as_ref(), snapshot.live_call.as_ref());
    state.snapshot.live_call = snapshot.live_call.clone();
    if snapshot.selected_chat != state.selected {
        let same_person = state.selected.as_ref().is_some_and(|old| {
            snapshot
                .current_chat
                .as_ref()
                .is_some_and(|chat| chat.matches_jid(old))
        });
        if !same_person {
            if snapshot.selected_chat.is_none()
                && state
                    .selected
                    .as_ref()
                    .is_some_and(|jid| !snapshot.chats.iter().any(|chat| chat.matches_jid(jid)))
            {
                state.selected = None;
                state.clear_timeline();
                if state
                    .forwarding
                    .as_ref()
                    .is_none_or(|flow| !flow.sending && !flow.deleting)
                {
                    state.forwarding = None;
                }
                state.history_focus = false;
                state.history_generation = state.history_generation.wrapping_add(1);
                state.stop_voice();
                state.close_viewer();
                state.details = false;
                state.picker.open = false;
                state.chat_search.clear();
                state.chat_search.open = false;
                if snapshot.offline {
                    // The worker still asks for this chat and would never match again.
                    let _ = state.tx.send(Command::Deselect);
                }
            } else {
                return call_changed || recovered;
            }
        }
        state.selected = snapshot.selected_chat.clone();
        if let Some(chat) = state.selected.as_ref() {
            for message in &mut state.timeline {
                message.chat = chat.clone();
            }
            if let Some(current) = snapshot.current_chat.as_ref() {
                for (pending, _) in state.pending_sends.values_mut() {
                    if current.matches_jid(&pending.chat) {
                        pending.chat.clone_from(chat);
                    }
                }
            }
        }
    }
    if !snapshot.connection.has_session
        && matches!(snapshot.connection.phase, Phase::LoggedOut | Phase::Pairing)
    {
        state.chat_actions.clear();
    }
    // A delayed snapshot or an older server may include expired statuses.
    let now = crate::model::now();
    snapshot.statuses.retain(|u| u.expires_at() > now);
    state.merge_device_settings(&mut snapshot);
    let reconciled = state.project_chat_actions(&mut snapshot, started);
    // Every handled WhatsApp event (presence, receipts, typing) bumps the
    // revision. When that is all that changed, skip the merge and the rebuild.
    let revision = snapshot.revision;
    snapshot.revision = state.snapshot.revision;
    let shown_changed = state.snapshot != snapshot;
    snapshot.revision = revision;
    if !shown_changed {
        if state.snapshot.revision != revision {
            state.snapshot.revision = revision;
            // The sticker catalog is not part of the snapshot; keep refreshing it.
            state.refresh_open_stickers();
        }
        return call_changed || recovered || reconciled;
    }
    {
        let was_authenticated = state.authenticated;
        let initial_messages = state.timeline.is_empty() && !snapshot.messages.is_empty();
        if state.timeline.is_empty() {
            state.has_older = snapshot.messages.len() == crate::history::CHAT_PAGE_SIZE;
        }
        if !state.history_focus {
            state.merge_messages(snapshot.messages.clone());
        }
        if state.loading_chat && snapshot.selected_chat == state.selected {
            state.loading_chat = false;
            state.history_notice = None;
        }
        state.authenticated = (snapshot.connection.has_session
            || snapshot.connection.phase == crate::model::Phase::Connected)
            && !snapshot.connection.initial_sync;
        if !was_authenticated
            && state.authenticated
            && snapshot.connection.phase != crate::model::Phase::Connected
        {
            // A linked session being restored is ready to browse locally; do
            // not animate a startup screen out over those conversations.
            tx.instant();
        }
        const RELINK_REQUIRED: &str = "Link this device to WhatsApp again.";
        if was_authenticated
            && !state.authenticated
            && !snapshot.connection.initial_sync
            && matches!(
                snapshot.connection.phase,
                crate::model::Phase::LoggedOut | crate::model::Phase::Pairing
            )
        {
            state.error = Some(RELINK_REQUIRED.into());
        } else if state.authenticated && state.error.as_deref() == Some(RELINK_REQUIRED) {
            state.error = None;
        }
        // The service mints this token only after a real linked-session
        // catch-up settled successfully. A waiter that timed out, lost its
        // connection, or failed to ingest history never increments it.
        let completed = snapshot.connection.sync_completed;
        let previous_completed = state.sync_completed.replace(completed);
        if was_authenticated
            && state.authenticated
            && snapshot.connection.phase == crate::model::Phase::Connected
            && previous_completed.is_some_and(|previous| completed > previous)
            && state.notice.is_none()
        {
            state.notice = Some(("You're up to date.".into(), None));
        }
        if state.authenticated || snapshot.connection.initial_sync {
            state.qr_payload = None;
            state.qr = None;
        } else if let Some(payload) = &snapshot.connection.qr
            && state.qr_payload.as_ref() != Some(payload)
            && let Some(image) = state
                .image_cache
                .as_ref()
                .and_then(|cache| make_qr(payload, cache))
        {
            // Replace atomically once the next code can be drawn.
            // Reconnecting snapshots must not blank the previous QR.
            state.qr_payload = Some(payload.clone());
            state.qr = Some(image);
        }
        if snapshot.revision < state.preferences.settings_revision {
            snapshot.settings = state.snapshot.settings.clone();
        } else if !state.preferences.saving {
            state.preferences.value = snapshot.settings.clone();
        }
        state.sync_density_layout();
        chat_actions::retain_search_results(
            &state.chat_actions,
            &snapshot.chats,
            [
                &mut state.search.results,
                &mut state.chat_search.results,
                &mut state.global_search.results,
            ],
        );
        if !state.authenticated {
            state.close_search();
            if state.global_search.open {
                global_search::close(state);
            }
        }
        let refreshed = state.snapshot.revision != snapshot.revision;
        let statuses_changed = state.snapshot.statuses != snapshot.statuses;
        let transcription_changed = state.snapshot.settings.transcription.enabled
            != snapshot.settings.transcription.enabled;
        state.snapshot = snapshot;
        if transcription_changed {
            state.refresh_transcription();
        }
        if statuses_changed {
            stories::sync_statuses(state, tx);
        }
        state.update_badge();
        state.open_pending_link();
        if state.section == Section::Status {
            state.request_status_avatars();
        }
        if refreshed {
            state.refresh_open_stickers();
        }
        state.request_newer_avatars();
        state.request_chat_media();
        if initial_messages {
            // Message rows already lay out instantly. Keep the startup logo's
            // flight when the first history arrives during authentication.
            if was_authenticated {
                tx.instant();
            }
            tx.scroll_to_bottom_instant("messages");
        }
        true
    }
}

fn make_qr(payload: &str, cache: &ImageCache) -> Option<PairingQr> {
    let rendered = qr::render(payload)?;
    let pixels = rendered.pixels;
    let size = [pixels.width(), pixels.height()];
    Some(PairingQr {
        image: cache.rgba(size[0], size[1], pixels.into_raw()),
        size,
        logo: rendered.logo,
    })
}

impl State {
    /// Keep the sidebar width in step when Settings → Appearance changes the
    /// density. The virtual lists re-key or re-estimate from the new row heights
    /// on the same frame.
    fn sync_density_layout(&mut self) {
        let compact = view::compact(self);
        if self.compact_layout == compact {
            return;
        }
        self.compact_layout = compact;
        self.sidebar = density_sidebar(compact);
    }

    fn receive_call_result(&mut self, result: Result<Value, String>) {
        self.call.pending = false;
        if let Ok(data) = &result
            && let Some(id) = data["disconnected"].as_str()
            && self
                .snapshot
                .live_call
                .as_ref()
                .is_some_and(|c| c.id == id && !c.ended())
        {
            // A revoked desktop may never receive the terminal snapshot.
            let previous = self.snapshot.live_call.take();
            self.update_call(previous.as_ref(), None);
            self.error = Some("Could not connect the call. Please try again.".into());
        }
        if let Err(error) = result {
            log::warn!("Call action failed: {error}");
            let message = if locale::has_key(&error) {
                error
            } else {
                "Could not complete the call action. Please try again.".into()
            };
            self.call.error = Some(message.clone());
            if self.snapshot.live_call.is_none() {
                self.error = Some(message);
            }
        }
        self.sync_floating();
    }
    fn receive_call_frame(
        &mut self,
        id: String,
        local: bool,
        frame: crate::calling::PreviewFrame,
        pending: Arc<std::sync::atomic::AtomicBool>,
    ) -> bool {
        pending.store(false, std::sync::atomic::Ordering::Release);
        if self
            .snapshot
            .live_call
            .as_ref()
            .is_some_and(|c| c.id == id && !c.ended())
        {
            let pixels = if local {
                &self.call.local
            } else {
                self.call.shown.add();
                &self.call.remote
            };
            let reshaped = pixels.size() != (frame.width, frame.height);
            pixels.set_shared(frame.width, frame.height, frame.rgba);
            if reshaped {
                self.sync_floating();
            }
            reshaped
        } else {
            false
        }
    }
    /// Drops messages deleted only on this device from every local view the archive
    /// feeds, so the next snapshot merge cannot bring them back.
    fn forget_messages(&mut self, deleted: &[MessageCursor]) {
        let gone = |message: &crate::model::Message| {
            deleted
                .iter()
                .any(|cursor| cursor.id == message.id && cursor.sender == message.sender)
        };
        self.retain_timeline(|message| !gone(message));
        self.snapshot.messages.retain(|message| !gone(message));
        self.gallery.retain(|message| !gone(message));
        self.pending_sends.retain(|_, (message, _)| !gone(message));
        if self.viewer.as_ref().is_some_and(gone) {
            self.close_viewer();
        }
        if self.reply.as_ref().is_some_and(gone) {
            self.reply = None;
        }
        if self
            .editing
            .as_ref()
            .is_some_and(|(message, _)| gone(message))
        {
            self.cancel_edit();
        }
    }

    fn clear_timeline(&mut self) {
        if !self.timeline.is_empty() {
            self.timeline.clear();
            self.timeline_version = self.timeline_version.wrapping_add(1);
        }
    }

    fn replace_timeline(&mut self, messages: Vec<crate::model::Message>) {
        if self.timeline.len() != messages.len()
            || self
                .timeline
                .iter()
                .zip(&messages)
                .any(|(old, new)| old.id != new.id || old.sender != new.sender)
        {
            self.timeline_version = self.timeline_version.wrapping_add(1);
        }
        self.timeline = messages;
    }

    fn retain_timeline(&mut self, keep: impl FnMut(&crate::model::Message) -> bool) {
        let previous_len = self.timeline.len();
        self.timeline.retain(keep);
        if self.timeline.len() != previous_len {
            self.timeline_version = self.timeline_version.wrapping_add(1);
        }
    }

    fn visible_messages(&self) -> &[crate::model::Message] {
        let (version, range) = &self.visible_timeline;
        if *version != self.timeline_version
            || self.section != Section::Messages
            || self.preferences.open
        {
            return &[];
        }
        self.timeline.get(range.clone()).unwrap_or_default()
    }
    fn merge_messages(&mut self, incoming: Vec<crate::model::Message>) {
        let mut incoming = incoming;
        for message in &mut incoming {
            if !message.from_me {
                continue;
            }
            if let Some((pending, _)) = self.pending_sends.get_mut(&message.id) {
                // The send response can use the canonical chat while the open
                // conversation is still keyed by one of its aliases.
                if self.selected.as_ref() == Some(&pending.chat) {
                    message.chat.clone_from(&pending.chat);
                }
                // Keep the local poster under the archive's key while it becomes
                // available for playback/download.
                let old_key = media::thumbnail_key(pending);
                let new_key = media::thumbnail_key(message);
                if old_key != new_key
                    && let Some(image) = self.images.remove(&old_key)
                {
                    self.image_order
                        .retain(|key| key != &old_key && key != &new_key);
                    self.image_order.push_back(new_key.clone());
                    self.images.entry(new_key).or_insert(image);
                }
                if crate::outbox::confirmed(&message.status)
                    || (message.status == "failed" && pending.kind != "text")
                {
                    self.pending_sends.remove(&message.id);
                } else {
                    // Keep a retry or failure from being masked by a stale snapshot.
                    let status = std::mem::take(&mut pending.status);
                    *pending = message.clone();
                    pending.status = status;
                }
            }
        }
        incoming.extend(
            self.pending_sends
                .values()
                .filter(|(m, _)| self.selected.as_deref() == Some(&m.chat))
                .map(|(m, _)| m.clone()),
        );
        // Keep pending changes visible through older cached snapshots.
        self.pending_reactions.retain(|key, (_, at)| {
            self.queued_reactions.contains(key) || at.elapsed() < Duration::from_secs(20)
        });
        for message in &mut incoming {
            let key = (message.chat.clone(), message.id.clone());
            if message.from_me
                && message.deleted_at.is_none()
                && let Some(text) = self.queued_edits.get(&key)
            {
                message.text.clone_from(text);
                message.mentions.clear();
                message.link_preview = None;
                message.edited = true;
            }
            if let Some((emoji, _)) = self.pending_reactions.get(&key) {
                let mine = message.reactions.iter().find(|r| r.sender == "self");
                if !self.queued_reactions.contains(&key)
                    && mine.map(|r| r.emoji.as_str()).unwrap_or("") == emoji
                {
                    self.pending_reactions.remove(&key);
                } else {
                    react_locally(message, emoji);
                }
            }
        }
        let mut keys_changed = false;
        for mut message in incoming {
            if let Some(existing) = self.timeline.iter_mut().find(|m| {
                m.chat == message.chat
                    && m.id == message.id
                    && (message.id.starts_with(crate::calls::CALL_LOG_PREFIX)
                        || if m.chat.ends_with("@g.us") {
                            m.sender == message.sender
                        } else {
                            m.from_me == message.from_me
                        })
            }) {
                // A stale snapshot must not turn an acknowledged send back
                // into a clock, or hide a retry while its RPC is in flight.
                if existing.from_me
                    && existing.status == "failed"
                    && message.status == "sending"
                    && !self
                        .pending_sends
                        .get(&message.id)
                        .is_some_and(|(pending, _)| pending.status == "sending")
                {
                    continue;
                }
                if existing.from_me
                    && crate::outbox::confirmed(&existing.status)
                    && crate::storage::status_rank(&existing.status)
                        > crate::storage::status_rank(&message.status)
                {
                    if !crate::outbox::confirmed(&message.status) {
                        continue;
                    }
                    message.status = existing.status.clone();
                }
                keys_changed |= existing.sender != message.sender;
                *existing = message;
            } else {
                self.timeline.push(message);
                keys_changed = true;
            }
        }
        let order = |a: &crate::model::Message, b: &crate::model::Message| {
            (a.timestamp, &a.id, &a.sender).cmp(&(b.timestamp, &b.id, &b.sender))
        };
        if !self.timeline.is_sorted_by(|a, b| order(a, b).is_le()) {
            self.timeline.sort_by(order);
            keys_changed = true;
        }
        if keys_changed {
            self.timeline_version = self.timeline_version.wrapping_add(1);
        }
    }

    /// Chats with unread messages, leaving out muted and archived ones.
    fn unread_total(&self) -> u32 {
        self.snapshot
            .chats
            .iter()
            .filter(|chat| !chat.muted && !chat.archived && chat.unread > 0)
            .count() as u32
    }

    /// Mirrors the unread count onto the taskbar icon and the tray tooltip.
    fn update_badge(&mut self) {
        let count = if self.authenticated {
            self.unread_total()
        } else {
            0
        };
        if self.badge == Some(count) {
            return;
        }
        let title = if self.config.demo {
            "Brazap — Demo"
        } else {
            "Brazap"
        };
        let description = match count {
            0 => String::new(),
            1 => locale::tr("1 unread chat"),
            _ => locale::format("{count} unread chats", &[("count", count.to_string())]),
        };
        if let Some(tray) = &self.background.tray {
            tray.set_tooltip(if description.is_empty() {
                title.to_owned()
            } else {
                format!("{title} — {description}")
            });
        }
        #[cfg(target_os = "windows")]
        {
            let applied = self.window.lock().is_ok_and(|window| {
                window.as_ref().is_some_and(|window| {
                    crate::windows_integration::set_unread_badge(window, count, &description)
                })
            });
            // A refused overlay is retried on the next snapshot or focus change.
            self.badge = applied.then_some(count);
            return;
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.badge = Some(count);
        }
    }

    /// Opens a chat with the number of a contact card shared in a message.
    fn open_shared_contact(&mut self, number: String) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let _ = self.tx.send(Command::Open(number));
    }

    /// Opens a WhatsApp link from outside once connected; the number check needs WhatsApp.
    fn open_pending_link(&mut self) {
        let ready = self.config.demo
            || (self.authenticated
                && self.snapshot.connection.phase == crate::model::Phase::Connected);
        if !ready || self.busy {
            return;
        }
        if let Some(link) = self.pending_link.take() {
            self.busy = true;
            self.error = None;
            let _ = self.tx.send(Command::Open(link));
        }
    }

    fn set_visibility(&mut self, visible: bool) {
        if self.window_visible != visible {
            self.window_visible = visible;
            self.mcp.force |= visible;
            let _ = self.tx.send(Command::Visible(visible));
            self.update_viewing();
        }
    }

    fn update_viewing(&mut self) {
        let chat = if self.focused
            && self.window_visible
            && self.authenticated
            && self.section == Section::Messages
            && !self.preferences.open
            && !self.mcp.awaiting()
            && self.device_prompt().is_none()
            && !self.details
            && self.contact.is_none()
            && self.viewer.is_none()
            && self.story.is_none()
            && !self.diagnostics.open
            && self.attachments.is_none()
            && self
                .snapshot
                .live_call
                .as_ref()
                .is_none_or(|c| c.phase == "elsewhere" || self.call.minimized)
        {
            self.selected.clone()
        } else {
            None
        };
        if chat != self.viewing_sent {
            if let Some(chat) = chat.as_deref() {
                for row in &mut self.snapshot.chats {
                    if row.matches_jid(chat) {
                        row.unread = 0;
                    }
                }
            }
            self.viewing_sent = chat.clone();
            let _ = self.tx.send(Command::Viewing(chat));
        }
    }

    fn is_current_chat(&self, chat: &str) -> bool {
        self.section == Section::Messages
            && !self.preferences.open
            && self.story.is_none()
            && self.selected.as_ref().is_some_and(|selected| {
                selected == chat
                    || self
                        .snapshot
                        .chats
                        .iter()
                        .any(|c| c.matches_jid(chat) && c.matches_jid(selected))
            })
    }

    fn select(&mut self, chat: String) {
        self.select_chat(chat, false);
    }

    fn select_chat(&mut self, chat: String, force: bool) {
        if self.chat_action_blocks_selection(&chat) {
            return;
        }
        if !force && self.is_current_chat(&chat) {
            return;
        }
        let chat = self
            .snapshot
            .chats
            .iter()
            .find(|c| c.matches_jid(&chat))
            .map(|c| c.jid.clone())
            .unwrap_or(chat);
        if self.attachments.as_ref().is_some_and(|p| p.chat != chat) {
            self.error = Some("Finish or discard the attachments before switching chats.".into());
            return;
        }
        if self
            .recording
            .as_ref()
            .is_some_and(|recording| recording.chat != chat)
        {
            self.error =
                Some("Finish or discard the voice recording before switching chats.".into());
            return;
        }
        if self
            .forwarding
            .as_ref()
            .is_some_and(|f| f.sending || f.deleting)
        {
            return;
        }
        self.preferences.open = false;
        self.picker.open = false;
        self.picker.images.clear();
        self.contact = None;
        self.stop_voice();
        self.reply = None;
        // Keep the draft the edit replaced, not the unsaved edit.
        if let Some((_, draft)) = self.editing.take() {
            self.draft = TextEdit::new(draft);
        }
        self.chat_search.clear();
        self.chat_search.open = false;
        self.reaction_menu = None;
        self.forwarding = None;
        self.messages_hovered = false;
        self.pointer_since_shift = false;
        if let Some(old) = &self.selected {
            self.drafts.insert(old.clone(), self.draft.text.clone());
        }
        self.draft = TextEdit::new(self.drafts.get(&chat).cloned().unwrap_or_default());
        self.focus_composer();
        self.typing_text = self.draft.text.clone();
        self.typing_sent_at = 0;
        self.selected = Some(chat.clone());
        self.snapshot.current_chat = self.snapshot.chats.iter().find(|c| c.jid == chat).cloned();
        self.snapshot.messages.clear();
        self.clear_timeline();
        self.loading_chat = true;
        self.merge_messages(Vec::new());
        self.has_older = true;
        self.has_newer = false;
        self.loading_newer = false;
        self.history_generation = self.history_generation.wrapping_add(1);
        self.loading_older = false;
        self.details = false;
        self.gallery.clear();
        self.gallery_next = None;
        self.gallery_loading = false;
        self.media_menu = None;
        self.prefetched.clear();
        self.transcript_request.clear();
        self.transcript_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Keep finished results; work in progress is asked for again on return.
        self.transcripts.retain(|_, t| t.finished());
        self.detached = false;
        self.history_focus = false;
        self.highlighted = None;
        self.history_notice = None;
        self.attachments_open = false;
        self.close_viewer();
        if self.section != Section::Messages {
            self.close_search();
        }
        self.section = Section::Messages;
        // A chat opened from search, a notification or a link shows on its own screen,
        // or stays on All, which lists it too.
        let all = self.chat_kind == sidebar::ChatKind::All;
        match self.snapshot.chats.iter().find(|c| c.jid == chat) {
            Some(listed) => {
                if !(all && self.chat_kind.includes(listed)) {
                    self.chat_kind = sidebar::ChatKind::of(listed);
                }
                self.show_archived = listed.archived;
            }
            None if all => {}
            None => self.chat_kind = sidebar::ChatKind::of_jid(&chat),
        }
        self.story = None;
        self.stop_voice();
        let _ = self.tx.send(Command::Select(chat, self.history_generation));
        self.update_viewing();
    }
    fn focus_composer(&mut self) {
        self.search_focus_at = None;
        self.search.edit.focused = false;
        self.chat_search.edit.focused = false;
        self.draft.focused = true;
    }
    fn defer_composer_focus(&mut self, tx: &mut Tx) {
        // A pointer press can blur an editor in the same frame. Request focus
        // after that frame has committed, without replacing the draft/undo state.
        self.draft.focused = false;
        self.search.edit.focused = false;
        self.chat_search.edit.focused = false;
        self.composer_focus_at = Some(std::time::Instant::now() + Duration::from_millis(16));
        tx.wake_after(Duration::from_millis(16));
    }
    /// Sends a sticker without holding up anything else, so several can go out in a row.
    /// It shows in the chat at once, drawn from the picker's copy, while it uploads.
    fn send_sticker(&mut self, chat: String, hash: String, tx: &mut Tx) {
        if !self.can_compose() {
            return;
        }
        self.error = None;
        let reply = self.reply.take().filter(|r| r.chat == chat);
        let message = Message {
            id: crate::outbox::desktop_id(),
            chat: chat.clone(),
            sender: "self".into(),
            from_me: true,
            timestamp: crate::model::now(),
            kind: "sticker".into(),
            status: "sending".into(),
            sticker_hash: Some(hash.clone()),
            quote: reply.as_ref().map(local_quote),
            ..Default::default()
        };
        let target = reply.as_ref().map(Message::cursor);
        let id = message.id.clone();
        self.show_pending([(message, target.clone())], tx);
        if self
            .dispatch(Command::SendSticker(chat, hash, id.clone(), target))
            .is_err()
        {
            self.fail_local_send(&id, "The local service stopped".into());
        }
    }

    fn show_pending(
        &mut self,
        messages: impl IntoIterator<Item = (Message, Option<MessageCursor>)>,
        tx: &mut Tx,
    ) {
        self.pending_sends.extend(
            messages
                .into_iter()
                .map(|(m, reply)| (m.id.clone(), (m, reply))),
        );
        if self.history_focus
            && let Some(chat) = self.selected.clone()
        {
            self.select_chat(chat, true);
        } else {
            self.merge_messages(Vec::new());
        }
        self.detached = false;
        tx.scroll_to_bottom_instant("messages");
    }

    fn fail_local_send(&mut self, id: &str, error: String) {
        if let Some((message, _)) = self.pending_sends.get_mut(id) {
            message.status = "failed".into();
            if self.selected.as_ref() == Some(&message.chat) {
                self.error = Some(error);
            }
        }
        if let Some(message) = self.timeline.iter_mut().find(|m| m.id == id && m.from_me)
            && !crate::outbox::confirmed(&message.status)
        {
            message.status = "failed".into();
        }
    }

    /// Removes a local copy the service never staged, before its draft returns.
    fn drop_local_send(&mut self, id: &str) {
        self.pending_sends.remove(id);
        self.retain_timeline(|m| {
            !(m.id == id && m.from_me && !crate::outbox::confirmed(&m.status))
        });
    }

    fn media_send_pending(&self, message: &Message) -> bool {
        message.from_me
            && !message.has_media
            && !crate::outbox::confirmed(&message.status)
            && self.pending_sends.contains_key(&message.id)
    }
    fn tool(&mut self, name: &'static str, args: Value) {
        self.busy = true;
        self.error = None;
        if self.tx.send(Command::Tool(name, args)).is_err() {
            self.busy = false;
            self.error = Some("The local service stopped".into());
        }
    }
    /// Put the composer into edit mode for one of your messages.
    fn begin_edit(&mut self, message: Message, tx: &mut Tx) {
        if self.recording.is_some() || self.attachments.is_some() {
            return;
        }
        let draft = match self.editing.take() {
            Some((_, draft)) => draft,
            None => self.draft.text.clone(),
        };
        self.reply = None;
        self.attachments_open = false;
        self.draft = TextEdit::new(message.text.clone());
        self.editing = Some((message, draft));
        self.defer_composer_focus(tx);
    }
    fn cancel_edit(&mut self) -> bool {
        let Some((_, draft)) = self.editing.take() else {
            return false;
        };
        self.draft = TextEdit::new(draft);
        self.focus_composer();
        true
    }
    fn save_edit(&mut self) {
        let Some((original, _)) = &self.editing else {
            return;
        };
        let text = self.draft.text.clone();
        if text.trim().is_empty() {
            return;
        }
        let original = original.clone();
        self.cancel_edit();
        if text == original.text {
            return;
        }
        if original.status == "sending" {
            let _ = self.tx.send(Command::Revise(original.id, Some(text)));
            return;
        }
        if let Some(reason) = original.edit_blocker(crate::model::now()) {
            self.error = Some(reason.into());
            return;
        }
        // Shown at once; the service's answer replaces it, or restores the original.
        let mut edited = original.clone();
        edited.text = text.clone();
        edited.mentions.clear();
        edited.link_preview = None;
        edited.edited = true;
        edited.edited_at = Some(crate::model::now());
        self.merge_messages(vec![edited]);
        self.error = None;
        if self
            .dispatch(Command::Edit(original.clone(), text))
            .is_err()
        {
            self.merge_messages(vec![original]);
            self.error = Some("The local service stopped".into());
        }
    }
    fn send(&mut self, tx: &mut Tx) {
        if self.editing.is_some() {
            self.save_edit();
            return;
        }
        if self.busy
            || !self.can_compose()
            || self.recording.is_some()
            || self.attachments.is_some()
            || self.draft.text.trim().is_empty()
        {
            return;
        }
        if let Some(chat) = self.selected.clone() {
            let reply = self.reply.take();
            let draft = self.draft.text.clone();
            let (text, mentions, mentions_everyone) = self.outgoing_text(&chat, &draft);
            let message = Message {
                id: crate::outbox::desktop_id(),
                chat: chat.clone(),
                sender: "self".into(),
                from_me: true,
                timestamp: crate::model::now(),
                text,
                mentions,
                mentions_everyone,
                kind: "text".into(),
                status: "sending".into(),
                quote: reply.as_ref().map(local_quote),
                ..Default::default()
            };
            let target = reply.as_ref().map(Message::cursor);
            self.draft.clear();
            self.focus_composer();
            self.drafts.remove(&chat);
            self.error = None;
            self.show_pending([(message.clone(), target.clone())], tx);
            self.queue_text(message, target, false);
        }
    }
    fn queue_text(&mut self, message: Message, reply: Option<MessageCursor>, retry: bool) {
        if self
            .dispatch(Command::Send(message.clone(), reply, retry))
            .is_err()
        {
            self.fail_local_send(&message.id, "The local service stopped".into());
        }
    }
    fn retry_text(&mut self, mut message: Message) {
        if !message.from_me || message.kind != "text" || message.status != "failed" {
            return;
        }
        let reply = self
            .pending_sends
            .get(&message.id)
            .and_then(|(_, r)| r.clone());
        message.status = "sending".into();
        self.pending_sends
            .insert(message.id.clone(), (message.clone(), reply.clone()));
        self.merge_messages(vec![message.clone()]);
        self.error = None;
        self.queue_text(message, reply, true);
    }
}

/// The quote a reply shows while it is sending, before the archive has its own.
fn local_quote(r: &Message) -> crate::model::Quote {
    crate::model::Quote {
        chat: None,
        id: r.id.clone(),
        sender: r.sender.clone(),
        text: if r.text.trim().is_empty() {
            r.preview()
        } else {
            r.text.clone()
        },
        kind: match r.kind.as_str() {
            "image" | "video" | "sticker" | "audio" | "file" => r.kind.clone(),
            _ => String::new(),
        },
        ..Default::default()
    }
}

fn message_enter(s: &mut State, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if event.key != rune::Key::Enter || event.mods.shift {
        return false;
    }
    // The IME owns Return while committing a composition. Repeat must not send
    // another message or activate a different control after the first send.
    if s.draft.preedit().is_some()
        || s.attachments.as_ref().is_some_and(|panel| {
            panel
                .items
                .iter()
                .any(|item| item.caption.preedit().is_some())
        })
    {
        return false;
    }
    if !tx.key_repeat() {
        if s.attachments.is_some() {
            s.send_attachments(tx);
        } else {
            s.send(tx);
        }
    }
    true
}

fn on_key(s: &mut State, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    // An MCP authorization request needs an explicit answer. Let focus traversal
    // and the focused control handle Tab, Return and Space; block other shortcuts
    // so they cannot act on the conversation behind the modal.
    if s.mcp.awaiting() || s.device_prompt().is_some() {
        let navigation = matches!(&event.key, rune::Key::Tab | rune::Key::Enter)
            || matches!(&event.key, rune::Key::Text(text) if text == " ");
        return !navigation;
    }
    if event.key == rune::Key::Escape
        && (s.context_menu.is_some() || s.delete_chat.is_some() || s.media_menu.is_some())
    {
        s.context_menu = None;
        s.delete_chat = None;
        s.media_menu = None;
        return true;
    }
    if s.story.is_some() {
        if s.story.as_ref().is_some_and(|story| story.reply.focused)
            && event.key != rune::Key::Escape
        {
            return false;
        }
        match &event.key {
            rune::Key::Escape => s.close_story(),
            rune::Key::Left => s.step_story(false),
            rune::Key::Right => s.step_story(true),
            rune::Key::Text(key) if key == " " => s.pause_story(),
            _ => return false,
        }
        return true;
    }
    if event.is_command('m') && event.mods.shift {
        s.diagnostics.open = !s.diagnostics.open;
        s.diagnostics.next_sample = 0.0;
        return true;
    }
    if matches!(event.key, rune::Key::Delete | rune::Key::Backspace)
        && !event.mods.primary()
        && !event.mods.alt
        && !event.mods.shift
        && s.context_menu.is_none()
        && s.forwarding.as_ref().is_some_and(|flow| {
            !flow.sending
                && !flow.deleting
                && !flow.picker
                && flow.confirm.is_none()
                && !flow.delete_menu
                && !flow.selected.is_empty()
        })
    {
        if let Some(flow) = &mut s.forwarding {
            flow.delete_menu = true;
            flow.error = None;
        }
        return true;
    }
    if event.key == rune::Key::Escape {
        if s.forwarding
            .as_ref()
            .is_some_and(|flow| flow.confirm.is_some())
        {
            s.cancel_delete();
            return true;
        }
        if s.forwarding.as_ref().is_some_and(|flow| flow.delete_menu) {
            s.close_delete_menu();
            return true;
        }
        if state_call_open(s) {
            s.minimize_call();
            return true;
        }
        if s.recording.is_some() {
            s.cancel_recording();
            return true;
        }
        if s.picker.open {
            s.picker.open = false;
            s.picker.images.clear();
            return true;
        }
        if s.attachments.is_some() {
            s.cancel_attachments();
            return true;
        }
        if s.preferences.logout || s.preferences.confirm_cache {
            if !s.preferences.logging_out {
                s.preferences.logout = false;
                s.preferences.confirm_cache = false;
            }
            return true;
        }
        if s.contact.take().is_some() {
            return true;
        }
        if s.diagnostics.open {
            s.diagnostics.open = false;
            return true;
        }
        if s.preferences.open {
            if s.reset_settings_search() {
                tx.focus(s.preferences.page.tab_key(), true);
                return true;
            }
            s.preferences.open = false;
            tx.focus("settings", true);
            tx.instant();
            return true;
        }
        if s.viewer.is_some() {
            s.close_viewer();
            return true;
        }
        if s.reaction_menu.take().is_some() {
            return true;
        }
        if s.forwarding
            .as_ref()
            .is_some_and(|flow| !flow.sending && !flow.deleting)
        {
            if s.forwarding.as_ref().is_some_and(|flow| flow.picker) {
                if let Some(flow) = &mut s.forwarding {
                    flow.picker = false;
                }
            } else {
                s.forwarding = None;
                if actions::unobstructed(s) {
                    s.defer_composer_focus(tx);
                }
            }
            return true;
        }
        if s.search.open {
            sidebar::dismiss_search(s, tx);
            return true;
        }
        if s.chat_search.open {
            s.close_chat_search();
            return true;
        }
        if s.cancel_edit() {
            return true;
        }
        if s.reply.take().is_some() {
            return true;
        }
        if s.media_menu.take().is_some() {
            return true;
        }
        if s.details {
            if s.preferences.select_menu.take().is_some() {
                return true;
            }
            s.details = false;
            s.gallery.clear();
            s.trim_images();
            return true;
        }
        if s.attachments_open {
            s.attachments_open = false;
            return true;
        }
    }
    if s.viewer.is_some()
        && matches!(event.key, rune::Key::Left | rune::Key::Right)
        && s.step_viewer(event.key == rune::Key::Right)
    {
        return true;
    }
    if let Some(video) = &s.video {
        match &event.key {
            rune::Key::Text(key) if key == " " => video.toggle(),
            rune::Key::Text(key) if key.eq_ignore_ascii_case("m") => video.toggle_mute(),
            rune::Key::Left => video.seek(video.status().position - 5.0),
            rune::Key::Right => video.seek(video.status().position + 5.0),
            _ => return false,
        }
        return true;
    }
    false
}

impl State {
    fn jump_to_quote(&mut self, quote: &crate::model::Quote, chat: &str, tx: &mut Tx) {
        if quote.chat.as_deref() == Some(crate::stories::CHAT) {
            self.open_quoted_status(&quote.sender, &quote.id);
            return;
        }
        if self.forwarding.is_some() {
            return;
        }
        self.highlighted = Some(quote.id.clone());
        self.detached = true;
        if let Some(message) = self
            .timeline
            .iter()
            .find(|m| m.chat == chat && m.id == quote.id)
        {
            tx.scroll_center_in(
                "messages",
                format!("message-{}-{}", message.sender, message.id),
            );
            return;
        }
        self.history_focus = true;
        self.history_generation = self.history_generation.wrapping_add(1);
        self.loading_newer = false;
        self.loading_older = true;
        let message = Message {
            id: quote.id.clone(),
            chat: chat.into(),
            sender: quote.sender.clone(),
            ..Default::default()
        };
        let _ = self
            .tx
            .send(Command::Jump(message, self.history_generation));
    }

    fn visible_chats(&self) -> Vec<&Chat> {
        if self.searching_chats() && !self.search.edit.text.trim().is_empty() {
            return search::ranked_chats(&self.snapshot.chats, &self.search, self.search_kind);
        }
        self.snapshot
            .chats
            .iter()
            .filter(|c| c.archived == self.show_archived && self.chat_kind.includes(c))
            .collect()
    }

    fn jump(&mut self, hit: SearchHit) {
        self.select_chat(hit.message.chat.clone(), true);
        if !self.is_current_chat(&hit.message.chat) {
            return;
        }
        self.history_focus = true;
        self.highlighted = Some(hit.message.id.clone());
        self.loading_older = true;
        let _ = self
            .tx
            .send(Command::Jump(hit.message, self.history_generation));
    }

    fn load_older(&mut self) {
        if !self.loading_older
            && let Some(first) = self.timeline.first()
        {
            self.loading_older = true;
            self.history_notice = None;
            let _ = self.tx.send(Command::Older(
                first.chat.clone(),
                first.cursor(),
                self.history_generation,
            ));
        }
    }

    fn load_newer(&mut self) -> bool {
        if self.has_newer
            && !self.loading_newer
            && !self.loading_older
            && let Some(last) = self.timeline.last()
        {
            self.loading_newer = true;
            self.history_notice = None;
            let _ = self.tx.send(Command::Newer(
                last.chat.clone(),
                last.cursor(),
                self.history_generation,
            ));
            return true;
        }
        false
    }

    fn request_asset(&mut self, key: String, request: AssetRequest) {
        self.queue_asset(key, request, false);
    }

    fn queue_asset(&mut self, key: String, request: AssetRequest, may_download: bool) {
        let avatar_loaded = key
            .strip_prefix("avatar:")
            .and_then(|k| k.rsplit_once(':'))
            .is_some_and(|(jid, version)| {
                self.avatar_versions
                    .get(jid)
                    .is_some_and(|v| version.parse::<i64>().is_ok_and(|version| version <= *v))
            });
        if avatar_loaded
            || self.images.contains_key(&key)
            || self.animations.contains(&key)
            || self.image_pending.contains(&key)
            || self
                .image_failures
                .get(&key)
                .is_some_and(|(time, _)| crate::model::now() - time < 300)
        {
            return;
        }
        self.image_failures.remove(&key);
        self.image_pending.insert(key.clone());
        if self
            .tx
            .send(Command::Asset(key.clone(), request, may_download))
            .is_err()
        {
            self.image_pending.remove(&key);
        }
    }

    /// Show the profile of someone tagged in a group message.
    fn open_mention(&mut self, mention: &crate::model::Mention) {
        let version = self
            .avatar_versions
            .get(&mention.jid)
            .copied()
            .unwrap_or_default();
        self.request_asset(
            format!("profile:{}:{version}", mention.jid),
            AssetRequest::Profile {
                jid: mention.jid.clone(),
            },
        );
        self.contact = Some(Message {
            sender: mention.jid.clone(),
            sender_name: mention.name.clone(),
            sender_phone: mention.phone.clone(),
            sender_photo_version: version,
            ..Default::default()
        });
    }

    /// The chat list asks for photos only when its visible rows change, so a new
    /// version of a photo already loaded is requested here.
    fn request_newer_avatars(&mut self) {
        let newer: Vec<_> = self
            .snapshot
            .chats
            .iter()
            .filter(|c| {
                self.avatar_versions
                    .get(&c.jid)
                    .is_some_and(|v| c.photo_version > *v)
            })
            .map(|c| (c.jid.clone(), c.photo_version))
            .collect();
        for (jid, version) in newer {
            self.request_avatar(&jid, version);
        }
    }

    fn request_avatar(&mut self, jid: &str, version: i64) {
        self.request_asset(
            media::avatar_key(jid, version),
            AssetRequest::Avatar {
                jid: jid.to_owned(),
                common_group: None,
            },
        );
    }

    /// Transcribes the voice messages on screen, newest first. Messages in
    /// `retry` forget a failure, or with `redo` replace a finished transcript.
    fn request_transcripts(&mut self, retry: Vec<(String, String)>, redo: bool) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let automatic = self.snapshot.settings.transcription.enabled;
        if (!automatic && (!redo || retry.is_empty()))
            || self.snapshot.transcription.status == "unsupported"
        {
            return;
        }
        let items: Vec<(String, String)> = self
            .visible_messages()
            .iter()
            .rev()
            .filter(|m| {
                m.kind == "audio"
                    && (retry
                        .iter()
                        .any(|(sender, id)| *sender == m.sender && *id == m.id)
                        || (automatic && !self.transcript(m).is_some_and(|t| t.finished())))
            })
            .map(|m| (m.sender.clone(), m.id.clone()))
            .collect();
        if items.is_empty() || (retry.is_empty() && items == self.transcript_request) {
            return;
        }
        for (sender, id) in &retry {
            // Shows "Transcribing…" until the first poll answers.
            self.transcripts.insert(
                transcript_key(&chat, sender, id),
                crate::transcription::Transcript {
                    status: "queued".into(),
                    ..Default::default()
                },
            );
        }
        self.transcript_request = items.clone();
        let generation = self
            .transcript_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let _ = self.tx.send(Command::Transcribe(
            self.transcript_generation.clone(),
            generation,
            chat,
            items,
            retry,
            redo,
        ));
    }

    fn refresh_transcription(&mut self) {
        self.transcript_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.transcript_request.clear();
        self.transcripts.retain(|_, t| t.finished());
        self.request_transcripts(Vec::new(), false);
    }

    /// The newest transcript of a voice message: polled results first, then
    /// what the message carried when it was loaded.
    fn transcript<'a>(
        &'a self,
        message: &'a Message,
    ) -> Option<&'a crate::transcription::Transcript> {
        self.transcripts
            .get(&transcript_key(&message.chat, &message.sender, &message.id))
            .or(message.transcript.as_ref())
    }

    fn request_chat_media(&mut self) {
        if let Some(chat) = self.snapshot.current_chat.clone() {
            self.request_avatar(&chat.jid, chat.photo_version);
        }
        let mut prefetch = Vec::new();
        for m in &self.timeline {
            // Videos download when played; photos and stickers when a chat opens.
            if matches!(m.kind.as_str(), "image" | "sticker")
                && !m.has_media
                && !(m.from_me && self.pending_sends.contains_key(&m.id))
                && self
                    .prefetched
                    .insert(format!("{}:{}:{}", m.chat, m.sender, m.id))
            {
                prefetch.push((m.sender.clone(), m.id.clone()));
            }
        }
        if !prefetch.is_empty()
            && let Some(chat) = self.selected.clone()
        {
            for items in prefetch.chunks(100) {
                let _ = self
                    .tx
                    .send(Command::Prefetch(chat.clone(), items.to_vec()));
            }
        }
        self.request_visible_chat_media();
    }

    fn request_visible_chat_media(&mut self) {
        let visible = self.visible_messages().to_vec();
        for m in visible {
            if m.link_preview.is_some() {
                let request = AssetRequest::LinkPreview {
                    chat: m.chat.clone(),
                    sender: m.sender.clone(),
                    id: m.id.clone(),
                };
                self.request_asset(request.key(), request);
            }
            if !m.from_me && m.chat.ends_with("@g.us") {
                self.request_asset(
                    media::avatar_key(&m.sender, m.sender_photo_version),
                    AssetRequest::Avatar {
                        jid: m.sender.clone(),
                        common_group: Some(m.chat.clone()),
                    },
                );
            }
            self.request_thumbnail(&m);
            // A reply shows the photo or video it answers, when that is loaded.
            if let Some(quote) = &m.quote
                && !quote.kind.is_empty()
                && let Some(original) = self.timeline.iter().find(|o| o.id == quote.id).cloned()
            {
                self.request_thumbnail(&original);
            }
        }
        self.update_animations();
    }

    fn request_thumbnail(&mut self, m: &Message) {
        // A local copy not yet in the archive has nothing to load; asking would cache a
        // failure under the key its archived copy may keep.
        if self.media_send_pending(m) {
            return;
        }
        if matches!(m.kind.as_str(), "image" | "video" | "sticker") {
            if m.kind == "video" && self.images.contains_key(&media::video_poster_key(m)) {
                return;
            }
            let may_download = m.kind != "video" && !m.has_media;
            if may_download
                && self
                    .prefetched
                    .insert(format!("{}:{}:{}", m.chat, m.sender, m.id))
            {
                let _ = self.tx.send(Command::Prefetch(
                    m.chat.clone(),
                    vec![(m.sender.clone(), m.id.clone())],
                ));
            }
            self.queue_asset(
                media::thumbnail_key(m),
                AssetRequest::Thumbnail {
                    chat: m.chat.clone(),
                    sender: m.sender.clone(),
                    id: m.id.clone(),
                },
                may_download,
            );
        }
    }

    fn request_gallery_media(&mut self) {
        let items: Vec<_> = self.gallery.iter().take(9).cloned().collect();
        for m in items {
            self.request_thumbnail(&m);
        }
        self.update_animations();
    }

    fn open_details(&mut self) {
        self.preferences.select_menu = None;
        self.preferences.error = None;
        self.details = true;
        self.error = None;
        self.gallery.clear();
        self.gallery_next = None;
        self.gallery_loading = false;
        self.gallery_kind = "media".into();
        self.load_gallery();
        self.business = None;
        if let Some(chat) = self.selected.clone()
            && (chat.ends_with("@s.whatsapp.net") || chat.ends_with("@lid"))
        {
            let _ = self.tx.send(Command::Business(chat));
        }
        if let Some(chat) = self.snapshot.current_chat.clone() {
            let key = format!("profile:{}:{}", chat.jid, chat.photo_version);
            self.request_asset(key, AssetRequest::Profile { jid: chat.jid });
        }
    }

    fn load_gallery(&mut self) {
        if !self.gallery_loading
            && let Some(chat) = self.selected.clone()
        {
            self.gallery_loading = true;
            let _ = self.tx.send(Command::Gallery(
                chat,
                self.gallery_kind.clone(),
                self.gallery_next.clone(),
            ));
        }
    }

    fn gallery_tab(&mut self, kind: &str) {
        if self.gallery_kind != kind {
            self.gallery_kind = kind.into();
            self.gallery.clear();
            self.gallery_next = None;
            self.gallery_loading = false;
            self.load_gallery();
        }
    }

    fn trim_images(&mut self) {
        // Bound decoded RGBA/mip data as well as entry count; originals stay in SQLite.
        let mut bytes = 0;
        let mut largest_poster = 0;
        for (key, image) in &self.images {
            if let Some([width, height]) = image.size() {
                let size = u64::from(width) * u64::from(height) * 16 / 3;
                bytes += size;
                if key.starts_with("video-poster:") {
                    largest_poster = largest_poster.max(size);
                }
            }
        }
        // Keep room for one native-resolution poster alongside the ordinary thumbnail cache.
        let budget = 32 * 1024 * 1024 + largest_poster;
        let viewer = self.viewer.as_ref().map(|message| {
            (
                media::display_thumbnail_key(self, message),
                media::image_request(message).key(),
            )
        });
        while self.image_order.len() > 96 || bytes > budget {
            let Some(index) = self.image_order.iter().position(|key| {
                viewer
                    .as_ref()
                    .is_none_or(|(poster, original)| key != poster && key != original)
            }) else {
                break;
            };
            let key = self
                .image_order
                .remove(index)
                .expect("position is in bounds");
            if let Some(image) = self.images.remove(&key) {
                if let Some([w, h]) = image.size() {
                    bytes = bytes.saturating_sub(u64::from(w) * u64::from(h) * 16 / 3);
                }
            }
        }
        self.image_sizes
            .retain(|key, _| self.images.contains_key(key) || self.animations.contains(key));
        self.image_failures
            .retain(|_, (at, _)| crate::model::now() - *at < 300);
    }

    fn jump_latest(&mut self, tx: &mut Tx) {
        if self.history_focus
            && let Some(chat) = self.selected.clone()
        {
            self.select_chat(chat, true);
        }
        self.detached = false;
        tx.scroll_to_bottom("messages");
    }

    fn close_viewer(&mut self) {
        // A sticker's sound stops with the preview that played it.
        if let Some(viewer) = &self.viewer
            && self.sticker_sound_on(viewer)
        {
            self.stop_voice();
        }
        self.viewer_generation = self.viewer_generation.wrapping_add(1);
        self.viewer = None;
        self.viewer_zoom = media::Zoom::default();
        self.viewer_picture = media::PictureState::default();
        self.video = None;
        self.video_status = None;
        *VIDEO_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.video_next_tick = None;
        self.video_error = None;
        self.images.retain(|key, _| !key.starts_with("image:"));
        self.image_order.retain(|key| !key.starts_with("image:"));
    }

    fn open_image(&mut self, message: Message) {
        if self.media_send_pending(&message) {
            return;
        }
        self.stop_voice();
        self.close_viewer();
        self.attachments_open = false;
        self.media_menu = None;
        self.request_thumbnail(&message);
        if message.kind == "video" {
            let need_poster = !self.images.contains_key(&media::video_poster_key(&message));
            let _ = self.tx.send(Command::Video(
                self.viewer_generation,
                message.clone(),
                need_poster,
            ));
            self.viewer = Some(message);
            return;
        }
        let request = media::image_request(&message);
        let key = request.key();
        self.image_failures.remove(&key);
        self.request_asset(key, request);
        // Opening a sticker with sound plays it, as phones do.
        let sound = message.sticker_sound.then(|| message.clone());
        self.viewer = Some(message);
        if let Some(sticker) = sound {
            self.toggle_sticker_sound(sticker);
        }
    }
}

fn state_call_open(s: &State) -> bool {
    s.snapshot
        .live_call
        .as_ref()
        .is_some_and(|c| c.phase != "elsewhere")
        && !s.call.minimized
}

/// Shows your reaction on a message: `emoji` replaces yours, or an empty one removes it.
fn react_locally(message: &mut Message, emoji: &str) {
    message.reactions.retain(|r| r.sender != "self");
    if !emoji.is_empty() {
        message.reactions.push(crate::model::Reaction {
            sender: "self".into(),
            emoji: emoji.into(),
        });
    }
}
