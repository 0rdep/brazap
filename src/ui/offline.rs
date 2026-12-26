//! One desktop profile owns this database. The network worker is its only
//! writer. A snapshot from the service authorizes both the session and chats.
use super::*;
use anyhow::{Context, ensure};
use diesel::{
    connection::SimpleConnection,
    prelude::*,
    sql_types::{BigInt, Binary, Nullable, Text},
};
use std::path::Path;

const FAILED: &str = "Could not send this item. Check the conversation before retrying.";
const STORAGE: &str = "Could not save the offline queue. Check the available disk space.";

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(super) struct Job {
    pub op: String,
    pub name: String,
    pub arguments: Value,
    pub preview: Option<Message>,
    // A document or large video is streamed from the original, never archived.
    source_hash: Option<String>,
}

impl Job {
    fn new(op: String, name: &str, arguments: Value, preview: Option<Message>) -> Self {
        Self {
            op,
            name: name.into(),
            arguments,
            preview,
            source_hash: None,
        }
    }
    fn chat(&self) -> &str {
        self.arguments["chat"].as_str().unwrap_or_default()
    }
    fn action_key(&self) -> Option<String> {
        let id = match self.name.as_str() {
            "react_message" => &self.arguments["target"],
            "edit_message" => &self.arguments["id"],
            _ => return None,
        };
        Some(format!("{}:{id}", self.name))
    }
    fn failed(&self, reason: &str) -> Event {
        match self.name.as_str() {
            "react_message" => Event::Reacted(
                (
                    self.chat().into(),
                    self.arguments["target"]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                ),
                Err(reason.into()),
            ),
            "edit_message" => Event::Edited(self.preview.clone().unwrap(), Err(reason.into())),
            "start_album" => Event::Done(Err(reason.into())),
            _ => Event::Sent(self.op.clone(), Err(reason.into())),
        }
    }
}

#[derive(QueryableByName)]
struct Body {
    #[diesel(sql_type=Text)]
    data: String,
}
#[derive(QueryableByName)]
struct Item {
    #[diesel(sql_type=Text)]
    data: String,
    #[diesel(sql_type=BigInt)]
    started: i64,
}
#[derive(QueryableByName)]
struct FileBody {
    #[diesel(sql_type=Nullable<Binary>)]
    bytes: Option<Vec<u8>>,
}

pub(super) struct Queue {
    db: SqliteConnection,
    scope: Option<String>,
    cleared: bool,
    pub online: bool,
    pub connected: bool,
    pub active: HashSet<String>,
    pub pending: bool,
    list_hash: Option<blake3::Hash>,
    page_hash: Option<blake3::Hash>,
    network: bool,
    events: mpsc::Sender<Event>,
    wake: Arc<std::sync::Mutex<UiWake>>,
}

fn fingerprint(path: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut h)?;
    Ok(h.finalize().to_hex().to_string())
}

