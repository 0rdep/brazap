use std::{
    io::Read,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use tokio::sync::{Mutex, Notify, RwLock, Semaphore};
use whatsapp_rust::{
    Client, HistorySyncDurabilityHook, HistorySyncKey, HistorySyncMetadata, InboundDurabilityHook,
    appstate_sync::Mutation, prelude::*, wacore::appstate::patch_decode::WAPatchName,
};

use crate::{
    chat_sync_policy::ChatLock,
    config::Config,
    model::{Connection, Message, Phase, Snapshot, now},
    storage::{Archive, StoredMessage, outgoing, project_message},
};

/// Keep the serialized `syncing` flag true while any real WhatsApp sync is
/// being applied. `initial_sync` is the first pairing's blocking bootstrap;
/// the other flags describe a linked app catching up after being away.
fn refresh_syncing(state: &mut Connection) {
    state.syncing = state.initial_sync || state.sync_offline.is_some() || state.sync_history;
}

/// Record that WhatsApp announced real catch-up work. Only a connection that
/// observed one of these signals may later produce a successful-catch-up token.
fn observe_sync(state: &mut Connection) {
    state.sync_seen = true;
    refresh_syncing(state);
}

/// Settle the startup waiter for a linked session. `success` must only be true
/// when `wait_for_startup_sync` returned `Ok`; its errors include teardown and
/// timeout, neither of which proves the app caught up. An initial pairing still
/// leaves its loading screen on either outcome, as before.
fn settle_sync(state: &mut Connection, success: bool) {
    let initial_pairing = state.initial_sync;
    let caught_up = state.sync_seen;
    state.initial_sync = false;
    state.sync_seen = false;
    state.sync_waiting = false;
    state.sync_offline = None;
    state.sync_history = false;
    state.sync_progress = None;
    if success && caught_up && !initial_pairing && !state.sync_failed {
        state.sync_completed = state.sync_completed.saturating_add(1);
    }
    state.sync_failed = false;
    refresh_syncing(state);
}

/// A sync source finished and no startup waiter needs to arbitrate it. This
/// only signals success when at least one real catch-up signal was seen, no
/// other source is still active, and this connection had no ingest failure.
fn settle_idle_sync(state: &mut Connection) {
    if state.phase != Phase::Connected
        || state.sync_waiting
        || state.initial_sync
        || state.sync_offline.is_some()
        || state.sync_history
    {
        return;
    }
    if state.sync_seen && !state.sync_failed {
        state.sync_seen = false;
        state.sync_completed = state.sync_completed.saturating_add(1);
    } else {
        state.sync_seen = false;
    }
    state.sync_failed = false;
    refresh_syncing(state);
}

/// A history chunk failed to ingest. This is not a successful catch-up, so do
/// not leave a pending waiter able to claim one from unrelated offline work.
fn fail_history_sync(state: &mut Connection) {
    state.sync_history = false;
    state.sync_progress = None;
    state.sync_seen = false;
    state.sync_failed = true;
    refresh_syncing(state);
}

pub struct Service {
    pub(crate) devices: crate::ipc::devices::Devices,
    pub(crate) live_calls: crate::calling::Calls,
    pub(crate) read_slots: Semaphore,
    pub(crate) read_jobs: std::sync::Mutex<std::collections::HashSet<(String, i64)>>,
    pub(crate) outbox_locks:
        Mutex<std::collections::HashMap<(String, String), std::sync::Weak<Mutex<()>>>>,
    pub(crate) message_delete_lock: Mutex<()>,
    pub(crate) send_order: crate::outbox::SendOrder,
    pub archive: Archive,
    pub(crate) config: Config,
    pub(crate) settings: RwLock<crate::settings::Settings>,
    pub(crate) mcp_events_changed: Notify,
    pub(crate) updates: RwLock<crate::updates::UpdateState>,
    pub(crate) update_lock: Mutex<()>,
    pub(crate) release_cache: Arc<std::sync::Mutex<crate::updates::ReleaseCache>>,
    pub(crate) sticker_sync_lock: Mutex<()>,
    pub(crate) update_restart: Arc<Notify>,
    pub(crate) update_channel_changed: Arc<Notify>,
    pub(crate) avatar_warming: AtomicBool,
    pub(crate) avatar_refreshes: std::sync::Mutex<std::collections::HashSet<String>>,
    pub(crate) avatar_slots: Semaphore,
    pub(crate) avatar_notice: AtomicBool,
    pub(crate) notifications_ready: AtomicBool,
    pub(crate) chat_locks_ready: AtomicBool,
    pub(crate) connected_at: AtomicU64,
    /// App-side fence for per-connection work. Incremented on every Connected
    /// and Disconnected, because the SDK may auto-reconnect the same Client Arc.
    connection_epoch: AtomicU64,
    pub(crate) logout_in_progress: AtomicBool,
    reset_session: AtomicBool,
    pub(crate) logout_request: Mutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>,
    pub(crate) connection: RwLock<Connection>,
    pub(crate) client: RwLock<Option<Arc<Client>>>,
    revision: tokio::sync::watch::Sender<u64>,
    status_timer: std::sync::Mutex<Option<(i64, tokio::task::JoinHandle<()>)>>,
    pub(crate) delivery_session: RwLock<String>,
    pub(crate) delivery_wake: Arc<Notify>,
    server_instance: Option<String>,
    pub(crate) restart: Notify,
    phone: Mutex<Option<String>>,
    media_slots: Arc<Semaphore>,
    pub(crate) stopping: AtomicBool,
    pub(crate) history_prefetch: crate::history_prefetch::Queue,
    /// Chunks stored by the durability hook whose event has not arrived yet.
    stored_chunks: std::sync::Mutex<std::collections::VecDeque<blake3::Hash>>,
    pub(crate) history_lock: Mutex<()>,
    pub(crate) desktop: Mutex<crate::notifications::Desktop>,
    pub(crate) presence: std::sync::Mutex<crate::presence::Watch>,
    media_jobs: std::sync::Mutex<std::collections::HashSet<String>>,
    media_retry: crate::media_retry::MediaRetry,
    media_locks: crate::media_locks::MediaLocks,
    /// Groups whose name was looked up this session, so each is asked for once.
    group_names: std::sync::Mutex<std::collections::HashSet<String>>,
    /// The region of the account's own number, once known.
    pub(crate) region: std::sync::Mutex<Option<String>>,
    pub(crate) transcriber: Arc<crate::transcription::Transcriber>,
}

impl Service {
    pub async fn open(config: &Config) -> Result<Arc<Self>> {
        ensure!(
            config.connect.is_none(),
            "An SSH client cannot own a WhatsApp profile"
        );
        if config.demo {
            crate::demo::prepare(config)?;
        }
        let archive = Archive::open(&config.database()).await?;
        if config.demo {
            crate::demo::seed(&archive)
                .await
                .context("Populate offline demo profile")?;
        } else {
            // Older archives may still have chat locks in events or history only.
            // Restore those settings before serving any cached conversations.
            archive
                .restore_chat_settings()
                .await
                .context("Restore cached chat settings")?;
        }
        // A confirmed unlink may have been interrupted before local cleanup.
        // No SDK client exists yet, so this is a safe storage reset boundary.
        if archive
            .preference("session_reset_pending".into())
            .await?
            .as_deref()
            == Some("1")
        {
            archive.clear_read_sync().await?;
            archive.clear_sticker_sync().await?;
            archive.database.reset_device(archive.account).await?;
            archive
                .set_preference("session_reset_pending".into(), "0".into())
                .await?;
        }
        archive.recover_live_calls().await?;
        archive.recover_pending_sends().await?;
        let settings = archive.app_settings().await?;
        // Load and validate the library's saved device, rather than guessing
        // authentication from a database file or the presence of archived chats.
        use whatsapp_rust::wacore::store::traits::DeviceStore;
        let has_session = config.demo
            || DeviceStore::load(archive.backend.as_ref())
                .await?
                .is_some_and(|device| device.pn.is_some() && device.account.is_some());
        let channel = settings.update_channel;
        let updates = if config.demo
            && std::env::var("BRAZAP_DEMO_UPDATE").as_deref() != Ok("check")
        {
            crate::demo::updates(channel)
        } else {
            let config = config.clone();
            tokio::task::spawn_blocking(move || crate::updates::restored(&config, channel)).await?
        };
        Ok(Arc::new(Self {
            delivery_session: RwLock::new(crate::delivery::session(&archive, has_session).await?),
            delivery_wake: Default::default(),
            devices: crate::ipc::devices::Devices::load(&archive, config.server).await?,
            live_calls: Default::default(),
            read_slots: Semaphore::new(2),
            read_jobs: Default::default(),
            outbox_locks: Mutex::new(Default::default()),
            message_delete_lock: Mutex::new(()),
            send_order: Default::default(),
            config: config.clone(),
            settings: RwLock::new(settings),
            mcp_events_changed: Notify::new(),
            updates: RwLock::new(updates),
            update_lock: Mutex::new(()),
            release_cache: Default::default(),
            sticker_sync_lock: Mutex::new(()),
            update_restart: Default::default(),
            update_channel_changed: Default::default(),
            avatar_warming: AtomicBool::new(false),
            avatar_refreshes: Default::default(),
            avatar_slots: Semaphore::new(2),
            avatar_notice: AtomicBool::new(false),
            notifications_ready: AtomicBool::new(false),
            chat_locks_ready: AtomicBool::new(false),
            connected_at: AtomicU64::new(0),
            connection_epoch: AtomicU64::new(0),
            logout_in_progress: AtomicBool::new(false),
            reset_session: AtomicBool::new(false),
            logout_request: Mutex::new(None),
            archive,
            connection: RwLock::new(if config.demo {
                crate::demo::connection()
            } else {
                Connection {
                    has_session,
                    ..Default::default()
                }
            }),
            client: RwLock::new(None),
            revision: tokio::sync::watch::channel(0).0,
            status_timer: Default::default(),
            server_instance: config.server.then(|| uuid::Uuid::new_v4().to_string()),
            restart: Notify::new(),
            phone: Mutex::new(None),
            media_slots: Arc::new(Semaphore::new(2)),
            stopping: AtomicBool::new(false),
            history_prefetch: Default::default(),
            stored_chunks: Default::default(),
            history_lock: Mutex::new(()),
            desktop: Mutex::new(crate::notifications::Desktop::default()),
            presence: Default::default(),
            media_jobs: std::sync::Mutex::new(std::collections::HashSet::new()),
            media_retry: Default::default(),
            media_locks: Default::default(),
            group_names: std::sync::Mutex::new(std::collections::HashSet::new()),
            region: std::sync::Mutex::new(None),
            transcriber: Default::default(),
        }))
    }

    pub(crate) fn changed(&self) {
        self.revision.send_modify(|v| *v = v.wrapping_add(1));
    }

    // Wake remote clients at the first expiry even when WhatsApp is idle.
    // The next snapshot will arm the following deadline.
    fn schedule_status_expiry(&self, first: Option<&crate::model::StatusUpdate>) {
        let mut timer = self.status_timer.lock().unwrap();
        if timer.as_ref().map(|(at, _)| *at) == first.map(|s| s.expires_at()) {
            return;
        }
        if let Some((_, task)) = timer.take() {
            task.abort();
        }
        if let Some(status) = first {
            let revision = self.revision_handle();
            let remaining = status.remaining();
            let task = tokio::spawn(async move {
                tokio::time::sleep(remaining).await;
                revision.send_modify(|v| *v = v.wrapping_add(1));
            });
            *timer = Some((status.expires_at(), task));
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        *self.revision.borrow()
    }

    /// For progress reported from blocking work that cannot hold the service.
    pub(crate) fn revision_handle(&self) -> tokio::sync::watch::Sender<u64> {
        self.revision.clone()
    }

    /// Subscribe before comparing so a commit during a snapshot or reconnect
    /// cannot be lost. Coalesce bursts of history/receipt events into one read.
    pub(crate) async fn watch_revision(&self, cursor: &serde_json::Value) -> serde_json::Value {
        let mut rx = self.revision.subscribe();
        if cursor["instance"].as_str() == self.server_instance.as_deref()
            && cursor["revision"].as_u64() == Some(*rx.borrow_and_update())
        {
            let timeout = self
                .presence
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .activity_timeout();
            if tokio::time::timeout(timeout, rx.changed()).await.is_err()
                && self
                    .presence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .expire_activity()
            {
                self.changed();
            }
        }
        if cursor["revision"].as_u64() != Some(self.revision()) {
            tokio::time::sleep(Duration::from_millis(65)).await;
        }
        serde_json::json!({"instance":self.server_instance,"revision":self.revision()})
    }

    fn note_stored_chunk(&self, chunk: blake3::Hash) {
        let mut chunks = self.stored_chunks.lock().unwrap_or_else(|e| e.into_inner());
        // An event may never come; a forgotten chunk is only stored again.
        if chunks.len() == 64 {
            chunks.pop_front();
        }
        chunks.push_back(chunk);
    }

    fn take_stored_chunk(&self, chunk: blake3::Hash) -> bool {
        let mut chunks = self.stored_chunks.lock().unwrap_or_else(|e| e.into_inner());
        let found = chunks.iter().position(|stored| *stored == chunk);
        found.is_some_and(|index| chunks.remove(index).is_some())
    }

    /// A background history chunk failed before it could be archived. Clear
    /// its activity without minting a successful-catch-up token.
    async fn failed_history_sync(&self) {
        let mut state = self.connection.write().await;
        fail_history_sync(&mut state);
        drop(state);
        self.changed();
    }

    pub(crate) fn media_job_running(&self, key: &str) -> bool {
        self.media_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    pub async fn run(self: Arc<Self>) {
        if !self.config.demo || std::env::var("BRAZAP_DEMO_UPDATE").as_deref() == Ok("check") {
            self.spawn_update_checker();
        }
        self.resume_delivery();
        self.spawn_transcriber();
        if self.config.demo {
            while !self.stopping.load(Ordering::Relaxed) {
                self.restart.notified().await;
            }
            return;
        }
        if let Err(error) = self.archive.restore_contact_names().await {
            log::warn!("Could not restore contact names: {error}");
        }
        if let Err(error) = self.archive.backfill_calls().await {
            log::warn!("Could not restore cached call history: {error}");
        }
        match self.archive.recover_archived_history().await {
            Ok(true) => self.changed(),
            Ok(false) => {}
            Err(error) => log::warn!("History recovery failed: {error}"),
        }
        match self.archive.rebuild_projections().await {
            // The open conversation may have been read while the upgrade was
            // still rewriting messages; reload it with the new projection.
            Ok(true) => self.changed(),
            Ok(false) => {}
            Err(error) => log::warn!("Message projection upgrade failed: {error}"),
        }
        if let Err(error) = self.archive.backfill_call_messages().await {
            log::warn!("Call message projection upgrade failed: {error}");
        }
        if let Err(error) = self.archive.backfill_deletions().await {
            log::warn!("Could not restore deletion markers: {error}");
        }
        self.spawn_history_prefetch();
        self.spawn_storage_maintenance();
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                break;
            }
            if self.reset_session.load(Ordering::Acquire) {
                if let Err(error) = self.reset_unlinked_session().await {
                    self.connection.write().await.notice =
                        Some(format!("Could not prepare a fresh session: {error}"));
                    self.changed();
                    tokio::select! {
                        _=tokio::time::sleep(std::time::Duration::from_secs(3)) => {},
                        _=self.restart.notified() => {},
                    }
                    continue;
                }
            }
            let weak = Arc::downgrade(&self);
            let hooks = Persistence {
                archive: self.archive.clone(),
                revision: self.revision.clone(),
                service: weak.clone(),
            };
            let mut sync = whatsapp_rust::wacore::store::device::default_history_sync_config();
            sync.full_sync_days_limit = Some(365);
            sync.on_demand_ready = Some(true);
            sync.complete_on_demand_ready = Some(true);
            let props = whatsapp_rust::wacore::store::DevicePropsOverride::new()
                .with_os("Brazap")
                .with_platform_type(wa::device_props::PlatformType::UWP)
                .with_require_full_sync(true)
                .with_history_sync_config(sync);
            // Secret-encrypted edits need the original's messageSecret; the
            // archive keeps it with each message for when the library's own
            // secret store does not have it.
            let mut cache = whatsapp_rust::CacheConfig::default();
            cache.original_message_resolver = Some(Arc::new(crate::edits::SecretResolver {
                archive: self.archive.clone(),
            }));
            let builder = Bot::builder();
            let builder = if self.config.server {
                builder.with_voip_media_backend_arc(self.live_calls.backend.clone())
            } else {
                builder
            };
            let built = builder
                .with_device_props(props)
                .with_cache_config(cache)
                // Presence follows the window's focus (see `sync_presence`), not the connection.
                .with_presence_policy(whatsapp_rust::PresencePolicy::Manual)
                .with_backend_arc(self.archive.backend.clone())
                .with_inbound_durability_hook(hooks.clone())
                .with_history_sync_durability_hook(hooks)
                .on_event(move |event, client| {
                    let weak = weak.clone();
                    async move {
                        if let Some(service) = weak.upgrade()
                            && let Err(error) = service.on_event(event, client).await
                        {
                            log::error!("Could not process WhatsApp event: {error:#}");
                            service.connection.write().await.notice =
                                Some(format!("Could not save an update: {error}"));
                            service.changed();
                        }
                    }
                })
                .build()
                .await;
            match built {
                Ok(bot) => {
                    *self.client.write().await = Some(bot.client());
                    let client = bot.client();
                    let released = client.store_release();
                    let mut handle = bot.spawn();
                    tokio::select! {
                        outcome=&mut handle => { log::info!("WhatsApp connection ended: {outcome:?}"); }
                        _=self.restart.notified() => {}
                    }
                    let logout = self.logout_request.lock().await.take();
                    let mut logout_result = Ok(());
                    if logout.is_some() {
                        self.clear_notices().await;
                        let report = client.logout().await;
                        if let Err(error) = report.shutdown.device {
                            log::error!("Could not flush the session during logout: {error}");
                        }
                        match report.deregistration {
                            whatsapp_rust::DeregistrationOutcome::Confirmed => {
                                self.reset_session.store(true, Ordering::Release);
                                if let Err(error) = self
                                    .archive
                                    .set_preference("session_reset_pending".into(), "1".into())
                                    .await
                                {
                                    log::error!(
                                        "Could not record pending session cleanup: {error}"
                                    );
                                }
                                log::info!("WhatsApp confirmed device unlinking");
                            }
                            outcome => {
                                log::warn!(
                                    "WhatsApp did not confirm device unlinking: {outcome:?}"
                                );
                                logout_result = Err("WhatsApp did not confirm unlinking. Your login was kept; reconnect and try again.".into());
                            }
                        }
                    }
                    let report = handle.shutdown().await;
                    if let Err(error) = report.shutdown.device {
                        log::error!("Could not flush the WhatsApp session: {error}");
                    }
                    *self.client.write().await = None;
                    drop(client);
                    // Shutdown is not a storage-ownership fence. In particular,
                    // detached savers must finish before fresh keys are written.
                    let wait = released.wait();
                    tokio::pin!(wait);
                    tokio::select! {
                        _=&mut wait => {},
                        _=tokio::time::sleep(std::time::Duration::from_secs(15)) => {
                            log::warn!("Waiting for the old WhatsApp client to release session storage");
                            self.connection.write().await.notice = Some("Finishing the previous connection…".into());
                            self.changed();
                            wait.await;
                        }
                    }
                    if self.reset_session.load(Ordering::Acquire) {
                        if let Err(error) = self.reset_unlinked_session().await {
                            logout_result = Err(format!(
                                "Device unlinked, but local session cleanup needs to retry: {error}"
                            ));
                        }
                    } else if !self.stopping.load(Ordering::Relaxed) {
                        let mut state = self.connection.write().await;
                        self.connection_epoch.fetch_add(1, Ordering::AcqRel);
                        *state = Connection {
                            // A failed unlink keeps the stored login and
                            // reconnects; the pending state hid it from the UI.
                            has_session: logout.is_some() || state.has_session,
                            initial_sync: logout.is_none() && state.initial_sync,
                            sync_completed: state.sync_completed,
                            qr: state.qr.take(),
                            qr_expires_at: state.qr_expires_at,
                            notice: logout_result.as_ref().err().cloned(),
                            ..Default::default()
                        };
                    }
                    if let Some(reply) = logout {
                        self.logout_in_progress.store(false, Ordering::Release);
                        let _ = reply.send(logout_result);
                    }
                }
                Err(error) => {
                    let mut state = self.connection.write().await;
                    state.phase = Phase::Error;
                    state.notice = Some(format!("Could not start WhatsApp: {error}"));
                }
            }
            *self.client.write().await = None;
            self.changed();
            if self.stopping.load(Ordering::Relaxed) {
                break;
            }
            tokio::select! {
                _=tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
                _=self.restart.notified() => {}
            }
        }
    }

    async fn refresh_chat_names(self: &Arc<Self>) -> Result<()> {
        let chats = self.archive.chats().await?;
        let missing: std::collections::HashSet<_> = chats
            .iter()
            .filter(|chat| {
                chat.jid.ends_with("@g.us")
                    && !crate::storage::meaningful_name(&chat.jid, &chat.name)
            })
            .map(|chat| chat.jid.clone())
            .collect();
        let client = self.connected().await?;
        // One overview of every group: missing names, and which groups belong
        // to a community so communities get their own list.
        match client.groups().list_participating().await {
            Ok(groups) => {
                let mut hierarchy = Vec::with_capacity(groups.len());
                for group in groups {
                    let jid = group.id.to_string();
                    let subject = group.subject.unwrap_or_default().trim().to_owned();
                    let (kind, parent) = match &group.hierarchy {
                        whatsapp_rust::GroupHierarchy::Community => ("community", String::new()),
                        whatsapp_rust::GroupHierarchy::Subgroup { parent, kind } => (
                            // The community's own announcement group, "Announcements" on phones.
                            if *kind == whatsapp_rust::SubgroupKind::Announcement {
                                "announcement"
                            } else {
                                "subgroup"
                            },
                            parent.to_string(),
                        ),
                        _ => ("group", String::new()),
                    };
                    if missing.contains(&jid) && !subject.is_empty() {
                        self.archive
                            .name_chat(jid.clone(), subject.clone(), 0, 0)
                            .await?;
                    }
                    hierarchy.push((jid, kind, parent, subject));
                }
                // Groups the overview leaves out (joined since, or answered late) are
                // asked for one by one.
                for jid in &missing {
                    if !hierarchy.iter().any(|(listed, ..)| listed == jid) {
                        self.name_group(jid);
                    }
                }
                self.archive.set_group_hierarchy(hierarchy).await?;
            }
            Err(error) => log::debug!("Group overview refresh: {error}"),
        }
        // Businesses that never sent a push name or name certificate: WhatsApp
        // shows their verified name, which usync reports with the account.
        let unnamed: Vec<(whatsapp_rust::Jid, Vec<String>)> = chats
            .iter()
            // usync answers phone numbers and LIDs only; a hosted business address
            // (@hosted.lid) leaves the whole query unanswered.
            .filter(|chat| {
                // Listed chats show the phone number when they have no name, and a
                // number is not a name even when the address is a LID.
                let phone_only = chat
                    .name
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | ')' | ' '));
                (chat.jid.ends_with("@s.whatsapp.net") || chat.jid.ends_with("@lid"))
                    && (phone_only || !crate::storage::meaningful_name(&chat.jid, &chat.name))
            })
            .filter_map(|chat| {
                let mut aliases = chat.aliases.0.clone();
                aliases.push(chat.jid.clone());
                Some((chat.jid.parse().ok()?, aliases))
            })
            .collect();
        // Once a day at most: unknown numbers stay unnamed and usync is rate limited.
        let checked = self
            .archive
            .preference("business_names_checked_v4_at".into())
            .await?
            .and_then(|at| at.parse::<i64>().ok())
            .unwrap_or(0);
        let unnamed = if now() - checked >= 24 * 3600 {
            unnamed
        } else {
            Vec::new()
        };
        let mut complete = true;
        let (mut asked, mut answered, mut businesses, mut named) = (0, 0, 0, 0);
        for entries in unnamed.chunks(50) {
            let batch: Vec<_> = entries.iter().map(|(jid, _)| jid.clone()).collect();
            asked += batch.len();
            // One failed batch must not skip the others.
            let lookup = |batch: Vec<whatsapp_rust::Jid>| {
                let client = client.clone();
                async move {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(20),
                        client.contacts().get_user_info(&batch),
                    )
                    .await
                    {
                        Ok(Ok(found)) => Ok(found),
                        Ok(Err(error)) => Err(error.to_string()),
                        Err(_) => Err("timed out".to_owned()),
                    }
                }
            };
            let found = match lookup(batch.clone()).await {
                Ok(found) => found,
                Err(error) => {
                    // One address the server does not answer stalls the whole query;
                    // ask for each alone so the others still get their names.
                    log::warn!(
                        "Business names: a lookup of {} chats failed ({error}); asking for each",
                        batch.len()
                    );
                    let mut found = std::collections::HashMap::new();
                    for jid in &batch {
                        match lookup(vec![jid.clone()]).await {
                            Ok(one) => found.extend(one),
                            Err(_) => complete = false,
                        }
                    }
                    found
                }
            };
            answered += found.len();
            businesses += found.values().filter(|i| i.is_business).count();
            for (jid, aliases) in entries {
                let info = found.get(jid).or_else(|| {
                    found
                        .values()
                        .find(|i| i.lid.as_ref() == Some(jid) || i.pn_jid.as_ref() == Some(jid))
                });
                let name = info
                    .and_then(|i| i.verified_name.as_ref())
                    .and_then(|v| v.name.as_deref())
                    .map(str::trim)
                    .filter(|name| !name.is_empty());
                if let Some(name) = name {
                    named += 1;
                    self.archive
                        .name_unnamed_chat(aliases.clone(), name.to_owned())
                        .await?;
                }
            }
        }
        // A failed lookup is retried at the next connection, not a day later.
        if asked > 0 && complete {
            self.archive
                .set_preference("business_names_checked_v4_at".into(), now().to_string())
                .await?;
        }
        if asked > 0 {
            log::info!(
                "Business names: asked about {asked} unnamed chats, {answered} answered, {businesses} businesses, {named} named"
            );
        }
        for chat in chats.iter().filter(|chat| {
            chat.jid.ends_with("@newsletter")
                && !crate::storage::meaningful_name(&chat.jid, &chat.name)
        }) {
            let jid = chat.jid.parse()?;
            if let Ok(Ok(channel)) = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                client.newsletter().get_metadata(&jid),
            )
            .await
            {
                if !channel.name.trim().is_empty() {
                    self.archive
                        .name_chat(chat.jid.clone(), channel.name, 0, 0)
                        .await?;
                }
            }
        }
        self.changed();
        Ok(())
    }

    async fn reset_unlinked_session(&self) -> Result<()> {
        self.connection.write().await.has_session = false;
        self.rotate_delivery_session().await?;
        self.archive.clear_read_sync().await?;
        self.chat_locks_ready.store(false, Ordering::Release);
        let _sticker_sync = self.sticker_sync_lock.lock().await;
        self.archive.clear_sticker_sync().await?;
        // Call only before starting a client, or after its store_release fence.
        self.archive.preserve_identity_links().await?;
        self.archive
            .database
            .reset_device(self.archive.account)
            .await?;
        self.archive
            .set_preference("session_reset_pending".into(), "0".into())
            .await?;
        self.reset_session.store(false, Ordering::Release);
        self.media_retry.clear();
        *self.phone.lock().await = None;
        *self.connection.write().await = Connection {
            phase: Phase::LoggedOut,
            ..Default::default()
        };
        self.changed();
        Ok(())
    }

    async fn on_event(self: &Arc<Self>, event: Arc<Event>, client: Arc<Client>) -> Result<()> {
        // Presence and typing arrive constantly in busy groups. Only the private chat on
        // screen is followed; the desktop's next poll shows it without a reload.
        if matches!(&*event, Event::Presence(_) | Event::ChatPresence(_)) {
            if self.note_presence(&event) {
                self.changed();
            }
            return Ok(());
        }
        // Thousands of these replay from app state on each start, each resolving the chat's
        // aliases and lock several times; none of them changes contacts, LID mappings or locks,
        // so one identity view serves the whole event.
        if matches!(
            &*event,
            Event::MarkChatAsReadUpdate(_)
                | Event::Receipt(_)
                | Event::ServerAck(_)
                | Event::PinUpdate(_)
                | Event::MuteUpdate(_)
                | Event::ArchiveUpdate(_)
        ) {
            return self
                .archive
                .with_identities(self.handle_event(event, client))
                .await?;
        }
        self.handle_event(event, client).await
    }

    async fn handle_event(self: &Arc<Self>, event: Arc<Event>, client: Arc<Client>) -> Result<()> {
        if self.logout_in_progress.load(Ordering::Acquire)
            && matches!(
                &*event,
                Event::Connected(_)
                    | Event::PairSuccess(_)
                    | Event::PairingQrCode(_)
                    | Event::PairingCode(_)
                    | Event::OfflineSyncPreview(_)
                    | Event::OfflineSyncCompleted(_)
                    | Event::OfflineSyncInterrupted(_)
            )
        {
            return Ok(());
        }
        // Most receipts and acks repeat what the archive already shows; a new
        // revision would make every desktop rebuild its snapshot for nothing.
        let mut visible = true;
        match &*event {
            Event::Connected(_) => {
                self.notifications_ready.store(false, Ordering::Release);
                self.connected_at.store(now() as u64, Ordering::Release);
                let epoch;
                {
                    let mut state = self.connection.write().await;
                    // The SDK may auto-reconnect the same Client Arc, so the
                    // pointer alone cannot fence a previous connection's
                    // waiter. Every authenticated generation gets an epoch.
                    epoch = self.connection_epoch.fetch_add(1, Ordering::AcqRel) + 1;
                    let initial_sync = state.initial_sync;
                    // WhatsApp can announce the offline backlog and start
                    // history before it publishes Connected. Keep those real
                    // signals across the state reset instead of dropping the
                    // catch-up banner for this connection.
                    let sync_offline = state.sync_offline.take();
                    let sync_history = state.sync_history;
                    let sync_progress = state.sync_progress;
                    let sync_seen = state.sync_seen;
                    let sync_completed = state.sync_completed;
                    *state = Connection {
                        phase: Phase::Connected,
                        has_session: true,
                        initial_sync,
                        sync_offline,
                        sync_history,
                        sync_progress,
                        sync_seen,
                        sync_waiting: true,
                        sync_completed,
                        ..Default::default()
                    };
                    refresh_syncing(&mut state);
                }
                let weak = Arc::downgrade(self);
                let ready_client = client.clone();
                tokio::spawn(async move {
                    let outcome = ready_client
                        .wait_for_startup_sync(std::time::Duration::from_secs(120))
                        .await;
                    let ready = outcome.is_ok();
                    let Some(service) = weak.upgrade() else {
                        return;
                    };
                    // The SDK's wait is scoped to its own connection generation,
                    // but an auto-reconnect can keep the same Client Arc. Our
                    // epoch is the fence for this task's state update.
                    if service.connection_epoch.load(Ordering::Acquire) != epoch {
                        return;
                    }
                    let current = service.client.read().await;
                    if !current
                        .as_ref()
                        .is_some_and(|c| Arc::ptr_eq(c, &ready_client))
                    {
                        return;
                    }
                    drop(current);
                    {
                        let mut state = service.connection.write().await;
                        if service.connection_epoch.load(Ordering::Acquire) != epoch {
                            return;
                        }
                        // Only an Ok wait proves the startup drain and known
                        // history tasks settled. A timeout or teardown clears
                        // the banner without minting a success token.
                        settle_sync(&mut state, ready);
                        drop(state);
                        service.changed();
                    }
                    if ready {
                        if service.connection_epoch.load(Ordering::Acquire) != epoch {
                            return;
                        }
                        if !service.chat_locks_ready.load(Ordering::Acquire) {
                            // The app previously ignored lock mutations. Replay this
                            // collection once per process so cached SDK versions cannot
                            // leave the application unaware of the phone's locks.
                            let synced = ready_client
                                .resync_app_state(
                                    [WAPatchName::RegularLow],
                                    whatsapp_rust::AppStateResyncMode::Snapshot,
                                )
                                .await
                                .is_ok_and(|report| report.all_synced());
                            let current = service.client.read().await;
                            if current
                                .as_ref()
                                .is_some_and(|c| Arc::ptr_eq(c, &ready_client))
                                && service.connection_epoch.load(Ordering::Acquire) == epoch
                                && synced
                            {
                                service.chat_locks_synced();
                            } else if !service.chat_locks_ready.load(Ordering::Acquire) {
                                log::warn!(
                                    "Could not refresh all chat privacy state; automatic history remains paused. Notifications use archived chat visibility."
                                );
                            }
                        }
                        let current = service.client.read().await;
                        if current
                            .as_ref()
                            .is_some_and(|c| Arc::ptr_eq(c, &ready_client))
                        {
                            service.notifications_ready.store(true, Ordering::Release);
                            service.history_prefetch.wake();
                            service.changed();
                        }
                        drop(current);
                        if service
                            .archive
                            .preference("phone_contacts_synced_v1".into())
                            .await
                            .ok()
                            .flatten()
                            .is_none()
                        {
                            match ready_client.resync_app_state(
                                [whatsapp_rust::wacore::appstate::patch_decode::WAPatchName::CriticalUnblockLow],
                                whatsapp_rust::AppStateResyncMode::Snapshot,
                            ).await {
                                Ok(report) if report.all_synced() => {
                                    if let Err(error) = service.archive.set_preference("phone_contacts_synced_v1".into(),"1".into()).await { log::warn!("Could not save contact sync coverage: {error}"); }
                                    service.changed();
                                }
                                result => log::debug!("Phone contact snapshot not ready: {result:?}"),
                            }
                        }
                        service.delivery_wake.notify_one();
                        service.flush_read_sync().await;
                        let stickers = service.clone();
                        tokio::spawn(async move { stickers.flush_sticker_sync().await });
                        if let Err(error) = service.refresh_chat_names().await {
                            log::debug!("Chat names refresh: {error}");
                        }
                        if let Err(error) = service.warm_avatars().await {
                            log::debug!("Avatar cache warmup: {error}");
                        }
                    }
                });
                self.history_prefetch.synced();
                let archive = self.archive.clone();
                tokio::spawn(async move {
                    loop {
                        let Ok(pending) = archive.pending_history().await else {
                            break;
                        };
                        if pending.is_empty() {
                            break;
                        }
                        let mut failed = false;
                        for row in pending {
                            let key = HistorySyncKey::new(row.chat, row.sender, row.id);
                            if let Err(error) = client
                                .replay_history_sync_notification(&key, &row.data)
                                .await
                            {
                                log::warn!("History recovery will retry on reconnect: {error}");
                                failed = true;
                            }
                        }
                        if failed {
                            break;
                        }
                    }
                });
            }
            Event::OfflineSyncCompleted(_) => {
                self.notifications_ready.store(true, Ordering::Release);
                let mut state = self.connection.write().await;
                state.sync_offline = None;
                settle_idle_sync(&mut state);
            }
            Event::OfflineSyncPreview(preview) => {
                let total = preview.total.max(0) as u32;
                let mut state = self.connection.write().await;
                state.sync_offline = (total > 0).then_some(crate::model::OfflineBacklog {
                    total,
                    messages: preview.messages.max(0) as u32,
                    app_data: preview.app_data_changes.max(0) as u32,
                });
                if total > 0 {
                    observe_sync(&mut state);
                } else {
                    refresh_syncing(&mut state);
                }
            }
            Event::OfflineSyncInterrupted(_) => {
                // The drain ended without its completion marker; the rest is
                // still queued server-side. Drop the claim, but never mint a
                // success token for it.
                let mut state = self.connection.write().await;
                state.sync_offline = None;
                state.sync_seen = false;
                refresh_syncing(&mut state);
            }
            Event::PairSuccess(_) => {
                let mut state = self.connection.write().await;
                state.has_session = true;
                state.initial_sync = true;
                state.syncing = false;
                state.sync_offline = None;
                state.sync_history = false;
                state.sync_progress = None;
                state.sync_seen = false;
                state.sync_waiting = false;
                state.sync_failed = false;
                state.phase = Phase::Reconnecting;
                state.qr = None;
                state.pairing_code = None;
                state.notice = None;
            }
            Event::Disconnected(_) => {
                if let Some(call) = self.live_call().await.filter(|c| !c.ended()) {
                    self.finish_call(
                        &call.id,
                        Some("The call ended because WhatsApp disconnected.".into()),
                    )
                    .await;
                }
                self.notifications_ready.store(false, Ordering::Release);
                let mut state = self.connection.write().await;
                // A different authenticated generation may follow on the same
                // Client Arc. Invalidate anything the old connection's waiter
                // could still settle.
                self.connection_epoch.fetch_add(1, Ordering::AcqRel);
                // The drain and history tasks belong to the connection that
                // ended. A fresh preview or history chunk will re-arm the
                // banner if the replacement connection still has a backlog.
                state.sync_offline = None;
                state.sync_history = false;
                state.sync_progress = None;
                state.sync_seen = false;
                state.sync_waiting = false;
                state.sync_failed = false;
                if state.phase != Phase::LoggedOut {
                    state.phase = Phase::Reconnecting;
                }
                refresh_syncing(&mut state);
            }
            Event::LoggedOut(event) => {
                self.clear_notices().await;
                // Client::logout emits this event even when the unlink IQ failed.
                // The explicit logout path must decide from its typed report.
                if self.logout_in_progress.load(Ordering::Acquire) {
                    return Ok(());
                }
                if matches!(
                    event.reason,
                    whatsapp_rust::types::events::ConnectFailureReason::LoggedOut
                        | whatsapp_rust::types::events::ConnectFailureReason::UnknownLogout
                ) {
                    self.reset_session.store(true, Ordering::Release);
                    self.restart.notify_one();
                    self.archive
                        .set_preference("session_reset_pending".into(), "1".into())
                        .await?;
                    *self.connection.write().await = Connection {
                        phase: Phase::LoggedOut,
                        notice: Some(
                            "This device was unlinked. Preparing a new pairing code…".into(),
                        ),
                        ..Default::default()
                    };
                } else {
                    *self.connection.write().await = Connection {
                        phase: Phase::Error,
                        notice: Some(format!(
                            "WhatsApp refused this connection ({:?}).",
                            event.reason
                        )),
                        ..Default::default()
                    };
                }
            }
            Event::PairingQrCode(qr) => {
                let mut state = self.connection.write().await;
                state.has_session = false;
                state.initial_sync = false;
                state.syncing = false;
                state.sync_offline = None;
                state.sync_history = false;
                state.sync_progress = None;
                state.sync_seen = false;
                state.sync_waiting = false;
                state.sync_failed = false;
                state.phase = Phase::Pairing;
                state.notice = None;
                state.qr = Some(qr.code.clone());
                state.qr_expires_at = Some(now() + qr.timeout.as_secs() as i64);
            }
            Event::PairingCode(code) => {
                let mut state = self.connection.write().await;
                state.pairing_code = Some(code.code.clone());
                state.code_expires_at = Some(now() + code.timeout.as_secs() as i64);
                state.pair_retry_at = None;
                state.notice = None;
            }
            Event::PairingCodeError(error) => {
                let mut state = self.connection.write().await;
                state.notice = Some(error.error.clone());
                state.pairing_code = None;
                state.code_expires_at = None;
                state.pair_retry_at = error
                    .backoff
                    .map(|delay| now() + delay.as_secs() as i64)
                    .or_else(|| {
                        error
                            .rejection
                            .as_ref()
                            .filter(|rejection| rejection.is_throttled())
                            .map(|_| now() + 60)
                    });
            }
            Event::PairingCodeRefresh(refresh) => {
                let mut state = self.connection.write().await;
                state.pairing_code = None;
                state.code_expires_at = None;
                state.notice = Some("The pairing code expired. Request a new code.".into());
                drop(state);
                if !refresh.force_manual
                    && let Some(phone) = self.phone.lock().await.clone()
                {
                    let service = self.clone();
                    tokio::spawn(async move {
                        if let Err(error) = service.pair_phone(phone).await {
                            log::debug!("Pairing refresh did not complete: {error}");
                        }
                    });
                }
            }
            Event::PairingQrCodesExhausted(_) => {
                // The SDK renews QR-only sessions after exhausting its refs.
                // Keep the last image until the replacement arrives; expiry
                // metadata remains available to non-UI consumers.
            }
            Event::Messages(batch) => {
                // The durability hook already committed hook-fed batches; store
                // only event-only ones (newsletters, recoveries that bypass it).
                if !batch.hook_committed {
                    self.store_inbound(&batch.messages).await?;
                }
                let mut viewed = std::collections::HashSet::new();
                for inbound in batch.messages.iter() {
                    let chat = conversation(&inbound.info.source).0;
                    self.name_group(&chat);
                    if !inbound.info.source.is_from_me {
                        viewed.insert(chat);
                    }
                    let row = project_inbound(std::slice::from_ref(inbound)).remove(0);
                    if self.is_fresh_incoming(&inbound.info)
                        && let Err(error) = self.notify_incoming(&row.view).await
                    {
                        log::warn!("Could not prepare an incoming notification: {error:#}");
                    }
                    let fresh =
                        !inbound.info.is_offline && inbound.info.unavailable_request_id.is_none();
                    // Videos are large; they download when played (AGENTS.md). Documents are
                    // never kept, so a download here would be discarded and repeated on save.
                    if row.view.attachment() && !matches!(row.view.kind.as_str(), "video" | "file")
                    {
                        self.queue_media(row.view.clone(), inbound.message.as_ref().clone())
                            .await;
                    }
                    if fresh {
                        self.queue_fresh_voice(&row.view);
                    }
                }
                // Give every desktop the same live batch before the foreground
                // client's automatic read advances the shared watermark.
                for chat in viewed {
                    if self.desktop_viewing(&chat).await
                        && let Err(error) = self.mark_chat_read(chat).await
                    {
                        log::warn!("Could not mark the visible conversation read: {error}");
                    }
                }
            }
            // WhatsApp never delivers view-once content to linked devices, only
            // this notice; keep a placeholder so the conversation shows it.
            Event::UndecryptableMessage(event)
                if event.unavailable_type
                    == whatsapp_rust::wacore::types::events::UnavailableType::ViewOnce
                    && event.info.source.chat.to_string() != crate::stories::CHAT =>
            {
                let info = &event.info;
                let (chat, group) = conversation(&info.source);
                let name = chat_name(info, group);
                let mut row = project_message(
                    chat,
                    info.source.sender.to_string(),
                    info.id.to_string(),
                    info.source.is_from_me,
                    info.timestamp.timestamp(),
                    &crate::content::view_once_placeholder(),
                    name,
                    serde_json::to_string(&**info).unwrap_or_default(),
                );
                row.publish_incoming = self.mcp_enabled().await && self.is_fresh_incoming(info);
                let view = row.view.clone();
                if self.archive.store_message_batch(vec![row], true).await? {
                    self.mcp_events_changed.notify_waiters();
                }
                if self.is_fresh_incoming(info)
                    && let Err(error) = self.notify_incoming(&view).await
                {
                    log::warn!("Could not prepare an incoming notification: {error:#}");
                }
                if !info.source.is_from_me && self.desktop_viewing(&view.chat).await {
                    if let Err(error) = self.mark_chat_read(view.chat.clone()).await {
                        log::warn!("Could not mark the visible conversation read: {error}");
                    }
                }
            }
            Event::MarkChatAsReadUpdate(update) => {
                if let Some(read) = update.action.read {
                    let range = update.action.message_range.as_option();
                    let through = range
                        .and_then(|r| r.last_message_timestamp)
                        .or_else(|| update.action_timestamp.map(|t| t.timestamp()));
                    if through.is_some() || !update.from_full_sync || !read {
                        let refs = range
                            .map(|r| {
                                r.messages
                                    .iter()
                                    .filter_map(|m| {
                                        let key = m.key.as_option()?;
                                        Some(crate::read_state::ReadTarget {
                                            id: key.id.clone()?,
                                            sender: key.participant.clone().unwrap_or_default(),
                                            timestamp: m.timestamp.unwrap_or(0),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        self.archive
                            .apply_chat_read(
                                &update.jid.to_string(),
                                through,
                                refs,
                                update
                                    .action_timestamp
                                    .unwrap_or(update.timestamp)
                                    .timestamp_millis(),
                                !read,
                            )
                            .await?;
                    }
                }
            }
            Event::Receipt(receipt) => {
                use whatsapp_rust::wacore::types::presence::ReceiptType;
                visible = matches!(
                    receipt.r#type,
                    ReceiptType::ReadSelf | ReceiptType::PlayedSelf
                );
                if visible && receipt.source.is_from_me {
                    if receipt.source.chat.to_string() == crate::stories::CHAT {
                        let author = receipt.source.recipient.as_ref().map(ToString::to_string);
                        let ids: Vec<_> = receipt
                            .message_ids
                            .iter()
                            .map(ToString::to_string)
                            .collect();
                        self.archive
                            .mark_status_views(author.as_deref(), &ids)
                            .await?;
                    }
                    self.archive
                        .read_self(
                            &receipt.source.chat.to_string(),
                            &receipt
                                .message_ids
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>(),
                            receipt.timestamp.timestamp_millis(),
                        )
                        .await?;
                }
                let status = match receipt.r#type {
                    ReceiptType::Read | ReceiptType::Played => Some("read"),
                    ReceiptType::Delivered => Some("delivered"),
                    ReceiptType::Sent => Some("sent"),
                    _ => None,
                };
                if let Some(status) = status {
                    visible |= self
                        .archive
                        .receipt(
                            receipt.source.chat.to_string(),
                            receipt
                                .message_ids
                                .iter()
                                .map(ToString::to_string)
                                .collect(),
                            status.into(),
                        )
                        .await?;
                }
            }
            Event::ServerAck(ack) => {
                visible = false;
                if ack.class.as_deref() == Some("message")
                    && let Some(chat) = &ack.from
                {
                    visible = self
                        .archive
                        .receipt(
                            chat.to_string(),
                            vec![ack.id.clone()],
                            if ack.error.is_some() {
                                "failed"
                            } else {
                                "sent"
                            }
                            .into(),
                        )
                        .await?;
                }
            }
            Event::PinUpdate(update) => {
                self.archive
                    .set_chat_action(
                        update.jid.to_string(),
                        crate::chat::ChatAction::Pin,
                        update.action.pinned.unwrap_or(false),
                        0,
                        update
                            .action_timestamp
                            .unwrap_or(update.timestamp)
                            .timestamp_millis(),
                    )
                    .await?;
                self.history_prefetch.wake();
            }
            Event::MuteUpdate(update) => {
                self.archive
                    .set_chat_action(
                        update.jid.to_string(),
                        crate::chat::ChatAction::Mute,
                        update.action.muted.unwrap_or(false),
                        update.action.mute_end_timestamp.unwrap_or(-1),
                        update
                            .action_timestamp
                            .unwrap_or(update.timestamp)
                            .timestamp_millis(),
                    )
                    .await?;
            }
            Event::ArchiveUpdate(update) => {
                self.archive
                    .set_chat_action(
                        update.jid.to_string(),
                        crate::chat::ChatAction::Archive,
                        update.action.archived.unwrap_or(false),
                        0,
                        update
                            .action_timestamp
                            .unwrap_or(update.timestamp)
                            .timestamp_millis(),
                    )
                    .await?;
            }
            Event::DeleteChatUpdate(update) => {
                let chat = update.jid.to_string();
                let through = match update
                    .action
                    .message_range
                    .as_option()
                    .and_then(|r| r.last_message_timestamp)
                {
                    Some(timestamp) => timestamp,
                    None => self.archive.chat_boundary(&chat).await?,
                };
                self.archive.delete_chat_through(&chat, through).await?;
            }
            Event::DeleteMessageForMeUpdate(update) => {
                let chat = update.chat_jid.to_string();
                let sender = if update.from_me {
                    "self".into()
                } else {
                    update
                        .participant_jid
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| chat.clone())
                };
                self.archive
                    .delete_messages_for_me(&chat, vec![(sender, update.message_id.clone())])
                    .await?;
            }
            Event::ContactUpdate(contact) => {
                let name = contact
                    .action
                    .full_name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .or(contact.action.first_name.as_deref())
                    .unwrap_or("");
                self.archive
                    .contact(
                        contact.jid.to_string(),
                        name.into(),
                        serde_json::to_string(contact)?,
                        true,
                    )
                    .await?;
            }
            Event::FavoriteStickerUpdate(event) => {
                self.archive.favorite_sticker(event).await?;
            }
            Event::RemoveRecentStickerUpdate(event) => {
                use diesel::{
                    prelude::*,
                    sql_types::{BigInt, Text},
                };
                let (account, hash, before) = (
                    self.archive.account as i64,
                    event.filehash.clone(),
                    event
                        .action
                        .last_sticker_sent_ts
                        .map(|t| if t > 100_000_000_000 { t / 1000 } else { t })
                        .unwrap_or(i64::MAX),
                );
                self.archive.sql().run(move |conn| {
                    diesel::sql_query("UPDATE brazap_stickers SET recent_at=0 WHERE account=? AND hash=? AND recent_at<=?")
                        .bind::<BigInt,_>(account).bind::<Text,_>(hash).bind::<BigInt,_>(before).execute(conn).map_err(crate::storage::db_error)?;
                    Ok(())
                }).await?;
            }
            Event::ContactRemoved(event) => {
                use diesel::{
                    prelude::*,
                    sql_types::{BigInt, Text},
                };
                let (account, jid) = (self.archive.account as i64, event.jid.to_string());
                self.archive
                    .sql()
                    .run(move |conn| {
                        diesel::sql_query(
                            "DELETE FROM brazap_saved_contacts WHERE account=? AND jid=?",
                        )
                        .bind::<BigInt, _>(account)
                        .bind::<Text, _>(jid)
                        .execute(conn)
                        .map_err(crate::storage::db_error)?;
                        Ok(())
                    })
                    .await?;
            }
            Event::GroupUpdate(event) => {
                // Added to a group, or one created: its messages may come before any name.
                self.name_group(&event.group_jid.to_string());
                if let whatsapp_rust::wacore::stanza::groups::GroupNotificationAction::Subject {
                    subject,
                    ..
                } = &*event.action
                {
                    if self
                        .archive
                        .allow_chat(&event.group_jid.to_string())
                        .await
                        .is_ok()
                    {
                        self.archive
                            .name_chat(event.group_jid.to_string(), subject.clone(), 0, 0)
                            .await?;
                    }
                }
            }
            Event::LockChatUpdate(event) => {
                if let Some(locked) = event.action.locked {
                    self.archive
                        .set_chat_locked(
                            event.jid.to_string(),
                            locked,
                            event
                                .action_timestamp
                                .unwrap_or(event.timestamp)
                                .timestamp_millis(),
                        )
                        .await?;
                    self.mcp_events_changed.notify_waiters();
                    if locked {
                        if let Some(call) = self.live_call().await.filter(|call| !call.ended()) {
                            if self.archive.identities().await?.is_locked(&call.chat) {
                                let _ = self.end_call(&call.id).await;
                                let _ = self.dismiss_call(&call.id).await;
                            }
                        }
                    }
                }
            }
            Event::PictureUpdate(picture) => {
                self.archive
                    .invalidate_avatar(picture.jid.to_string())
                    .await?;
            }
            Event::IncomingCall(call) => {
                self.incoming_call(call).await?;
            }
            Event::CallEndedElsewhere(call) => {
                use whatsapp_rust::wacore::types::call::ElsewhereOutcome;
                let outcome = match call.outcome {
                    ElsewhereOutcome::Accepted => Some("accepted_elsewhere"),
                    ElsewhereOutcome::Rejected => Some("declined"),
                    _ => None,
                };
                self.resolve_incoming(&call.call_id, outcome).await;
            }
            Event::MissedCall(call) => {
                self.resolve_ringing(&call.call_id, "missed").await;
            }
            Event::CallLogSync(call) => {
                // A phone can sync a result even if we missed the termination
                // stanza. Never let a replay or an ongoing entry end a call.
                use wa::call_log_record::CallResult;
                if !call.from_full_sync && !call.from_me {
                    let outcome = match call.record.call_result {
                        Some(CallResult::ACCEPTEDELSEWHERE | CallResult::CONNECTED) => {
                            Some("accepted_elsewhere")
                        }
                        Some(CallResult::REJECTED) => Some("declined"),
                        Some(
                            CallResult::MISSED | CallResult::ABANDONED | CallResult::CANCELLED,
                        ) => Some("missed"),
                        Some(CallResult::FAILED | CallResult::UNAVAILABLE) => Some("failed"),
                        _ => None,
                    };
                    if let Some(outcome) = outcome {
                        self.resolve_ringing(&call.call_id, outcome).await;
                    }
                }
                let device = client.persistence_manager().get_device_snapshot();
                let own: Vec<_> = [device.pn.as_ref(), device.lid.as_ref()]
                    .into_iter()
                    .flatten()
                    .map(|jid| jid.to_non_ad().to_string())
                    .collect();
                let mut record = (*call.record).clone();
                record.call_id.get_or_insert_with(|| call.call_id.clone());
                self.archive
                    .store_call(
                        &record,
                        Some(call.from_me),
                        Some(call.call_creator_jid.to_string()),
                        &own,
                    )
                    .await?;
            }
            Event::CallLogHistory(call) => {
                let own = self.archive.own_jids().await?;
                self.archive
                    .store_call(
                        &call.record,
                        call.from_me,
                        call.call_creator_jid.as_ref().map(ToString::to_string),
                        &own,
                    )
                    .await?;
            }
            Event::HistorySync(history) => {
                let request_id = history.peer_data_request_session_id().map(str::to_owned);
                let progress = history.progress();
                let background = history.sync_type()
                    != wa::history_sync::HistorySyncType::ON_DEMAND as i32
                    && history.sync_type()
                        != wa::history_sync::HistorySyncType::RECENT_CONVERSATIONS_ON_DEMAND as i32;
                if background {
                    let mut state = self.connection.write().await;
                    state.sync_history = true;
                    if let Some(progress) = progress {
                        // 100% is the final chunk; the progress bar is kept
                        // off once WhatsApp says there is nothing left.
                        let progress = progress.min(100);
                        state.sync_progress = (progress < 100).then_some(progress);
                    }
                    observe_sync(&mut state);
                    drop(state);
                    self.changed();
                }
                let history = history.clone();
                let decoded = match tokio::task::spawn_blocking(move || {
                    let decoded = history.get().cloned()?;
                    Some((decoded, blake3::hash(history.compressed_bytes())))
                })
                .await
                {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        if background {
                            self.failed_history_sync().await;
                        }
                        return Err(error.into());
                    }
                };
                let Some((decoded, chunk)) = decoded else {
                    // `LazyHistorySync::get` returns None only when the payload
                    // cannot be inflated or decoded. That is an ingest failure,
                    // not an empty chunk.
                    if background {
                        self.failed_history_sync().await;
                    }
                    bail!("Could not decode a history sync chunk");
                };
                let stored = async {
                    // The library publishes a chunk after `on_compressed_chunk`
                    // has stored it, so this is rarely needed.
                    if !self.take_stored_chunk(chunk) {
                        ingest_history(&self.archive, &decoded).await?;
                    }
                    self.archive
                        .history_response(request_id.as_deref(), decoded.progress.or(progress))
                        .await
                };
                if let Err(error) = stored.await {
                    if background {
                        self.failed_history_sync().await;
                    }
                    return Err(error);
                }
                if background {
                    let mut state = self.connection.write().await;
                    if progress.is_some_and(|progress| progress >= 100) {
                        state.sync_history = false;
                        state.sync_progress = None;
                    }
                    settle_idle_sync(&mut state);
                    drop(state);
                    self.history_prefetch.synced();
                }
            }
            _ => {}
        }
        // Each start replays these from a snapshot that keeps the current state, so logging
        // them again only grows the table. Mutes are not replayed on start, and
        // `restore_chat_settings` may need logged mutes and locks again, so those always stay.
        let replayed = match &*event {
            Event::MarkChatAsReadUpdate(update) => update.from_full_sync,
            Event::PinUpdate(update) => update.from_full_sync,
            Event::ArchiveUpdate(update) => update.from_full_sync,
            _ => false,
        };
        if !replayed
            && matches!(
                &*event,
                Event::GroupUpdate(_)
                    | Event::ContactUpdate(_)
                    | Event::ContactRemoved(_)
                    | Event::LockChatUpdate(_)
                    | Event::Receipt(_)
                    | Event::PinUpdate(_)
                    | Event::MuteUpdate(_)
                    | Event::ArchiveUpdate(_)
                    | Event::StarUpdate(_)
                    | Event::MarkChatAsReadUpdate(_)
                    | Event::DeleteChatUpdate(_)
                    | Event::ClearChatUpdate(_)
                    | Event::DeleteMessageForMeUpdate(_)
            )
        {
            self.archive
                .event(
                    format!("{:?}", event.kind()),
                    serde_json::to_string(&*event)?,
                )
                .await?;
        }
        if visible {
            self.changed();
        }
        Ok(())
    }

    /// Open a linked profile's local chat list without waiting for WhatsApp,
    /// call history, or other secondary data. Use the same visibility rules
    /// as the normal snapshot, and check session state again after reading.
    #[cfg(feature = "desktop")]
    pub(crate) async fn desktop_bootstrap(&self) -> Result<Option<Snapshot>> {
        let readable = |connection: &Connection| connection.has_session && !connection.initial_sync;
        if !readable(&*self.connection.read().await) {
            return Ok(None);
        }
        let chats = self.archive.chats().await?;
        let connection = self.connection.read().await.clone();
        if !readable(&connection) {
            return Ok(None);
        }
        Ok(Some(Snapshot {
            delivery_scope: self.delivery_scope().await,
            chats,
            connection,
            settings: self.settings.read().await.clone(),
            updates: self.updates.read().await.clone(),
            revision: self.revision(),
            ..Default::default()
        }))
    }

    pub async fn snapshot(&self, selected_chat: Option<String>) -> Result<Snapshot> {
        // Capture this before even the identity lookup. A change during any
        // of the reads must invalidate the snapshot on the next heartbeat.
        let revision = self.revision();
        self.archive
            .with_identities(self.build_snapshot(selected_chat, revision))
            .await?
    }

    async fn build_snapshot(
        &self,
        selected_chat: Option<String>,
        revision: u64,
    ) -> Result<Snapshot> {
        let identities = self.archive.identities().await?;
        let selected_chat = selected_chat
            .map(|chat| identities.canonical(&chat))
            .filter(|chat| chat != crate::stories::CHAT && !identities.is_locked(chat));
        let messages = match &selected_chat {
            Some(chat) => {
                self.archive
                    .messages(chat.clone(), crate::history::CHAT_PAGE_SIZE, None)
                    .await?
            }
            None => Vec::new(),
        };
        let all_chats = self.archive.chats().await?;
        let selected_chat =
            selected_chat.filter(|jid| all_chats.iter().any(|c| c.matches_jid(jid)));
        let messages = if selected_chat.is_some() {
            messages
        } else {
            Vec::new()
        };
        let current_chat = selected_chat
            .as_ref()
            .and_then(|jid| all_chats.iter().find(|c| &c.jid == jid).cloned());
        let chats = all_chats;
        let presence = current_chat
            .as_ref()
            .and_then(|chat| self.chat_presence(&chat.jid));
        let (settings, updates) = {
            let settings = self.settings.read().await;
            let updates = self
                .updates
                .read()
                .await
                .clone()
                .for_desktop(self.config.server);
            (settings.clone(), updates)
        };
        let statuses = self.archive.statuses().await?;
        self.schedule_status_expiry(statuses.first());
        Ok(Snapshot {
            offline: false,
            device_requests: self.devices.requests().await,
            statuses,
            updates,
            connection: self.connection.read().await.clone(),
            chats,
            messages,
            selected_chat,
            delivery_scope: self.delivery_scope().await,
            server_instance: self.server_instance.clone(),
            revision,
            calls: self.archive.calls().await?,
            live_call: self.live_call().await.filter(|call| !call.expired()),
            current_chat,
            settings,
            region: self.account_region().await,
            favorite_stickers: self.favorite_sticker_hashes().await.unwrap_or_default(),
            transcription: self.transcription_engine().await,
            presence,
        })
    }

    pub(crate) async fn connected(&self) -> Result<Arc<Client>> {
        ensure!(
            !self.config.demo,
            "This operation is not simulated in demo mode"
        );
        ensure!(
            !self.logout_in_progress.load(Ordering::Acquire),
            "Logout is in progress"
        );
        ensure!(
            self.connection.read().await.phase == Phase::Connected,
            "WhatsApp is not connected. Complete pairing or wait for reconnection."
        );
        self.client
            .read()
            .await
            .clone()
            .context("WhatsApp is starting")
    }

    pub async fn pair_phone(&self, phone: String) -> Result<()> {
        if let Some(retry_at) = self.connection.read().await.pair_retry_at {
            ensure!(
                retry_at <= now(),
                "Wait {} seconds before requesting another code",
                retry_at - now()
            );
        }
        let phone = phone
            .trim()
            .trim_start_matches('+')
            .replace([' ', '-', '(', ')'], "");
        ensure!(
            (8..=15).contains(&phone.len()) && phone.bytes().all(|b| b.is_ascii_digit()),
            "Enter a phone number including country code."
        );
        ensure!(
            self.connection.read().await.phase != Phase::Connected,
            "WhatsApp is already connected"
        );
        let client = self
            .client
            .read()
            .await
            .clone()
            .context("Wait for WhatsApp to finish starting")?;
        let mut guard = self.phone.lock().await;
        client
            .pair_with_code(whatsapp_rust::pair_code::PairCodeOptions {
                phone_number: phone.clone(),
                ..Default::default()
            })
            .await?;
        *guard = Some(phone);
        Ok(())
    }

    pub async fn reconnect(&self) {
        self.restart.notify_one();
    }

    pub async fn send_text(&self, chat: String, text: String) -> Result<Message> {
        self.send_text_with_id(chat, text, None, crate::outbox::new_id(), None)
            .await
    }

    pub async fn send_voice(&self, upload: crate::model::VoiceUpload) -> Result<Message> {
        self.send_voice_with(upload, None, None).await
    }

    /// [`Self::send_voice`]; `early` gets the message as soon as it shows as sending.
    pub(crate) async fn send_voice_with(
        &self,
        upload: crate::model::VoiceUpload,
        identity: Option<crate::outbox::SendIdentity>,
        early: Option<tokio::sync::oneshot::Sender<Message>>,
    ) -> Result<Message> {
        let (id, timestamp) = crate::outbox::SendIdentity::checked(identity)?;
        self.archive.allow_chat(&upload.chat).await?;
        ensure!(
            (1..=600).contains(&upload.duration_seconds),
            "Voice messages must be between one second and ten minutes"
        );
        ensure!(upload.waveform.len() <= 64, "Invalid voice waveform");
        let metadata = tokio::fs::metadata(&upload.path)
            .await
            .context("Cannot open voice recording")?;
        ensure!(
            metadata.is_file() && metadata.len() <= 8 * 1024 * 1024,
            "Voice recording is too large"
        );
        let bytes = tokio::fs::read(&upload.path).await?;
        let header = bytes.get(26).map(|segments| 27 + usize::from(*segments));
        ensure!(
            bytes.starts_with(b"OggS")
                && header.is_some_and(|at| bytes.get(at..at + 8) == Some(b"OpusHead")),
            "Voice recording must be Ogg Opus audio"
        );
        let jid: whatsapp_rust::Jid = upload.chat.parse()?;
        let context = match &upload.reply_to {
            Some(target) => Some(self.quote_context(&upload.chat, target).await?),
            None => None,
        };
        if self.config.demo {
            let mut audio = wa::message::AudioMessage::default();
            audio.mimetype = Some("audio/ogg; codecs=opus".into());
            audio.ptt = Some(true);
            audio.seconds = Some(upload.duration_seconds);
            audio.waveform = Some(upload.waveform);
            if let Some(context) = context {
                audio.context_info = MessageField::some(context);
            }
            let mut message = wa::Message::default();
            message.audio_message = MessageField::some(audio);
            if upload.view_once {
                message = crate::content::into_view_once(message)?;
            }
            let media = (!upload.view_once).then_some(bytes);
            return self
                .demo_send_as(upload.chat, message, media, id, timestamp)
                .await;
        }
        let client = self.connected().await?;
        let turn = self.send_order.ticket();
        let build = |uploaded: whatsapp_rust::upload::UploadResponse| -> Result<wa::Message> {
            let mut options = whatsapp_rust::media::AudioOptions::default()
                .with_ptt(true)
                .with_duration_seconds(upload.duration_seconds)
                .with_waveform(upload.waveform.clone());
            if let Some(context) = context.clone() {
                options = options.with_context_info(Box::new(context));
            }
            let message = whatsapp_rust::media::audio_message(uploaded, options);
            // A view-once voice message is not kept: only the phone can play it.
            if upload.view_once {
                crate::content::into_view_once(message)
            } else {
                Ok(message)
            }
        };
        let media = (!upload.view_once).then(|| bytes.clone());
        let mut pending = wa::message::AudioMessage::default();
        pending.mimetype = Some("audio/ogg; codecs=opus".into());
        pending.ptt = Some(true);
        pending.seconds = Some(upload.duration_seconds);
        pending.waveform = Some(upload.waveform.clone());
        pending.file_length = Some(bytes.len() as u64);
        if let Some(context) = context.clone() {
            pending.context_info = MessageField::some(context);
        }
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(pending);
        if upload.view_once {
            message = crate::content::into_view_once(message)?;
        }
        let staged = self
            .stage_outgoing(&client, &jid, &message, media, id, timestamp)
            .await?;
        if let Some(early) = early {
            let _ = early.send(staged.clone());
        }
        let uploaded = client
            .upload(
                bytes,
                whatsapp_rust::download::MediaType::Audio,
                Default::default(),
            )
            .await
            .map_err(anyhow::Error::from)
            .and_then(build);
        self.send_uploaded(client, staged, uploaded, turn).await
    }

    /// Sends a staged message once its upload is done and every send started before it has
    /// gone, or marks it failed.
    async fn send_uploaded(
        &self,
        client: Arc<Client>,
        staged: Message,
        uploaded: Result<wa::Message>,
        turn: crate::outbox::Turn<'_>,
    ) -> Result<Message> {
        let message = match uploaded {
            Ok(message) => message,
            Err(error) => {
                self.fail_staged(&staged).await?;
                return Err(error);
            }
        };
        turn.wait().await;
        self.send_staged(client, staged, message).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_attachment(
        &self,
        chat: String,
        path: String,
        kind: String,
        caption: String,
        view_once: bool,
        mentions: Vec<String>,
        mention_everyone: bool,
    ) -> Result<Message> {
        self.send_attachment_with(
            chat,
            path,
            kind,
            caption,
            view_once,
            mentions,
            mention_everyone,
            None,
            None,
            None,
            None,
        )
        .await
    }

    /// Opens an album in `chat` for `images` photos and `videos` videos, which follow
    /// with [`Self::send_attachment_with`] under the returned album id.
    pub async fn start_album(&self, chat: String, images: u32, videos: u32) -> Result<String> {
        self.start_album_with(chat, images, videos, None).await
    }

    pub(crate) async fn start_album_with(
        &self,
        chat: String,
        images: u32,
        videos: u32,
        identity: Option<crate::outbox::SendIdentity>,
    ) -> Result<String> {
        let (id, timestamp) = crate::outbox::SendIdentity::checked(identity)?;
        self.archive.allow_chat(&chat).await?;
        ensure!(
            (2..=100).contains(&(images + videos)),
            "An album needs between 2 and 100 photos and videos"
        );
        let message = crate::content::album(images, videos);
        if self.config.demo {
            return Ok(self
                .demo_send_as(chat, message, None, id, timestamp)
                .await?
                .id);
        }
        let client = self.connected().await?;
        let turn = self.send_order.ticket();
        turn.wait().await;
        let staged = self
            .stage_outgoing(&client, &chat.parse()?, &message, None, id, timestamp)
            .await?;
        Ok(self.send_staged(client, staged, message).await?.id)
    }

    /// Sends photos and videos together as one album. Each item keeps its own caption,
    /// as WhatsApp has no caption for the album itself.
    pub async fn send_album(
        &self,
        chat: String,
        items: Vec<crate::model::AlbumItem>,
    ) -> Result<Vec<Message>> {
        ensure!(
            items
                .iter()
                .all(|item| matches!(item.kind.as_str(), "image" | "video")),
            "Albums hold only photos and videos"
        );
        let videos = items.iter().filter(|item| item.kind == "video").count() as u32;
        let album = self
            .start_album(chat.clone(), items.len() as u32 - videos, videos)
            .await?;
        let mut sent = Vec::with_capacity(items.len());
        for item in items {
            sent.push(
                self.send_attachment_with(
                    chat.clone(),
                    item.path,
                    item.kind,
                    item.caption,
                    false,
                    item.mentions,
                    item.mention_everyone,
                    None,
                    Some(album.clone()),
                    None,
                    None,
                )
                .await?,
            );
        }
        Ok(sent)
    }

    /// [`Self::send_attachment`]; `early` gets the message as soon as it shows as sending.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_attachment_with(
        &self,
        chat: String,
        path: String,
        kind: String,
        caption: String,
        view_once: bool,
        mentions: Vec<String>,
        mention_everyone: bool,
        reply: Option<crate::model::MessageCursor>,
        album: Option<String>,
        identity: Option<crate::outbox::SendIdentity>,
        early: Option<tokio::sync::oneshot::Sender<Message>>,
    ) -> Result<Message> {
        let (id, timestamp) = crate::outbox::SendIdentity::checked(identity)?;
        self.archive.allow_chat(&chat).await?;
        let quote = match &reply {
            Some(target) => Some(self.quote_context(&chat, target).await?),
            None => None,
        };
        ensure!(caption.len() <= 65_536, "Message is too long");
        ensure!(
            album.is_none() || (matches!(kind.as_str(), "image" | "video") && !view_once),
            "Albums hold only photos and videos that are not view once"
        );
        if let Some(album) = &album {
            crate::outbox::checked_id(album.clone())?;
        }
        ensure!(
            mentions.len() <= 1024
                && mentions
                    .iter()
                    .all(|jid| jid.parse::<whatsapp_rust::Jid>().is_ok()),
            "Invalid mention"
        );
        ensure!(
            kind != "audio" || caption.trim().is_empty(),
            "Audio files do not support captions."
        );
        // Voice messages go through send_voice; audio files, stickers and
        // documents cannot be view once.
        ensure!(
            !view_once || matches!(kind.as_str(), "image" | "video"),
            crate::content::VIEW_ONCE_KINDS
        );
        if self.config.demo {
            return self
                .demo_attachment(
                    chat, path, kind, caption, view_once, quote, album, id, timestamp,
                )
                .await;
        }
        let client = self.connected().await?;
        let path = Path::new(&path);
        let metadata = tokio::fs::metadata(path)
            .await
            .context("Cannot open attachment")?;
        ensure!(metadata.is_file(), "Choose a file to attach");
        let length = metadata.len();
        let name = path
            .file_name()
            .context("Missing file name")?
            .to_string_lossy()
            .into_owned();
        let mime = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();
        let media_type = match kind.as_str() {
            "image" => whatsapp_rust::download::MediaType::Image,
            "video" => whatsapp_rust::download::MediaType::Video,
            "audio" => whatsapp_rust::download::MediaType::Audio,
            "sticker" => {
                ensure!(mime == "image/webp", "Stickers must be WebP files");
                whatsapp_rust::download::MediaType::Sticker
            }
            "file" => whatsapp_rust::download::MediaType::Document,
            _ => bail!("Unsupported attachment kind"),
        };
        let turn = self.send_order.ticket();
        use whatsapp_rust::media;
        let build = |uploaded: whatsapp_rust::upload::UploadResponse| -> Result<wa::Message> {
            let (mime, caption, name) = (mime.clone(), caption.clone(), name.clone());
            let message = match kind.as_str() {
                "image" => media::image_message(
                    uploaded,
                    media::ImageOptions::default()
                        .with_mimetype(mime)
                        .with_caption(caption),
                ),
                "video" => media::video_message(
                    uploaded,
                    media::VideoOptions::default()
                        .with_mimetype(mime)
                        .with_caption(caption),
                ),
                "audio" => media::audio_message(
                    uploaded,
                    media::AudioOptions::default()
                        .with_mimetype(mime)
                        .with_ptt(false),
                ),
                "sticker" => {
                    let mut sticker = wa::message::StickerMessage::default();
                    sticker.url = Some(uploaded.url);
                    sticker.direct_path = Some(uploaded.direct_path);
                    sticker.media_key = Some(uploaded.media_key.to_vec());
                    sticker.file_sha256 = Some(uploaded.file_sha256.to_vec());
                    sticker.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
                    sticker.file_length = Some(uploaded.file_length);
                    sticker.mimetype = Some("image/webp".into());
                    let mut message = wa::Message::default();
                    message.sticker_message = MessageField::some(sticker);
                    message
                }
                _ => media::document_message(
                    uploaded,
                    media::DocumentOptions::default()
                        .with_file_name(name)
                        .with_mimetype(mime)
                        .with_caption(caption),
                ),
            };
            let mut message = message;
            crate::content::tag_caption(&mut message, mentions.clone(), mention_everyone);
            if let Some(quote) = &quote {
                crate::content::quote_into(&mut message, quote);
            }
            if let Some(album) = &album {
                crate::content::join_album(&mut message, &chat, album);
            }
            // Like WhatsApp, keep no copy of view-once media after sending it.
            if view_once {
                crate::content::into_view_once(message)
            } else {
                Ok(message)
            }
        };
        // Photos, videos, audio and stickers are kept to view again. Documents are not;
        // like media too large to keep, they download again when saved.
        let media = if !view_once && kind != "file" && length <= crate::media_recovery::KEEP_LIMIT {
            Some(tokio::fs::read(path).await?)
        } else {
            None
        };
        let mut pending = not_uploaded(&kind, &mime, &caption, &name, length);
        crate::content::tag_caption(&mut pending, mentions.clone(), mention_everyone);
        if let Some(quote) = &quote {
            crate::content::quote_into(&mut pending, quote);
        }
        if let Some(album) = &album {
            crate::content::join_album(&mut pending, &chat, album);
        }
        if view_once {
            pending = crate::content::into_view_once(pending)?;
        }
        // Hold the source open before acknowledging staging. The desktop can
        // then release a pasted file's temporary path while the upload runs.
        let source = tokio::fs::File::open(path)
            .await
            .context("Cannot open attachment")?;
        let staged = self
            .stage_outgoing(&client, &chat.parse()?, &pending, media, id, timestamp)
            .await?;
        if let Some(early) = early {
            let _ = early.send(staged.clone());
        }
        let uploaded = upload_file(&client, source.into_std().await, media_type)
            .await
            .and_then(build);
        self.send_uploaded(client, staged, uploaded, turn).await
    }

    pub(crate) async fn send_prepared(
        &self,
        client: Arc<Client>,
        jid: whatsapp_rust::Jid,
        message: wa::Message,
        media: Option<Vec<u8>>,
    ) -> Result<Message> {
        let staged = self
            .stage_outgoing(&client, &jid, &message, media, None, None)
            .await?;
        self.send_staged(client, staged, message).await
    }

    /// Shows a message as sending in its chat before its media is uploaded and it is sent.
    pub(crate) async fn stage_outgoing(
        &self,
        client: &Client,
        jid: &whatsapp_rust::Jid,
        message: &wa::Message,
        media: Option<Vec<u8>>,
        id: Option<String>,
        timestamp: Option<i64>,
    ) -> Result<Message> {
        self.archive.allow_chat(&jid.to_string()).await?;
        let chat = self.archive.canonical_chat(&jid.to_string()).await?;
        let id = match id {
            // The interface already shows the message under this id.
            Some(id) => {
                ensure!(
                    self.archive.outgoing_view(&chat, &id).await?.is_none(),
                    "Message ID already belongs to another message"
                );
                id
            }
            None => client.generate_message_id().to_string(),
        };
        let mut row = outgoing(chat, id, message);
        if let Some(timestamp) = timestamp {
            row.view.timestamp = timestamp;
        }
        row.view.status = "sending".into();
        let mut view = row.view.clone();
        self.archive.store_messages(vec![row], true).await?;
        if let Some(bytes) = media {
            if let Err(error) = self.archive.put_media(&view, bytes).await {
                self.fail_staged(&view).await?;
                return Err(error);
            }
            view.has_media = true;
        }
        self.changed();
        Ok(view)
    }

    /// Marks a staged message failed when it could not be prepared for sending.
    pub(crate) async fn fail_staged(&self, staged: &Message) -> Result<()> {
        self.archive
            .receipt(
                staged.chat.clone(),
                vec![staged.id.clone()],
                "failed".into(),
            )
            .await?;
        self.changed();
        Ok(())
    }

    /// Sends a staged message as `message`, which replaces the protobuf it was staged with
    /// (an upload adds its media location); it keeps its identity and time.
    pub(crate) async fn send_staged(
        &self,
        client: Arc<Client>,
        staged: Message,
        message: wa::Message,
    ) -> Result<Message> {
        let (chat, id) = (staged.chat.clone(), staged.id.clone());
        let jid: whatsapp_rust::Jid = chat.parse()?;
        let mut row = outgoing(chat.clone(), id.clone(), &message);
        row.view.timestamp = staged.timestamp;
        row.view.status = staged.status.clone();
        row.view.has_media = staged.has_media;
        self.archive.replace_staged(&row).await?;
        let mut view = row.view;
        // The archive keeps album items as they are received; the wire wraps them.
        let message = crate::content::album_wire(message);
        let request = whatsapp_rust::SendRequest::new(&jid, message).with_options(
            whatsapp_rust::SendOptions::default()
                .with_message_id(whatsapp_rust::MessageId::new(id.clone())?),
        );
        match client.send(request).await {
            Ok(_) => {
                self.archive
                    .receipt(chat, vec![id.to_string()], "sent".into())
                    .await?;
                view.status = "sent".into();
                self.changed();
                Ok(view)
            }
            Err(error) => {
                self.archive
                    .receipt(chat, vec![id.to_string()], "failed".into())
                    .await?;
                self.changed();
                Err(error.into())
            }
        }
    }

    /// Looks up a group's name from WhatsApp when the archive has none, once per session.
    /// A group joined after the connection's overview otherwise stays "Unnamed group".
    fn name_group(self: &Arc<Self>, chat: &str) {
        if !chat.ends_with("@g.us")
            || self.config.demo
            || !self
                .group_names
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(chat.to_owned())
        {
            return;
        }
        let service = self.clone();
        let chat = chat.to_owned();
        tokio::spawn(async move {
            let result = async {
                if service.archive.chat_named(chat.clone()).await?
                    || service.archive.allow_chat(&chat).await.is_err()
                {
                    return Ok(());
                }
                let client = service.connected().await?;
                let group = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    client.groups().fetch_metadata(&chat.parse()?),
                )
                .await??;
                let subject = group.subject.unwrap_or_default().trim().to_owned();
                if !subject.is_empty() {
                    service
                        .archive
                        .name_unnamed_chat(vec![chat.clone()], subject)
                        .await?;
                    service.changed();
                }
                anyhow::Ok(())
            }
            .await;
            if let Err(error) = result {
                log::debug!("Group name lookup: {error:#}");
                // A later message asks again.
                service
                    .group_names
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&chat);
            }
        });
    }

    /// The key of a message in `media_retry`, or `None` when nothing is recorded for it.
    async fn media_retry_key(&self, message: &Message) -> Option<crate::media_retry::Key> {
        if !self.media_retry.tracks(&message.id) {
            return None;
        }
        let source = self
            .archive
            .message_source(&message.chat, &message.sender, &message.id)
            .await
            .ok()?;
        Some((source.chat, source.sender, message.id.clone()))
    }

    /// Whether automatic downloads should leave this message alone for now, because its
    /// expired media could not be recovered recently.
    pub(crate) async fn media_retry_waits(&self, message: &Message) -> bool {
        self.media_retry_key(message)
            .await
            .is_some_and(|key| self.media_retry.waits(&key, Instant::now()))
    }

    async fn queue_media(self: &Arc<Self>, message: Message, proto: wa::Message) {
        if self.media_retry_waits(&message).await {
            return;
        }
        let key = format!("{}:{}:{}", message.chat, message.sender, message.id);
        if !self
            .media_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            let _permit = service.media_slots.acquire().await;
            // A preview may have tried the same media while this waited for its slot.
            if !service.media_retry_waits(&message).await
                && let Err(error) = service.download_media(&message, proto).await
            {
                log::debug!("Attachment download deferred: {error}");
            }
            service
                .media_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        });
    }

    pub fn prepare_media(self: &Arc<Self>, chat: String, items: Vec<(String, String)>) {
        let service = self.clone();
        tokio::spawn(async move {
            for (sender, id) in items.into_iter().take(100) {
                if let Ok(proto) = service
                    .archive
                    .raw_message(chat.clone(), sender.clone(), id.clone())
                    .await
                {
                    let row = project_message(
                        chat.clone(),
                        sender,
                        id,
                        false,
                        0,
                        &proto,
                        String::new(),
                        String::new(),
                    );
                    // Videos are large; they download when played, not when a chat opens.
                    if matches!(row.view.kind.as_str(), "image" | "sticker") {
                        service.queue_media(row.view, proto).await;
                    }
                }
            }
        });
    }

    pub async fn download_media(&self, message: &Message, proto: wa::Message) -> Result<Vec<u8>> {
        self.archive.allow_chat(&message.chat).await?;
        // Every UI and MCP path to message media (open, save, previews,
        // stickers, transcripts) ends here or in the asset loader.
        ensure!(
            message.kind != "view_once" && !proto.is_view_once(),
            crate::content::VIEW_ONCE_LOCKED
        );
        if let Some(bytes) = self.stored_media(message).await? {
            return Ok(bytes);
        }
        let base = crate::content::media_message(&proto);
        // Documents are saved where the user chooses, never kept.
        if base.document_message.is_set() {
            return self.fetch_media(message, &base).await;
        }
        let key = match self
            .archive
            .message_source(&message.chat, &message.sender, &message.id)
            .await
        {
            Ok(source) => (source.chat, source.sender, message.id.clone()),
            Err(_) => (
                message.chat.clone(),
                message.sender.clone(),
                message.id.clone(),
            ),
        };
        let stored = async {
            // The chat may have been locked while this waited.
            self.archive.allow_chat(&message.chat).await?;
            self.stored_media(message).await
        };
        let fetch = async {
            let bytes = self.fetch_media(message, &base).await?;
            self.archive.put_media(message, bytes.clone()).await?;
            self.changed();
            Ok(bytes)
        };
        self.media_locks.run(key, stored, fetch).await
    }

    async fn stored_media(&self, message: &Message) -> Result<Option<Vec<u8>>> {
        self.archive
            .media(
                message.chat.clone(),
                message.sender.clone(),
                message.id.clone(),
            )
            .await
    }

    async fn fetch_media(&self, message: &Message, base: &wa::Message) -> Result<Vec<u8>> {
        let epoch = self.connection_epoch.load(Ordering::Acquire);
        let client = self.connected().await?;
        let downloadable =
            crate::content::downloadable(base).context("Message has no downloadable attachment")?;
        let bytes = match crate::media_recovery::download(&client, message, downloadable).await {
            Ok(bytes) => bytes,
            Err(error) => {
                // A connection lost meanwhile also times out, and is not the media's fault.
                if let Some(reason) = error.downcast_ref::<crate::media_retry::RecoveryError>()
                    && self.connection_epoch.load(Ordering::Acquire) == epoch
                    && let Ok(source) = self
                        .archive
                        .message_source(&message.chat, &message.sender, &message.id)
                        .await
                {
                    let key = (source.chat, source.sender, message.id.clone());
                    self.media_retry.failed(key, *reason, Instant::now());
                }
                return Err(error);
            }
        };
        if let Some(key) = self.media_retry_key(message).await {
            self.media_retry.recovered(&key);
        }
        Ok(bytes)
    }

    pub async fn save_attachment(
        &self,
        chat: String,
        sender: String,
        id: String,
        path: String,
    ) -> Result<()> {
        let proto = self
            .archive
            .raw_message(chat.clone(), sender.clone(), id.clone())
            .await?;
        let view = project_message(
            chat,
            sender,
            id,
            false,
            0,
            &proto,
            String::new(),
            "{}".into(),
        )
        .view;
        let base = crate::content::media_message(&proto);
        // Documents and media too large to keep stream straight into the file.
        let streamed = base.document_message.is_set()
            || crate::content::downloadable(&base)
                .and_then(|media| media.file_length())
                .is_some_and(|length| length > crate::media_recovery::KEEP_LIMIT);
        if streamed && !self.config.demo {
            self.archive.allow_chat(&view.chat).await?;
            ensure!(
                view.kind != "view_once" && !proto.is_view_once(),
                crate::content::VIEW_ONCE_LOCKED
            );
            // A document kept by an earlier version is still served from SQLite.
            if let Some(bytes) = self
                .archive
                .media(view.chat.clone(), view.sender.clone(), view.id.clone())
                .await?
            {
                tokio::fs::write(path, bytes).await?;
                return Ok(());
            }
            let client = self.connected().await?;
            let media = crate::content::downloadable(&base)
                .context("Message has no downloadable attachment")?;
            return crate::media_recovery::download_to_file(
                &client,
                &view,
                media,
                Path::new(&path),
            )
            .await;
        }
        drop(base);
        let bytes = self.download_media(&view, proto).await?;
        tokio::fs::write(path, bytes).await?;
        Ok(())
    }

    /// Saves the sound of a sticker with sound. It is fetched each time it is played
    /// and never replaces the sticker image kept for the message.
    pub async fn save_sticker_sound(
        &self,
        chat: String,
        sender: String,
        id: String,
        path: String,
    ) -> Result<()> {
        let proto = self
            .archive
            .raw_message(chat.clone(), sender.clone(), id.clone())
            .await?;
        let audio = crate::content::sticker_audio(&proto).context("This sticker has no sound")?;
        let view = Message {
            chat,
            sender,
            id,
            kind: "audio".into(),
            mime: audio.mimetype.clone(),
            ..Default::default()
        };
        let client = self.connected().await?;
        let bytes = crate::media_recovery::download(&client, &view, &audio).await?;
        tokio::fs::write(path, bytes).await?;
        Ok(())
    }

    pub async fn shutdown(&self) {
        self.stop_calls().await;
        self.stopping.store(true, Ordering::Relaxed);
        self.mcp_events_changed.notify_waiters();
        self.history_prefetch.wake();
        if let Some(client) = self.client.read().await.clone() {
            let report = client.shutdown().await;
            if let Err(error) = report.device {
                log::error!("Could not flush the WhatsApp session: {error}");
            }
        }
        self.restart.notify_one();
    }
}