impl Queue {
    pub fn open(
        config: &Config,
        events: mpsc::Sender<Event>,
        wake: Arc<std::sync::Mutex<UiWake>>,
    ) -> Result<Self> {
        let path = config.data_dir.join("desktop-outbox.sqlite");
        let mut db =
            SqliteConnection::establish(path.to_str().context("Invalid profile directory")?)?;
        db.batch_execute("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS cache(chat TEXT PRIMARY KEY,data TEXT NOT NULL,seen INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS jobs(seq INTEGER PRIMARY KEY,scope TEXT NOT NULL,chat TEXT NOT NULL,op TEXT NOT NULL UNIQUE,
              data TEXT NOT NULL,bytes BLOB,action TEXT,started INTEGER NOT NULL DEFAULT 0,due INTEGER NOT NULL DEFAULT 0,attempts INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS job_order ON jobs(scope,chat,seq);")?;
        Ok(Self {
            db,
            scope: None,
            cleared: false,
            online: false,
            connected: false,
            active: Default::default(),
            pending: false,
            list_hash: None,
            page_hash: None,
            network: config.connect.is_some(),
            events,
            wake,
        })
    }

    fn emit(&self, event: Event) {
        emit(&self.events, &self.wake, event)
    }
    pub fn clear(&mut self) -> Result<()> {
        self.scope = None;
        self.online = false;
        self.connected = false;
        self.list_hash = None;
        self.page_hash = None;
        self.pending = false;
        self.db
            .batch_execute("DELETE FROM jobs; DELETE FROM cache;")?;
        self.cleared = true;
        self.emit(Event::Queued(Vec::new()));
        Ok(())
    }

    pub fn cached(&mut self, chat: Option<&str>) -> Result<Option<Snapshot>> {
        let Some(row) = diesel::sql_query("SELECT data FROM cache WHERE chat=''")
            .get_result::<Body>(&mut self.db)
            .optional()?
        else {
            return Ok(None);
        };
        let mut s: Snapshot = serde_json::from_str(&row.data)?;
        ensure!(s.delivery_scope.is_some(), "No session");
        self.scope = s.delivery_scope.clone();
        if let Some(chat) = chat
            && let Some(found) = s.chats.iter().find(|c| c.matches_jid(chat))
        {
            s.selected_chat = Some(found.jid.clone());
            s.current_chat = Some(found.clone());
            if let Some(row) = diesel::sql_query("SELECT data FROM cache WHERE chat=?")
                .bind::<Text, _>(&found.jid)
                .get_result::<Body>(&mut self.db)
                .optional()?
            {
                s.messages = serde_json::from_str(&row.data)?;
            }
        }
        s.offline = true;
        Ok(Some(s))
    }

    /// The saved list as stored, without opening it: the server decides what is shown.
    pub fn saved_list(&mut self) -> Result<Option<String>> {
        let row = diesel::sql_query("SELECT data FROM cache WHERE chat=''")
            .get_result::<Body>(&mut self.db)
            .optional()?;
        Ok(row.map(|row| row.data))
    }

    pub fn observe(&mut self, s: &Snapshot) -> Result<()> {
        self.online = true;
        self.connected = s.connection.phase == Phase::Connected;
        let Some(scope) = s.delivery_scope.as_deref() else {
            self.connected = false;
            if !s.connection.initial_sync && !self.cleared {
                self.clear()?;
            }
            return Ok(());
        };
        self.cleared = false;
        let changed = self.scope.as_deref() != Some(scope);
        if changed {
            self.db.transaction::<_, anyhow::Error, _>(|db| {
                diesel::sql_query("DELETE FROM jobs WHERE scope<>?")
                    .bind::<Text, _>(scope)
                    .execute(db)?;
                if let Some(row) = diesel::sql_query("SELECT data FROM cache WHERE chat=''")
                    .get_result::<Body>(db)
                    .optional()?
                    // An unreadable list is replaced too, or the queue would stay off.
                    && serde_json::from_str::<Snapshot>(&row.data)
                        .ok()
                        .and_then(|saved| saved.delivery_scope)
                        .as_deref()
                        != Some(scope)
                {
                    db.batch_execute("DELETE FROM cache;")?;
                }
                Ok(())
            })?;
            self.scope = Some(scope.into());
            self.list_hash = None;
            self.page_hash = None;
        }
        let mut removed = 0;
        if self.network || self.pending || changed {
            // No QR, device keys, calling state, statuses or attachment bytes.
            let chats = serde_json::to_string(&s.chats)?;
            let hash = blake3::hash(chats.as_bytes());
            if self.list_hash != Some(hash) {
                let ids =
                    serde_json::to_string(&s.chats.iter().map(|c| &c.jid).collect::<Vec<_>>())?;
                let metadata = Snapshot {
                    connection: crate::model::Connection {
                        phase: Phase::Reconnecting,
                        has_session: true,
                        ..Default::default()
                    },
                    delivery_scope: Some(scope.into()),
                    chats: s.chats.clone(),
                    region: s.region.clone(),
                    settings: crate::settings::Settings {
                        appearance: s.settings.appearance.clone(),
                        update_channel: s.settings.update_channel,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                self.db.transaction::<_,anyhow::Error,_>(|db|{
                    // Remove access to hidden conversations before the new list is visible.
                    diesel::sql_query("DELETE FROM cache WHERE chat<>'' AND chat NOT IN (SELECT value FROM json_each(?))").bind::<Text,_>(&ids).execute(db)?;
                    removed=diesel::sql_query("DELETE FROM jobs WHERE chat NOT IN (SELECT value FROM json_each(?))").bind::<Text,_>(&ids).execute(db)?;
                    if self.network{save_cache(db,"",&serde_json::to_string(&metadata)?)?;}
                    Ok(())
                })?;
                self.list_hash = Some(hash);
            }
            if self.network
                && let Some(chat) = s.selected_chat.as_deref()
                && s.current_chat.is_some()
            {
                let page = serde_json::to_string(
                    &s.messages
                        .iter()
                        .filter(|m| m.view_once.is_empty() && m.deleted_at.is_none())
                        .collect::<Vec<_>>(),
                )?;
                let hash = blake3::hash(format!("{chat}{page}").as_bytes());
                if self.page_hash != Some(hash) {
                    save_cache(&mut self.db, chat, &page)?;
                    self.db.batch_execute("DELETE FROM cache WHERE chat IN (SELECT chat FROM cache WHERE chat<>'' ORDER BY seen DESC LIMIT -1 OFFSET 48)")?;
                    self.page_hash = Some(hash);
                }
            }
        }
        if changed || removed > 0 {
            self.report()?;
        }
        Ok(())
    }

    pub fn report(&mut self) -> Result<()> {
        let Some(scope) = &self.scope else {
            return Ok(());
        };
        let rows = diesel::sql_query("SELECT data,started FROM jobs WHERE scope=? ORDER BY seq")
            .bind::<Text, _>(scope)
            .load::<Item>(&mut self.db)?;
        let mut list = Vec::new();
        for row in rows {
            let job: Job = serde_json::from_str(&row.data)?;
            let can_change = row.started == 0 && job.arguments["album"].is_null();
            list.push((job, can_change));
        }
        self.pending = !list.is_empty();
        self.emit(Event::Queued(list));
        Ok(())
    }

    fn insert(&mut self, scope: &str, mut job: Job) -> Result<()> {
        ensure!(self.scope.as_deref() == Some(scope), "Account changed");
        let mut bytes = None;
        if let Some(source) = job.arguments["path"].as_str() {
            let path = Path::new(source);
            let size = std::fs::metadata(path)?.len();
            if job.arguments["kind"] != "file" && size <= crate::media_recovery::KEEP_LIMIT {
                ensure!(
                    job.arguments["view_once"] != true,
                    "View-once media must be sent live"
                );
                bytes = Some(std::fs::read(path)?);
                job.arguments["path"] = json!(
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .context("Missing filename")?
                );
            } else {
                job.source_hash = Some(fingerprint(path)?);
            }
        }
        self.db.transaction::<_, anyhow::Error, _>(|db| {
            let action = job.action_key();
            if let Some(key) = &action {
                diesel::sql_query(
                    "DELETE FROM jobs WHERE scope=? AND chat=? AND action=? AND started=0",
                )
                .bind::<Text, _>(scope)
                .bind::<Text, _>(job.chat())
                .bind::<Text, _>(key)
                .execute(db)?;
            }
            diesel::sql_query(
                "INSERT INTO jobs(scope,chat,op,data,bytes,action) VALUES(?,?,?,?,?,?)",
            )
            .bind::<Text, _>(scope)
            .bind::<Text, _>(job.chat())
            .bind::<Text, _>(&job.op)
            .bind::<Text, _>(serde_json::to_string(&job)?)
            .bind::<Nullable<Binary>, _>(bytes)
            .bind::<Nullable<Text>, _>(action)
            .execute(db)?;
            Ok(())
        })
    }

    fn push(&mut self, scope: &str, job: Job) {
        let result = tokio::task::block_in_place(|| self.insert(scope, job.clone()));
        if let Err(e) = result {
            log::warn!("Queue write: {e:#}");
            self.emit(job.failed(STORAGE));
        } else if job.name == "send_attachment"
            && let Some(message) = job.preview
        {
            self.emit(Event::Sent(job.op, Ok(message)));
        }
    }

    pub async fn accept(&mut self, scope: String, command: Command) -> Result<()> {
        match command {
            Command::Send(m, reply, retry) => {
                let mut args = json!({"chat":m.chat,"text":m.text,"reply_to":reply,"message_id":m.id,"timestamp":m.timestamp,"mentions":m.mentions.iter().map(|m|&m.jid).collect::<Vec<_>>(),"mention_everyone":m.mentions_everyone});
                if retry {
                    args["retry_attempt"] = json!(uuid::Uuid::new_v4().to_string());
                }
                self.push(
                    &scope,
                    Job::new(m.id.clone(), "send_message", args, Some(m)),
                );
            }
            Command::React(chat, target, emoji) => self.push(
                &scope,
                Job::new(
                    crate::outbox::new_id(),
                    "react_message",
                    json!({"chat":chat,"target":target,"emoji":emoji}),
                    None,
                ),
            ),
            Command::Edit(original, text) => self.push(
                &scope,
                Job::new(
                    crate::outbox::new_id(),
                    "edit_message",
                    json!({"chat":original.chat,"id":original.id,"text":text}),
                    Some(original),
                ),
            ),
            Command::SendSticker(chat, hash, id, reply) => {
                let preview = Message {
                    chat: chat.clone(),
                    id: id.clone(),
                    sender: "self".into(),
                    from_me: true,
                    kind: "sticker".into(),
                    status: "sending".into(),
                    timestamp: crate::model::now(),
                    sticker_hash: Some(hash.clone()),
                    ..Default::default()
                };
                self.push(
                    &scope,
                    Job::new(
                        id.clone(),
                        "send_sticker",
                        json!({"chat":chat,"hash":hash,"message_id":id,"reply_to":reply}),
                        Some(preview),
                    ),
                );
            }
            Command::SendAttachments(chat, album, timestamp, uploads) => {
                if let Some(id) = album.as_ref() {
                    let videos = uploads
                        .iter()
                        .filter(|u| u.album && u.kind == "video")
                        .count();
                    let images = uploads.iter().filter(|u| u.album).count() - videos;
                    self.push(&scope,Job::new(id.clone(),"start_album",json!({"chat":chat,"images":images,"videos":videos,"identity":{"message_id":id,"timestamp":timestamp}}),None));
                }
                for u in uploads {
                    let args = json!({"chat":chat,"path":u.path,"kind":u.kind,"caption":u.caption,"view_once":u.view_once,"mentions":u.mentions,"mention_everyone":u.mention_everyone,"album":album.as_ref().filter(|_|u.album),"reply_to":u.reply,"identity":{"message_id":u.id,"timestamp":timestamp}});
                    self.push(
                        &scope,
                        Job::new(u.id, "send_attachment", args, Some(u.preview)),
                    );
                }
            }
            Command::SendVoice(m, reply, source) => {
                let note = match source {
                    recording::VoiceSource::Ready(note) => note,
                    recording::VoiceSource::Capture(capture) => {
                        match tokio::task::block_in_place(|| capture.finished()) {
                            Ok(note) => note,
                            Err(e) => {
                                self.emit(Event::Sent(m.id, Err(e.to_string())));
                                return Ok(());
                            }
                        }
                    }
                };
                let args = json!({"chat":m.chat,"path":note.path.to_string_lossy(),"duration_seconds":note.duration_seconds,"waveform":note.waveform,"reply_to":reply.as_ref().map(Message::cursor),"identity":{"message_id":m.id,"timestamp":m.timestamp}});
                let job = Job::new(m.id.clone(), "send_voice", args, Some(m.clone()));
                if let Err(e) = tokio::task::block_in_place(|| self.insert(&scope, job)) {
                    self.emit(Event::VoiceFailed(m, e.to_string(), note, reply));
                }
            }
            _ => anyhow::bail!("Unsupported queued operation"),
        }
        self.report()
    }

    pub fn revise(&mut self, id: String, text: Option<String>) -> Result<()> {
        let scope = self.scope.as_deref().context("Missing session")?;
        let row = diesel::sql_query("SELECT data FROM jobs WHERE scope=? AND op=? AND started=0")
            .bind::<Text, _>(scope)
            .bind::<Text, _>(&id)
            .get_result::<Body>(&mut self.db)?;
        let mut job: Job = serde_json::from_str(&row.data)?;
        ensure!(job.arguments["album"].is_null(), "Cannot change an album");
        if let Some(text) = text {
            ensure!(
                job.name == "send_message" && !text.trim().is_empty() && text.len() <= 65536,
                "Invalid message"
            );
            let m = job.preview.as_mut().context("No draft")?;
            m.text = text.clone();
            m.mentions.clear();
            m.mentions_everyone = false;
            job.arguments["text"] = json!(text);
            job.arguments["mentions"] = json!([]);
            job.arguments["mention_everyone"] = json!(false);
            diesel::sql_query("UPDATE jobs SET data=? WHERE op=? AND started=0")
                .bind::<Text, _>(serde_json::to_string(&job)?)
                .bind::<Text, _>(id)
                .execute(&mut self.db)?;
        } else {
            diesel::sql_query("DELETE FROM jobs WHERE op=? AND started=0")
                .bind::<Text, _>(&id)
                .execute(&mut self.db)?;
            self.emit(Event::Cancelled(id));
        }
        self.report()
    }

    /// Failed attempts postponed these jobs while the server was away. The
    /// operation identity still prevents a second send.
    pub fn resume(&mut self) -> Result<()> {
        if self.pending
            && let Some(scope) = &self.scope
        {
            diesel::sql_query("UPDATE jobs SET due=0 WHERE scope=? AND attempts>0 AND due>0")
                .bind::<Text, _>(scope)
                .execute(&mut self.db)?;
        }
        Ok(())
    }

    pub fn start(
        &mut self,
        remote: &ipc::Remote,
        tasks: &mut tokio::task::JoinSet<(String, Job, Outcome)>,
    ) -> Result<()> {
        if !self.pending || !self.connected || !self.online || tasks.len() >= 3 {
            return Ok(());
        }
        let Some(scope) = self.scope.clone() else {
            return Ok(());
        };
        let rows=diesel::sql_query("SELECT data,started FROM jobs j WHERE scope=? AND due<=? AND NOT EXISTS (SELECT 1 FROM jobs p WHERE p.chat=j.chat AND p.seq<j.seq) ORDER BY seq LIMIT 4")
            .bind::<Text,_>(&scope).bind::<BigInt,_>(crate::model::now()).load::<Item>(&mut self.db)?;
        let mut changed = false;
        for row in rows {
            if tasks.len() >= 3 {
                break;
            }
            let job: Job = serde_json::from_str(&row.data)?;
            if self.active.contains(job.chat()) {
                continue;
            }
            let bytes = diesel::sql_query("SELECT bytes FROM jobs WHERE op=?")
                .bind::<Text, _>(&job.op)
                .get_result::<FileBody>(&mut self.db)?
                .bytes;
            diesel::sql_query("UPDATE jobs SET started=1 WHERE op=?")
                .bind::<Text, _>(&job.op)
                .execute(&mut self.db)?;
            self.active.insert(job.chat().into());
            let scope = scope.clone();
            let remote = remote.clone();
            changed |= row.started == 0;
            tasks.spawn(async move {
                let outcome = deliver(&remote, &scope, &job, bytes, row.started != 0).await;
                (scope, job, outcome)
            });
        }
        if changed {
            self.report()?;
        }
        Ok(())
    }

    pub fn finish(&mut self, scope: String, job: Job, outcome: Outcome) -> Result<()> {
        self.active.remove(job.chat());
        if self.scope.as_ref() != Some(&scope) {
            return Ok(());
        }
        if let Outcome::Wait = outcome {
            diesel::sql_query(
                "UPDATE jobs SET due=?+min(30,1<<min(attempts,5)), attempts=attempts+1 WHERE op=?",
            )
            .bind::<BigInt, _>(crate::model::now())
            .bind::<Text, _>(&job.op)
            .execute(&mut self.db)?;
            return Ok(());
        }
        let removed = diesel::sql_query("DELETE FROM jobs WHERE op=?")
            .bind::<Text, _>(&job.op)
            .execute(&mut self.db)?;
        if removed == 0 {
            return Ok(());
        }
        match outcome {
            Outcome::Failure(reason) => self.emit(job.failed(reason)),
            Outcome::Done(message) => match job.name.as_str() {
                "react_message" => self.emit(Event::Reacted(
                    (
                        job.chat().into(),
                        job.arguments["target"]["id"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                    ),
                    Ok(()),
                )),
                "edit_message" => {
                    if let (Some(original), Some(m)) = (job.preview, message) {
                        self.emit(Event::Edited(original, Ok(*m)))
                    }
                }
                _ => {
                    if let Some(m) = message {
                        self.emit(Event::Sent(job.op, Ok(*m)))
                    }
                }
            },
            Outcome::Wait => unreachable!(),
        }
        self.report()
    }
}

fn save_cache(db: &mut SqliteConnection, key: &str, data: &str) -> Result<()> {
    diesel::sql_query("INSERT OR REPLACE INTO cache(chat,data,seen) VALUES(?,?,?)")
        .bind::<Text, _>(key)
        .bind::<Text, _>(data)
        .bind::<BigInt, _>(crate::model::now())
        .execute(db)?;
    Ok(())
}

pub(super) enum Outcome {
    Wait,
    Done(Option<Box<Message>>),
    Failure(&'static str),
}

async fn deliver(
    remote: &ipc::Remote,
    scope: &str,
    job: &Job,
    bytes: Option<Vec<u8>>,
    retry: bool,
) -> Outcome {
    // A lost response must not require a second upload or even the original
    // document if the server already recorded the send.
    if retry && job.arguments["path"].is_string() {
        let probe = json!({"scope":scope,"op":job.op,"chat":job.chat()});
        match remote.request("brazap/delivery_status", probe).await {
            Ok(value) if value["state"] == "done" => {
                return Outcome::Done(serde_json::from_value(value["message"].clone()).ok());
            }
            Ok(value) if value["state"] == "failed" => return Outcome::Failure(FAILED),
            Ok(value) if value["state"] == "upload" => {}
            Err(e) if e.is::<ipc::RemoteRejection>() => return Outcome::Failure(FAILED),
            _ => return Outcome::Wait,
        }
    }
    let mut args = job.arguments.clone();
    let temp = if let Some(bytes) = bytes {
        let Some(name) = args["path"].as_str() else {
            return Outcome::Failure(STORAGE);
        };
        let Ok(dir) = tempfile::tempdir() else {
            return Outcome::Failure(STORAGE);
        };
        let Some(name) = Path::new(name).file_name() else {
            return Outcome::Failure(STORAGE);
        };
        let path = dir.path().join(name);
        if tokio::fs::write(&path, bytes).await.is_err() {
            return Outcome::Failure(STORAGE);
        }
        args["path"] = json!(path);
        Some(dir)
    } else {
        None
    };
    if let Some(hash) = &job.source_hash {
        let path = Path::new(args["path"].as_str().unwrap_or_default());
        if tokio::task::block_in_place(|| fingerprint(path))
            .ok()
            .as_ref()
            != Some(hash)
        {
            return Outcome::Failure("The attachment changed or is missing. Choose it again.");
        }
    }
    let request = json!({"scope":scope,"op":job.op,"name":job.name,"arguments":args});
    let result = remote
        .request_wait(
            "brazap/deliver",
            request,
            if args["path"].is_null() {
                Some(Duration::from_secs(120))
            } else {
                None
            },
        )
        .await;
    drop(temp);
    match result {
        Ok(value) if value["state"] == "done" => {
            Outcome::Done(serde_json::from_value(value["message"].clone()).ok())
        }
        Ok(value) if value["state"] == "waiting" => Outcome::Wait,
        Err(e) if !e.is::<ipc::RemoteRejection>() => {
            log::debug!("Waiting for delivery response: {e:#}");
            Outcome::Wait
        }
        _ => Outcome::Failure(FAILED),
    }
}

impl State {
    pub(super) fn can_compose(&self) -> bool {
        self.authenticated
            && (self.snapshot.delivery_scope.is_some()
                || (!self.offline && self.snapshot.connection.phase == Phase::Connected))
    }
    pub(super) fn dispatch(&self, command: Command) -> Result<()> {
        let live_only = match &command {
            Command::SendAttachments(_, _, _, uploads) => uploads.iter().any(|item| item.view_once),
            Command::SendVoice(m, ..) => m.kind == "view_once",
            _ => false,
        };
        if live_only {
            ensure!(
                !self.offline && self.snapshot.connection.phase == Phase::Connected,
                "View-once media requires a connection"
            );
        }
        let command = if let Some(scope) = &self.snapshot.delivery_scope
            && !live_only
        {
            Command::Durable(scope.clone(), Box::new(command))
        } else {
            command
        };
        self.tx
            .send(command)
            .map_err(|_| anyhow::anyhow!("The local service stopped"))
    }
    pub(super) fn clear_delivery_state(&mut self) {
        self.cancel_recording();
        self.cancel_attachments();
        self.pending_sends.clear();
        self.pending_reactions.clear();
        self.queued.clear();
        self.queued_reactions.clear();
        self.queued_edits.clear();
        self.pending_voices.clear();
        self.pending_attachments.clear();
        self.sending_attachments.clear();
        self.drafts.clear();
        self.draft.clear();
        self.draft_mentions.clear();
        self.editing = None;
        self.reply = None;
        self.clear_timeline();
    }

    pub(super) fn queued(&mut self, jobs: Vec<(Job, bool)>) {
        let mut next = HashMap::new();
        self.queued_reactions.clear();
        self.queued_edits.clear();
        for (job, editable) in jobs {
            if job.name == "start_album" {
                continue;
            }
            next.insert(job.op.clone(), editable);
            match job.name.as_str() {
                "react_message" => {
                    self.queued_reactions.insert((
                        job.chat().to_owned(),
                        job.arguments["target"]["id"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    ));
                    self.pending_reactions.insert(
                        (
                            job.chat().to_string(),
                            job.arguments["target"]["id"]
                                .as_str()
                                .unwrap_or_default()
                                .into(),
                        ),
                        (
                            job.arguments["emoji"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                            Instant::now(),
                        ),
                    );
                }
                "edit_message" => {
                    if let Some(m) = &job.preview
                        && let Some(text) = job.arguments["text"].as_str()
                    {
                        self.queued_edits
                            .insert((m.chat.clone(), m.id.clone()), text.to_owned());
                    }
                }
                _ => {
                    if let Some(message) = job.preview {
                        let reply = serde_json::from_value(job.arguments["reply_to"].clone()).ok();
                        self.pending_sends.insert(job.op, (message, reply));
                    }
                }
            }
        }
        for id in self.queued.keys() {
            if !next.contains_key(id)
                && self
                    .pending_sends
                    .get(id)
                    .is_some_and(|(m, _)| m.status == "sending")
            {
                self.pending_sends.remove(id);
            }
        }
        self.queued = next;
        let changed = self
            .timeline
            .iter()
            .filter(|m| {
                if self.queued_reactions.is_empty() && self.queued_edits.is_empty() {
                    return false;
                }
                let key = (m.chat.clone(), m.id.clone());
                self.queued_edits.contains_key(&key) || self.queued_reactions.contains(&key)
            })
            .cloned()
            .collect();
        self.merge_messages(changed);
    }
}