impl Service {
    fn chat_locks_synced(&self) {
        if !self.logout_in_progress.load(Ordering::Acquire)
            && !self.chat_locks_ready.swap(true, Ordering::AcqRel)
        {
            self.history_prefetch.wake();
            self.mcp_events_changed.notify_waiters();
            self.changed();
        }
    }

    /// Asks WhatsApp about each address of a chat separately and reports the raw
    /// answers, to find where a name shown on phones comes from.
    pub(crate) async fn diagnose_contact(&self, chat: String) -> Result<serde_json::Value> {
        let client = self.connected().await?;
        let identities = self.archive.identities().await?;
        let mut report = Vec::new();
        for alias in identities.aliases(&chat) {
            let Ok(jid) = alias.parse::<whatsapp_rust::Jid>() else {
                continue;
            };
            let answer = match tokio::time::timeout(
                std::time::Duration::from_secs(20),
                client.contacts().get_user_info(std::slice::from_ref(&jid)),
            )
            .await
            {
                Ok(Ok(found)) => serde_json::json!(found
                    .iter()
                    .map(|(key, info)| serde_json::json!({
                        "key": key.to_string(),
                        "jid": info.jid.to_string(),
                        "pn": info.pn_jid.as_ref().map(ToString::to_string),
                        "lid": info.lid.as_ref().map(ToString::to_string),
                        "is_business": info.is_business,
                        "business_error": info.business_error.as_ref().map(|e| format!("{e:?}")),
                        "verified_name": info.verified_name.as_ref().map(|v| serde_json::json!({
                            "name": v.name,
                            "serial": v.serial,
                            "issuer": v.issuer,
                            "has_certificate": v.certificate.is_some(),
                        })),
                        "picture_id": info.picture_id,
                        "username": info.username.as_ref().map(ToString::to_string),
                        "status_error": info.status_error.as_ref().map(|e| format!("{e:?}")),
                    }))
                    .collect::<Vec<_>>()),
                Ok(Err(error)) => serde_json::json!({ "error": error.to_string() }),
                Err(_) => serde_json::json!({ "error": "timed out" }),
            };
            report.push(serde_json::json!({ "address": alias, "answer": answer }));
        }
        Ok(serde_json::json!({ "chat": chat, "addresses": report }))
    }
}

/// The conversation a message belongs to, and whether it is a group. A
/// broadcast list is private to its owner: like WhatsApp, recipients see its
/// messages in their own chat with the owner, not in an unnamed list chat.
fn conversation(source: &whatsapp_rust::types::message::MessageSource) -> (String, bool) {
    match &source.broadcast_list_owner {
        Some(owner) if !source.is_from_me => (owner.to_non_ad().to_string(), false),
        _ => (source.chat.to_string(), source.is_group),
    }
}

/// The name a private chat is known by: the sender's push name, or the verified
/// name a business attaches to its messages when it sets no push name.
fn chat_name(info: &whatsapp_rust::types::message::MessageInfo, group: bool) -> String {
    if group || info.source.is_from_me {
        return String::new();
    }
    let push = info.push_name.trim();
    if !push.is_empty() {
        return push.to_owned();
    }
    info.verified_name
        .as_ref()
        .and_then(|v| v.name.as_deref())
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn project_inbound(batch: &[InboundMessage]) -> Vec<StoredMessage> {
    batch
        .iter()
        .map(|m| {
            let info = &m.info;
            let (chat, group) = conversation(&info.source);
            let name = chat_name(info, group);
            project_message(
                chat,
                info.source.sender.to_string(),
                info.id.to_string(),
                info.source.is_from_me,
                info.timestamp.timestamp(),
                &m.message,
                name,
                serde_json::to_string(info).unwrap_or_default(),
            )
        })
        .collect()
}

impl Service {
    fn is_fresh_incoming(&self, info: &whatsapp_rust::types::message::MessageInfo) -> bool {
        use whatsapp_rust::wacore_binary::JidExt;
        let timestamp = info.timestamp.timestamp();
        let now = now();
        !info.source.is_from_me
            && !info.is_offline
            && info.unavailable_request_id.is_none()
            && timestamp >= self.connected_at.load(Ordering::Acquire) as i64
            && (now - 120..=now + 30).contains(&timestamp)
            && !info.source.chat.is_status_broadcast()
    }

    async fn store_inbound(&self, batch: &[InboundMessage]) -> Result<()> {
        let mut rows = project_inbound(batch);
        if self.mcp_enabled().await {
            for (row, inbound) in rows.iter_mut().zip(batch) {
                row.publish_incoming = self.is_fresh_incoming(&inbound.info);
            }
        }
        if self.archive.store_message_batch(rows, true).await? {
            self.mcp_events_changed.notify_waiters();
        }
        for inbound in batch {
            if !inbound.info.source.is_group && self.is_fresh_incoming(&inbound.info) {
                self.presence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .received(&inbound.info.source.sender);
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Persistence {
    archive: Archive,
    revision: tokio::sync::watch::Sender<u64>,
    service: Weak<Service>,
}

#[async_trait::async_trait]
impl InboundDurabilityHook for Persistence {
    async fn on_messages(&self, _client: Arc<Client>, batch: &[InboundMessage]) -> Result<()> {
        if let Some(service) = self.service.upgrade() {
            service.store_inbound(batch).await?;
        } else {
            self.archive
                .store_messages(project_inbound(batch), true)
                .await?;
        }
        self.revision.send_modify(|v| *v = v.wrapping_add(1));
        Ok(())
    }

    async fn on_app_state_recovery(
        &self,
        client: &Client,
        collection: WAPatchName,
        mutations: &[Mutation],
    ) -> Result<()> {
        if collection != WAPatchName::RegularLow {
            return Ok(());
        }
        let Some(service) = self.service.upgrade() else {
            return Ok(());
        };
        let current = service.client.read().await;
        if !current
            .as_deref()
            .is_some_and(|active| std::ptr::eq(active, client))
            || service.logout_in_progress.load(Ordering::Acquire)
        {
            return Ok(());
        }
        service.apply_recovered_chat_locks(mutations).await?;
        drop(current);
        tokio::spawn(async move { service.flush_sticker_sync().await });
        Ok(())
    }
}

impl Service {
    async fn apply_recovered_chat_locks(&self, mutations: &[Mutation]) -> Result<()> {
        let mut locks = Vec::new();
        for mutation in mutations {
            if mutation.index.first().is_none_or(|kind| kind != "lock") {
                continue;
            }
            let jid = mutation
                .index
                .get(1)
                .and_then(|value| value.parse::<whatsapp_rust::Jid>().ok())
                .context("Recovered chat lock has no valid JID")?;
            let action = mutation
                .action_value
                .as_ref()
                .context("Recovered chat lock has no action")?;
            let locked = action
                .lock_chat_action
                .as_option()
                .and_then(|lock| lock.locked)
                .context("Recovered chat lock has no explicit state")?;
            locks.push(ChatLock {
                jid: jid.to_string(),
                locked,
                changed_at: action
                    .timestamp
                    .context("Recovered chat lock has no timestamp")?,
            });
        }
        self.archive.store_chat_locks(locks).await?;
        self.chat_locks_synced();
        Ok(())
    }
}

#[async_trait::async_trait]
impl HistorySyncDurabilityHook for Persistence {
    async fn on_notification(
        &self,
        key: &HistorySyncKey,
        metadata: &HistorySyncMetadata<'_>,
        notification: &[u8],
    ) -> Result<()> {
        self.archive
            .capture(key, 0, notification.to_vec(), format!("{metadata:?}"))
            .await
    }
    async fn on_compressed_chunk(
        &self,
        key: &HistorySyncKey,
        metadata: &HistorySyncMetadata<'_>,
        compressed: &[u8],
    ) -> Result<()> {
        self.archive
            .capture(key, 1, compressed.to_vec(), format!("{metadata:?}"))
            .await?;
        let bytes = compressed.to_vec();
        let (history, chunk) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut decoded = Vec::new();
            flate2::read::ZlibDecoder::new(bytes.as_slice())
                .take(128 * 1024 * 1024 + 1)
                .read_to_end(&mut decoded)?;
            ensure!(
                decoded.len() <= 128 * 1024 * 1024,
                "History chunk exceeds 128 MiB"
            );
            let history = whatsapp_rust::waproto::codec::history_sync_decode(&decoded)?;
            Ok((history, blake3::hash(&bytes)))
        })
        .await??;
        let settled = ingest_history(&self.archive, &history).await?;
        self.archive.finish_history(key).await?;
        self.archive
            .history_response(
                metadata.peer_data_request_session_id,
                history.progress.or(metadata.progress),
            )
            .await?;
        if settled && let Some(service) = self.service.upgrade() {
            service.note_stored_chunk(chunk);
        }
        self.revision.send_modify(|v| *v = v.wrapping_add(1));
        Ok(())
    }
}

/// Messages stored per transaction. Larger batches store a chunk only slightly
/// faster, but keep a live message waiting for longer.
const HISTORY_BATCH: usize = 50;

/// Store a history chunk. Every step commits on its own and repeating any of
/// them changes nothing, so an interrupted chunk is simply stored again.
/// Returns false if a pair in it will only count once the library has learned
/// it, such as a known phone's new LID: storing the chunk again then lets its
/// edits and receipts find messages kept under the phone's earlier addresses.
pub(crate) async fn ingest_history(archive: &Archive, history: &wa::HistorySync) -> Result<bool> {
    let unlearned = archive.store_history_visibility(history).await?;
    let identities = archive.identities().await?;
    let settled = unlearned
        .iter()
        .all(|(lid, phone)| identities.follows_link(lid, phone));
    let chats: Vec<_> = history
        .conversations
        .iter()
        .filter(|chat| !identities.skips_archive(&chat.id))
        .collect();
    drop(identities);
    archive.store_history_chats(&chats).await?;
    let mut rows = Vec::new();
    for conversation in chats {
        for item in &conversation.messages {
            if let Some(info) = item.message.as_option()
                && let Some(key) = info.key.as_option()
            {
                let empty = wa::Message::default();
                let message = info.message.as_option().unwrap_or(&empty);
                let mut row = project_message(
                    conversation.id.clone(),
                    key.participant
                        .clone()
                        .or_else(|| info.participant.clone())
                        .unwrap_or_else(|| conversation.id.clone()),
                    key.id.clone().unwrap_or_default(),
                    key.from_me.unwrap_or(false),
                    info.message_timestamp.unwrap_or(0) as i64,
                    message,
                    String::new(),
                    serde_json::to_string(info)?,
                );
                if info.message.is_unset() && !row.view.is_call() {
                    continue;
                }
                if row.view.from_me {
                    row.view.status = crate::storage::history_status(info, &row.view.chat).into();
                }
                rows.push(row);
                if rows.len() == HISTORY_BATCH {
                    // Checks locks and aliases again: they may change meanwhile.
                    archive
                        .store_messages(std::mem::take(&mut rows), false)
                        .await?;
                }
            }
        }
    }
    if !rows.is_empty() {
        archive.store_messages(rows, false).await?;
    }
    archive
        .ingest_status_history(&history.status_v3_messages)
        .await?;
    archive.store_history_contacts(&history.pushnames).await?;
    if !history.call_log_records.is_empty() {
        let own = archive.own_jids().await?;
        for record in &history.call_log_records {
            archive.store_call(record, None, None, &own).await?;
        }
    }
    Ok(settled)
}

/// Encrypts a file into a temporary file and uploads it from there, so memory stays flat
/// whatever the file's size.
async fn upload_file(
    client: &Client,
    source: std::fs::File,
    media_type: whatsapp_rust::download::MediaType,
) -> Result<whatsapp_rust::upload::UploadResponse> {
    let (encrypted, info) = tokio::task::spawn_blocking(move || -> Result<_> {
        let source = std::io::BufReader::new(source);
        let mut writer = std::io::BufWriter::new(tempfile::tempfile()?);
        let info = whatsapp_rust::wacore::upload::encrypt_media_streaming(
            source,
            &mut writer,
            media_type,
        )?;
        let file = writer.into_inner().map_err(|error| error.into_error())?;
        let len = file.metadata()?.len();
        Ok((Encrypted { file, len }, info))
    })
    .await??;
    Ok(client.upload_stream(encrypted, info, media_type).await?)
}

struct Encrypted {
    file: std::fs::File,
    len: u64,
}

impl whatsapp_rust::wacore::upload::UploadSource for Encrypted {
    fn len(&self) -> u64 {
        self.len
    }
    fn reader_from(&self, offset: u64) -> std::io::Result<Box<dyn Read + Send>> {
        use std::io::Seek;
        let mut file = self.file.try_clone()?;
        file.seek(std::io::SeekFrom::Start(offset))?;
        Ok(Box::new(std::io::BufReader::new(file)))
    }
}

/// The message a media send shows as sending while it uploads: its kind, type, caption
/// and size, without a location yet. The upload's message replaces it when it is sent.
fn not_uploaded(kind: &str, mime: &str, caption: &str, name: &str, length: u64) -> wa::Message {
    let mut proto = wa::Message::default();
    let length = Some(length);
    match kind {
        "image" => {
            let mut m = wa::message::ImageMessage::default();
            m.mimetype = Some(mime.into());
            m.caption = Some(caption.into()).filter(|c: &String| !c.is_empty());
            m.file_length = length;
            proto.image_message = MessageField::some(m);
        }
        "video" => {
            let mut m = wa::message::VideoMessage::default();
            m.mimetype = Some(mime.into());
            m.caption = Some(caption.into()).filter(|c: &String| !c.is_empty());
            m.file_length = length;
            proto.video_message = MessageField::some(m);
        }
        "audio" => {
            let mut m = wa::message::AudioMessage::default();
            m.mimetype = Some(mime.into());
            m.ptt = Some(false);
            m.file_length = length;
            proto.audio_message = MessageField::some(m);
        }
        "sticker" => {
            let mut m = wa::message::StickerMessage::default();
            m.mimetype = Some(mime.into());
            m.file_length = length;
            proto.sticker_message = MessageField::some(m);
        }
        _ => {
            let mut m = wa::message::DocumentMessage::default();
            m.mimetype = Some(mime.into());
            m.caption = Some(caption.into()).filter(|c: &String| !c.is_empty());
            m.file_name = Some(name.into());
            m.file_length = length;
            proto.document_message = MessageField::some(m);
        }
    }
    proto
}
