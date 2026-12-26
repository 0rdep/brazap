use std::sync::Arc;

use anyhow::{Context, Result};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Binary, Text},
};
use whatsapp_rust::waproto::buffa::Message as ProtoMessage;
use whatsapp_rust::{
    prelude::{MessageExt, SqliteStore, wa},
    store::error::StoreError,
};

use crate::model::{Chat, Message, now};

const CHAT_SCHEMA: &str = include_str!("../migrations/004_chat_controls.sql");
const SCHEMA: &str = include_str!("../migrations/001_archive.sql");
const MESSAGE_SCHEMA: &str = include_str!("../migrations/003_messages.sql");
const VIEW_SCHEMA: &str = include_str!("../migrations/002_views.sql");
const ACTION_SCHEMA: &str = include_str!("../migrations/005_message_actions.sql");
const NOTIFICATION_SCHEMA: &str = include_str!("../migrations/006_notifications.sql");
pub(crate) const MESSAGE_SELECT: &str = include_str!("../queries/messages.sql");

#[derive(Clone)]
pub struct Archive {
    pub(crate) database: whatsapp_rust::store::SqliteDatabase,
    pub backend: Arc<SqliteStore>,
    pub account: i32,
    pub(crate) identity_cache: Arc<crate::identity_cache::IdentityCache>,
}

#[derive(Clone)]
pub struct StoredMessage {
    pub view: Message,
    pub encoded: Vec<u8>,
    pub name: String,
    pub metadata: String,
    pub(crate) publish_incoming: bool,
}

#[derive(QueryableByName)]
pub(crate) struct MessageRow {
    #[diesel(sql_type = Text)]
    pub payload: String,
    #[diesel(sql_type = diesel::sql_types::Nullable<BigInt>)]
    pub deleted_at: Option<i64>,
    #[diesel(sql_type = BigInt)]
    pub retain_deleted: i64,
    #[diesel(sql_type = Text)]
    pub status: String,
    #[diesel(sql_type = BigInt)]
    pub has_media: i64,
    #[diesel(sql_type = Text)]
    pub sender_name: String,
    #[diesel(sql_type = Text)]
    pub sender_phone: String,
    #[diesel(sql_type = BigInt)]
    pub sender_photo_version: i64,
    #[diesel(sql_type = Text)]
    pub reactions: String,
    #[diesel(sql_type = diesel::sql_types::Nullable<Text>)]
    pub transcript: Option<String>,
    #[diesel(sql_type = diesel::sql_types::Nullable<Text>)]
    pub edit: Option<String>,
}

#[derive(QueryableByName)]
pub(crate) struct CountRow {
    #[diesel(sql_type=BigInt)]
    pub(crate) count: i64,
}

#[derive(QueryableByName)]
pub struct BytesRow {
    #[diesel(sql_type = Binary)]
    pub data: Vec<u8>,
}

#[derive(QueryableByName)]
struct MediaRow {
    #[diesel(sql_type = diesel::sql_types::Nullable<Binary>)]
    data: Option<Vec<u8>>,
    #[diesel(sql_type = diesel::sql_types::Integer)]
    size: i32,
    #[diesel(sql_type = BigInt)]
    rowid: i64,
    #[diesel(sql_type = BigInt)]
    accessed_at: i64,
}

// Read directly into the caller's buffer instead of materializing the entire
// BLOB twice (SQLite's result column and Diesel's Vec). The rowid is valid
// only within the same SharedSqlite::read snapshot as the lookup.
fn large_media_bytes(
    conn: &mut SqliteConnection,
    rowid: i64,
    size: i32,
) -> Result<Vec<u8>, StoreError> {
    use libsqlite3_sys as ffi;

    fn check(code: i32) -> Result<(), StoreError> {
        if code != ffi::SQLITE_OK {
            return Err(StoreError::Database(Box::new(ffi::Error::new(code))));
        }
        Ok(())
    }

    let mut bytes = vec![
        0u8;
        usize::try_from(size)
            .map_err(|_| StoreError::Validation("Invalid media size".into()))?
    ];
    // SAFETY: Neither handle escapes the callback. Open read-only, leave
    // Diesel's transaction untouched and close even if the read fails.
    unsafe {
        conn.with_raw_connection(|db| {
            let mut blob = std::ptr::null_mut();
            check(ffi::sqlite3_blob_open(
                db,
                c"main".as_ptr(),
                c"brazap_media".as_ptr(),
                c"data".as_ptr(),
                rowid,
                0,
                &mut blob,
            ))?;
            let rc = if ffi::sqlite3_blob_bytes(blob) == size {
                ffi::sqlite3_blob_read(blob, bytes.as_mut_ptr().cast(), size, 0)
            } else {
                ffi::SQLITE_MISMATCH
            };
            let close = ffi::sqlite3_blob_close(blob);
            check(rc)?;
            check(close)
        })?;
    }
    Ok(bytes)
}

#[derive(QueryableByName)]
pub struct RecoveryRow {
    #[diesel(sql_type = Text)]
    pub chat: String,
    #[diesel(sql_type = Text)]
    pub sender: String,
    #[diesel(sql_type = Text)]
    pub id: String,
    #[diesel(sql_type = Binary)]
    pub data: Vec<u8>,
}

pub(crate) fn db_error(error: diesel::result::Error) -> StoreError {
    StoreError::Database(Box::new(error))
}

/// Brazap's queries on the pool it shares with whatsapp-rust. Same permits,
/// connections and snapshot rules as `SqliteStore::shared`, but every call
/// first lets SQLite spill temporary data to disk.
pub(crate) struct Sql<'a>(&'a SqliteStore);

impl Sql<'_> {
    /// Write path: see `SharedSqlite::run`.
    pub(crate) async fn run<F, T>(&self, f: F) -> Result<T, StoreError>
    where
        F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.0
            .shared()
            .run(move |conn| {
                spill_to_disk(conn);
                f(conn)
            })
            .await
    }

    /// Read-only snapshot: see `SharedSqlite::read`.
    pub(crate) async fn read<F, T>(&self, f: F) -> Result<T, StoreError>
    where
        F: FnOnce(&mut diesel::SqliteConnection) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.0
            .shared()
            .read(move |conn| {
                spill_to_disk(conn);
                f(conn)
            })
            .await
    }
}

/// whatsapp-rust sets `temp_store = memory` on each pooled connection, after
/// any init hook, and reopens idle readers. In memory, SQLite never flushes a
/// sorter and keeps temp B-trees (GROUP BY, DISTINCT, materialized views,
/// index builds) and VACUUM's full copy of the database on the heap, so one
/// broad query can take as much RAM as the data it reads. Temporary files cap
/// that at a few MiB; they are deleted on close and results are unchanged.
/// The setting stays on the connection, so after the first call this pragma
/// returns without work. Best effort: SQLite refuses the change only while a
/// TEMP schema is open in a transaction, which Brazap never creates.
///
/// This cannot bound a sort whose rows carry large BLOBs: each spilled run
/// keeps its current row in memory while runs are merged. Queries must not
/// sort, group or materialize `encoded`, `data` or other bodies; sort keys
/// (rowids) first and read the bodies afterwards.
pub(crate) fn spill_to_disk(conn: &mut diesel::SqliteConnection) {
    use diesel::connection::SimpleConnection;
    if let Err(error) = conn.batch_execute("PRAGMA temp_store=FILE") {
        log::debug!("SQLite kept in-memory temporary storage: {error}");
    }
}

impl Archive {
    /// Run Brazap queries on the shared pool; see [`Sql`].
    pub(crate) fn sql(&self) -> Sql<'_> {
        Sql(&self.backend)
    }

    pub async fn open(path: &std::path::Path) -> Result<Self> {
        let database = whatsapp_rust::store::SqliteDatabase::open(
            path.to_str().context("Database path is not UTF-8")?,
            whatsapp_rust::store::SqliteDatabaseConfig {
                synchronous: whatsapp_rust::store::Synchronous::Full,
                // A selected conversation should not queue behind the full
                // sidebar refresh or history ingestion's identity lookups. The
                // library's own session and app-state reads share these slots, and
                // the start's replay and offline decryption kept the snapshot
                // waiting past its deadline with two.
                read_pool_size: 4,
                ..Default::default()
            }
            .with_connection_init(|conn| Ok(crate::identity_cache::name_connection(conn)?)),
        )
        .await?;
        let backend = Arc::new(database.store(1));
        use diesel::connection::SimpleConnection;
        backend
            .shared()
            .run(|conn| {
                // Migrations may build indexes or copy tables (see `Sql`).
                spill_to_disk(conn);
                conn.batch_execute(SCHEMA).map_err(db_error)?;
                conn.batch_execute(VIEW_SCHEMA).map_err(db_error)?;
                conn.batch_execute(MESSAGE_SCHEMA).map_err(db_error)?;
                conn.batch_execute(CHAT_SCHEMA).map_err(db_error)?;
                conn.batch_execute(ACTION_SCHEMA).map_err(db_error)?;
                conn.batch_execute(NOTIFICATION_SCHEMA).map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/007_deletions.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/008_history_requests.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/009_message_identity.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/010_saved_contacts.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/011_stickers.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/012_identity_links.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/013_chat_sync_policy.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/014_history_boundaries.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/015_live_calls.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/016_read_state.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/017_search_index.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/018_status_views.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/019_deleted_chats.sql"))
                    .map_err(db_error)?;
                // Messages archived in the last two minutes must not notify again
                // on a new launch. Account 1 (as below) keeps this an index range
                // of `brazap_messages_search_order`, not a scan of every message.
                conn.batch_execute("INSERT OR IGNORE INTO brazap_notification_deliveries(account,chat,sender,id) SELECT account,chat,sender,id FROM brazap_messages INDEXED BY brazap_messages_search_order WHERE account=1 AND timestamp>=CAST(strftime('%s','now') AS INTEGER)-120")
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/020_media_retention.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/021_transcripts.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/022_edits.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/023_call_timeline.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/024_avatar_refresh.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/025_business_names.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/026_group_hierarchy.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/027_channel_avatars.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/028_announcement_avatars.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/029_sticker_sounds.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/030_mcp_events.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/031_sticker_sync.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/032_hidden_stickers.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/033_delivery.sql")).map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/034_pending_sends.sql"))
                    .map_err(db_error)?;
                conn.batch_execute(include_str!("../migrations/035_identity_generation.sql"))
                    .map_err(db_error)?;
                crate::identity_cache::install(conn).map_err(db_error)?;
                crate::transcription::upgrade_schema(conn)
            })
            .await?;
        Ok(Self {
            database,
            backend,
            account: 1,
            identity_cache: Arc::default(),
        })
    }

    pub async fn store_messages(&self, rows: Vec<StoredMessage>, live: bool) -> Result<()> {
        self.store_message_batch(rows, live).await?;
        Ok(())
    }

    pub(crate) async fn store_message_batch(
        &self,
        rows: Vec<StoredMessage>,
        live: bool,
    ) -> Result<bool> {
        let account = self.account;
        let identities = self.identities().await?;
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| !identities.skips_archive(&row.view.chat))
            .map(|mut row| {
                // Kept, but nothing may tell that it arrived.
                row.publish_incoming &= !identities.is_locked(&row.view.chat);
                let aliases = identities.aliases_json(&row.view.chat);
                let senders = identities.aliases_json(&row.view.sender);
                (row, aliases, senders)
            })
            .collect();
        let published = self.sql().run(move |conn| {
            conn.transaction::<_, diesel::result::Error, _>(|conn| {
                let mut published = false;
                for (row,aliases,senders) in rows {
                    let mut m = row.view;
                    let fresh_outgoing=m.from_me && m.status=="sending" && row.metadata=="{}";
                    let deleted:CountRow=diesel::sql_query("SELECT (EXISTS(SELECT 1 FROM brazap_deleted_message_ids WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND sender IN (SELECT value FROM json_each(?)) AND id=?) OR (?=0 AND EXISTS(SELECT 1 FROM brazap_deleted_chats WHERE account=? AND jid IN (SELECT value FROM json_each(?)) AND (through_timestamp>? OR (?=0 AND through_timestamp=?))))) AS count")
                        .bind::<BigInt,_>(account as i64).bind::<Text,_>(&aliases).bind::<Text,_>(&senders).bind::<Text,_>(&m.id)
                        .bind::<BigInt,_>(i64::from(fresh_outgoing)).bind::<BigInt,_>(account as i64).bind::<Text,_>(&aliases)
                        .bind::<BigInt,_>(m.timestamp).bind::<BigInt,_>(i64::from(live)).bind::<BigInt,_>(m.timestamp).get_result(conn)?;
                    if deleted.count>0 {
                        if fresh_outgoing {
                            return Err(diesel::result::Error::QueryBuilderError(Box::new(std::io::Error::other("This message was deleted"))));
                        }
                        continue;
                    }
                    crate::stickers::index(conn, account as i64, &m, &row.encoded)?;
                    store_deletion(conn, account as i64, &m.chat, m.timestamp, &row.encoded)?;
                    let payload = message_payload(&m).map_err(|error| diesel::result::Error::SerializationError(Box::new(error)))?;
                    // Only live incoming messages are announced or counted as unread.
                    let incoming = live && !m.from_me;
                    let existed = incoming && diesel::sql_query("SELECT COUNT(*) AS count FROM brazap_messages WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND (? NOT LIKE '%@g.us' OR sender IN (SELECT value FROM json_each(?))) AND id=? AND json_extract(payload,'$.from_me')=?")
                        .bind::<BigInt,_>(account as i64).bind::<Text,_>(&aliases).bind::<Text,_>(&m.chat).bind::<Text,_>(&senders).bind::<Text,_>(&m.id).bind::<BigInt,_>(i64::from(m.from_me)).get_result::<CountRow>(conn)?.count > 0;
                    diesel::sql_query(
                        "INSERT INTO brazap_messages(account, chat, sender, id, timestamp, status, payload, encoded, metadata) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(account,chat,sender,id) DO UPDATE SET status=CASE WHEN (CASE excluded.status WHEN 'read' THEN 4 WHEN 'delivered' THEN 3 WHEN 'sent' THEN 2 ELSE 0 END)>(CASE brazap_messages.status WHEN 'read' THEN 4 WHEN 'delivered' THEN 3 WHEN 'sent' THEN 2 ELSE 0 END) THEN excluded.status ELSE brazap_messages.status END"
                    ).bind::<BigInt,_>(account as i64).bind::<Text,_>(&m.chat)
                        .bind::<Text,_>(&m.sender).bind::<Text,_>(&m.id).bind::<BigInt,_>(m.timestamp)
                        .bind::<Text,_>(&m.status).bind::<Text,_>(payload).bind::<Binary,_>(row.encoded)
                        .bind::<Text,_>(row.metadata).execute(conn)?;
                    if m.from_me {
                        apply_receipts(conn, account as i64, &aliases, &m.id)?;
                    }
                    crate::message_actions::store_reaction(conn, account as i64, &m)?;
                    crate::edits::store(conn, account as i64, &m, &aliases, &senders)?;
                    if m.kind == "view_once" {
                        forget_view_once_media(conn, account as i64, &aliases, &senders, &m.id)?;
                    }
                    if !m.visible() {continue;}
                    if row.publish_incoming && incoming && !existed {
                        crate::mcp_events::record(conn, account as i64, &m)?;
                        published = true;
                    }
                    // Search and the chat preview use the latest edit, if one arrived first.
                    crate::edits::overlay(conn, account as i64, &mut m, &aliases, &senders)?;
                    index_message(conn, account as i64, &m)?;
                    let unread = incoming && !existed && diesel::sql_query("SELECT (EXISTS(SELECT 1 FROM brazap_chat_reads WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND through_timestamp>?) OR EXISTS(SELECT 1 FROM brazap_read_messages WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND id=? AND (sender='' OR sender IN (SELECT value FROM json_each(?))))) AS count")
                        .bind::<BigInt,_>(account as i64).bind::<Text,_>(&aliases).bind::<BigInt,_>(m.timestamp).bind::<BigInt,_>(account as i64).bind::<Text,_>(&aliases).bind::<Text,_>(&m.id).bind::<Text,_>(&senders).get_result::<CountRow>(conn)?.count == 0;
                    let preview = m.preview();
                    diesel::sql_query(
                        "INSERT INTO brazap_chats(account,jid,name,preview,updated_at,unread) VALUES(?,?,?,?,?,?) ON CONFLICT(account,jid) DO UPDATE SET name=CASE WHEN excluded.name!='' THEN excluded.name ELSE brazap_chats.name END, preview=CASE WHEN excluded.updated_at>=brazap_chats.updated_at THEN excluded.preview ELSE brazap_chats.preview END, updated_at=MAX(brazap_chats.updated_at,excluded.updated_at), unread=brazap_chats.unread+excluded.unread"
                    ).bind::<BigInt,_>(account as i64).bind::<Text,_>(&m.chat).bind::<Text,_>(row.name)
                        .bind::<Text,_>(preview).bind::<BigInt,_>(m.timestamp).bind::<BigInt,_>(i64::from(unread)).execute(conn)?;
                }
                if published {
                    crate::mcp_events::prune(conn)?;
                }
                Ok(published)
            }).map_err(db_error)
        }).await?;
        Ok(published)
    }

    pub async fn chats(&self) -> Result<Vec<Chat>> {
        self.chat_rows(None).await
    }

    /// Use the same preview, alias merging and visibility rules for a conversation
    /// search as for the full list. SQLite pushes the JID restriction down to
    /// the (account, jid) key before fetching each chat's latest message.
    pub(crate) async fn chat_rows(&self, aliases: Option<String>) -> Result<Vec<Chat>> {
        const CHATS: &str = include_str!("../queries/chats.sql");
        let account = self.account as i64;
        let chats: Vec<Chat> = self
            .sql()
            .read(move |conn| match aliases {
                Some(jids) => diesel::sql_query(format!(
                    "SELECT * FROM ({CHATS}) WHERE jid IN (SELECT value FROM json_each(?))"
                ))
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(jids)
                .load(conn)
                .map_err(db_error),
                None => diesel::sql_query(CHATS)
                    .bind::<BigInt, _>(account)
                    .load(conn)
                    .map_err(db_error),
            })
            .await?;
        let chats = self
            .identities()
            .await?
            .chats(chats, self.alias_settings().await?);
        self.filter_deleted_chats(chats).await
    }

    pub async fn messages(
        &self,
        chat: String,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<Message>> {
        let cursor = before.map(|timestamp| crate::model::MessageCursor {
            timestamp,
            id: String::new(),
            sender: String::new(),
        });
        Ok(self.message_page(chat, limit, cursor).await?.messages)
    }

    pub async fn name_chat(
        &self,
        jid: String,
        name: String,
        unread: i64,
        timestamp: i64,
    ) -> Result<()> {
        let account = self.account as i64;
        self.sql()
            .run(move |conn| {
                upsert_chat(conn, account, &jid, &name, unread, timestamp).map_err(db_error)?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// A group's place in a community: its kind and parent, when known.
    pub async fn group_hierarchy(&self, jid: String) -> Result<Option<(String, String)>> {
        #[derive(QueryableByName)]
        struct Row {
            #[diesel(sql_type = Text)]
            kind: String,
            #[diesel(sql_type = Text)]
            parent: String,
        }
        let account = self.account as i64;
        let row: Option<Row> = self
            .sql()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT kind,parent FROM brazap_group_hierarchy WHERE account=? AND jid=?",
                )
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(jid)
                .get_result(conn)
                .optional()
                .map_err(db_error)
            })
            .await?;
        Ok(row.map(|row| (row.kind, row.parent)))
    }

    /// Replaces the community structure with WhatsApp's current overview.
    pub async fn set_group_hierarchy(
        &self,
        groups: Vec<(String, &'static str, String, String)>,
    ) -> Result<()> {
        let account = self.account as i64;
        self.sql().run(move |conn| {
            conn.transaction::<_, diesel::result::Error, _>(|conn| {
                diesel::sql_query("DELETE FROM brazap_group_hierarchy WHERE account=?")
                    .bind::<BigInt, _>(account).execute(conn)?;
                for (jid, kind, parent, subject) in &groups {
                    diesel::sql_query("INSERT INTO brazap_group_hierarchy(account,jid,kind,parent,subject) VALUES(?,?,?,?,?)")
                        .bind::<BigInt, _>(account).bind::<Text, _>(jid).bind::<Text, _>(*kind)
                        .bind::<Text, _>(parent).bind::<Text, _>(subject).execute(conn)?;
                }
                Ok(())
            }).map_err(db_error)
        }).await?;
        Ok(())
    }

    /// Whether the chat has a name of its own (not a placeholder or its address).
    pub async fn chat_named(&self, jid: String) -> Result<bool> {
        Ok(self.chat_name(&jid).await?.is_some())
    }

    pub(crate) async fn chat_name(&self, jid: &str) -> Result<Option<String>> {
        #[derive(QueryableByName)]
        struct Row {
            #[diesel(sql_type = Text)]
            name: String,
        }
        let account = self.account as i64;
        let key = jid.to_owned();
        let row: Option<Row> = self
            .sql()
            .read(move |conn| {
                diesel::sql_query("SELECT name FROM brazap_chats WHERE account=? AND jid=?")
                    .bind::<BigInt, _>(account)
                    .bind::<Text, _>(key)
                    .get_result(conn)
                    .optional()
                    .map_err(db_error)
            })
            .await?;
        Ok(row
            .map(|row| row.name)
            .filter(|name| meaningful_name(jid, name)))
    }

    /// Names an unnamed chat's existing rows (any of its addresses) without creating one.
    pub async fn name_unnamed_chat(&self, aliases: Vec<String>, name: String) -> Result<()> {
        let account = self.account as i64;
        let aliases = serde_json::to_string(&aliases)?;
        self.sql().run(move |conn| {
            diesel::sql_query("UPDATE brazap_chats SET name=? WHERE account=? AND trim(name)='' AND jid IN (SELECT value FROM json_each(?))")
                .bind::<Text,_>(name).bind::<BigInt,_>(account).bind::<Text,_>(aliases)
                .execute(conn).map_err(db_error)?;
            Ok(())
        }).await?;
        Ok(())
    }

    pub async fn contact(
        &self,
        jid: String,
        name: String,
        payload: String,
        saved: bool,
    ) -> Result<()> {
        let account = self.account as i64;
        self.sql().run(move |conn| {
            if saved {
                diesel::sql_query("INSERT INTO brazap_saved_contacts(account,jid,name,payload) VALUES(?,?,?,?) ON CONFLICT(account,jid) DO UPDATE SET name=excluded.name,payload=excluded.payload")
                    .bind::<BigInt,_>(account).bind::<Text,_>(&jid).bind::<Text,_>(&name)
                    .bind::<Text,_>(&payload).execute(conn).map_err(db_error)?;
            }
            upsert_contact(conn, account, &jid, &name, &payload).map_err(db_error)?;
            Ok(())
        }).await?;
        Ok(())
    }

    /// What a history chunk says about its chats, besides their messages.
    pub(crate) async fn store_history_chats(&self, chats: &[&wa::Conversation]) -> Result<()> {
        if chats.is_empty() {
            return Ok(());
        }
        let account = self.account as i64;
        let identities = self.identities().await?;
        let chats: Vec<_> = chats
            .iter()
            .map(|chat| {
                (
                    chat.id.clone(),
                    chat.name.clone().unwrap_or_default(),
                    chat.unread_count.unwrap_or(0) as i64,
                    chat.conversation_timestamp.unwrap_or(0) as i64,
                    chat.end_of_history_transfer_type == Some(wa::conversation::EndOfHistoryTransferType::COMPLETE_AND_NO_MORE_MESSAGE_REMAIN_ON_PRIMARY),
                    chat.pinned.map(|pinned| (pinned > 0, identities.aliases(&chat.id))),
                )
            })
            .collect();
        self.sql()
            .run(move |conn| {
                conn.transaction::<_, diesel::result::Error, _>(|conn| {
                    for (jid, name, unread, timestamp, complete, pinned) in chats {
                        if complete {
                            crate::chat_sync_policy::mark_complete(
                                conn,
                                account,
                                &jid,
                                "server_complete",
                            )?;
                        }
                        if let Some((pinned, aliases)) = pinned {
                            crate::chat::store_chat_action(
                                conn,
                                account,
                                aliases,
                                crate::chat::ChatAction::Pin,
                                pinned,
                                0,
                                0,
                            )?;
                        }
                        upsert_chat(conn, account, &jid, &name, unread, timestamp)?;
                    }
                    Ok(())
                })
                .map_err(db_error)
            })
            .await?;
        Ok(())
    }

    /// The names people chose for themselves, as a history chunk lists them.
    pub(crate) async fn store_history_contacts(&self, contacts: &[wa::Pushname]) -> Result<()> {
        let account = self.account as i64;
        let contacts = contacts
            .iter()
            .filter_map(|contact| Some((contact.id.clone()?, contact)))
            .map(|(jid, contact)| {
                let name = contact.pushname.clone().unwrap_or_default();
                Ok((jid, name, serde_json::to_string(contact)?))
            })
            .collect::<Result<Vec<_>>>()?;
        if contacts.is_empty() {
            return Ok(());
        }
        self.sql()
            .run(move |conn| {
                conn.transaction::<_, diesel::result::Error, _>(|conn| {
                    for (jid, name, payload) in &contacts {
                        upsert_contact(conn, account, jid, name, payload)?;
                    }
                    Ok(())
                })
                .map_err(db_error)
            })
            .await?;
        Ok(())
    }

    pub async fn event(&self, kind: String, payload: String) -> Result<()> {
        let account = self.account as i64;
        self.sql()
            .run(move |conn| {
                diesel::sql_query(
                    "INSERT INTO brazap_events(account,kind,identity,payload) VALUES(?,?,?,?)",
                )
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(kind)
                .bind::<Text, _>(uuid::Uuid::new_v4().to_string())
                .bind::<Text, _>(payload)
                .execute(conn)
                .map_err(db_error)?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn mark_read(&self, chat: String) -> Result<()> {
        self.apply_chat_read(
            &chat,
            None,
            Vec::new(),
            chrono::Utc::now().timestamp_millis(),
            false,
        )
        .await
        .map(|_| ())
    }

    /// Returns whether the status of any archived message rose.
    pub async fn receipt(&self, chat: String, ids: Vec<String>, status: String) -> Result<bool> {
        let account = self.account as i64;
        let aliases = self.identities().await?.aliases_json(&chat);
        Ok(self.sql().run(move |conn| {
            conn.transaction::<_,diesel::result::Error,_>(|conn| {
                let mut changed = false;
                for id in ids {
                    diesel::sql_query("INSERT INTO brazap_receipts(account,chat,id,status) VALUES(?,?,?,?) ON CONFLICT(account,chat,id) DO UPDATE SET status=CASE WHEN (CASE excluded.status WHEN 'read' THEN 4 WHEN 'delivered' THEN 3 WHEN 'sent' THEN 2 WHEN 'failed' THEN 1 ELSE 0 END) >= (CASE brazap_receipts.status WHEN 'read' THEN 4 WHEN 'delivered' THEN 3 WHEN 'sent' THEN 2 WHEN 'failed' THEN 1 ELSE 0 END) THEN excluded.status ELSE brazap_receipts.status END")
                        .bind::<BigInt,_>(account).bind::<Text,_>(&chat).bind::<Text,_>(&id).bind::<Text,_>(&status).execute(conn)?;
                    changed |= apply_receipts(conn, account, &aliases, &id)? > 0;
                }
                Ok(changed)
            }).map_err(db_error)
        }).await?)
    }

    pub async fn put_media(&self, message: &Message, bytes: Vec<u8>) -> Result<()> {
        let source = self
            .message_source(&message.chat, &message.sender, &message.id)
            .await?;
        let aliases = self.identities().await?.aliases_json(&message.chat);
        let (account, chat, sender, id) = (
            self.account as i64,
            source.chat,
            source.sender,
            message.id.clone(),
        );
        self.sql().run(move |conn| {
            diesel::sql_query("INSERT INTO brazap_media(account,chat,sender,id,data) VALUES(?,?,?,?,?) ON CONFLICT(account,chat,sender,id) DO UPDATE SET data=excluded.data")
                .bind::<BigInt,_>(account).bind::<Text,_>(&chat).bind::<Text,_>(&sender)
                .bind::<Text,_>(&id).bind::<Binary,_>(bytes).execute(conn).map_err(db_error)?;
            let now = chrono::Utc::now().timestamp_millis();
            diesel::sql_query("INSERT INTO brazap_media_usage(account,chat,sender,id,stored_at,accessed_at) VALUES(?,?,?,?,?,?) ON CONFLICT(account,chat,sender,id) DO UPDATE SET accessed_at=excluded.accessed_at")
                .bind::<BigInt,_>(account).bind::<Text,_>(&chat).bind::<Text,_>(&sender)
                .bind::<Text,_>(&id).bind::<BigInt,_>(now).bind::<BigInt,_>(now).execute(conn).map_err(db_error)?;
            diesel::sql_query("UPDATE brazap_assets SET expires_at=0 WHERE account=? AND key=?")
                .bind::<BigInt,_>(account).bind::<Text,_>(format!("thumb:{chat}:{sender}:{id}")).execute(conn).map_err(db_error)?;
            for alias in serde_json::from_str::<Vec<String>>(&aliases).unwrap_or_default() {
                diesel::sql_query("UPDATE brazap_assets SET expires_at=0 WHERE account=? AND key=?")
                    .bind::<BigInt,_>(account).bind::<Text,_>(format!("thumb:{alias}:{sender}:{id}")).execute(conn).map_err(db_error)?;
            }
            Ok(())
        }).await?;
        Ok(())
    }

    pub async fn media(&self, chat: String, sender: String, id: String) -> Result<Option<Vec<u8>>> {
        if chat == crate::stories::CHAT {
            self.allow_chat(&sender).await?;
        }
        let account = self.account as i64;
        let identities = self.identities().await?;
        let chat = identities.aliases_json(&chat);
        let sender = identities.aliases_json(&sender);
        let (usage_chat, usage_sender, usage_id) = (chat.clone(), sender.clone(), id.clone());
        let row = self.sql().read(move |conn| {
            // Repeated saves below 32 MiB can leave the direct buffer resident.
            // Keep Diesel's ordinary BLOB path there and for legacy oversized rows.
            // The table isn't STRICT. For TEXT, length() counts characters up to NUL.
            const DIRECT_READ_MIN: i64 = 32 * 1024 * 1024;
            let row: Option<MediaRow> = diesel::sql_query("SELECT b.rowid AS rowid,
                CASE WHEN typeof(b.data)='blob' THEN length(b.data) ELSE 0 END AS size,
                CASE WHEN typeof(b.data)='blob' AND length(b.data) BETWEEN ? AND ? THEN NULL ELSE b.data END AS data,
                COALESCE(u.accessed_at,0) AS accessed_at FROM brazap_media b LEFT JOIN brazap_media_usage u ON u.account=b.account AND u.chat=b.chat AND u.sender=b.sender AND u.id=b.id WHERE b.account=? AND b.chat IN (SELECT value FROM json_each(?)) AND b.sender IN (SELECT value FROM json_each(?)) AND b.id=? LIMIT 1")
                .bind::<BigInt,_>(DIRECT_READ_MIN).bind::<BigInt,_>(crate::media_recovery::KEEP_LIMIT as i64)
                .bind::<BigInt,_>(account).bind::<Text,_>(chat).bind::<Text,_>(sender)
                .bind::<Text,_>(id).get_result(conn).optional().map_err(db_error)?;
            let Some(row) = row else { return Ok(None) };
            let data = match row.data {
                Some(data) => data,
                None => large_media_bytes(conn, row.rowid, row.size)?,
            };
            Ok(Some((data, row.accessed_at)))
        }).await?;
        let Some((data, accessed_at)) = row else {
            return Ok(None);
        };
        // Opening media restarts its retention clock; write at most once a day.
        let now = chrono::Utc::now().timestamp_millis();
        if now - accessed_at >= crate::retention::TOUCH_INTERVAL_MS {
            self.sql().run(move |conn| {
                diesel::sql_query("UPDATE brazap_media_usage SET accessed_at=? WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND sender IN (SELECT value FROM json_each(?)) AND id=?")
                    .bind::<BigInt,_>(now).bind::<BigInt,_>(account).bind::<Text,_>(usage_chat)
                    .bind::<Text,_>(usage_sender).bind::<Text,_>(usage_id).execute(conn).map_err(db_error)?;
                Ok(())
            }).await?;
        }
        Ok(Some(data))
    }

    pub async fn raw_message(
        &self,
        chat: String,
        sender: String,
        id: String,
    ) -> Result<wa::Message> {
        self.allow_chat(&chat).await?;
        let source = self.message_source(&chat, &sender, &id).await?;
        let chat = source.chat;
        let sender = source.sender;
        let account = self.account as i64;
        let row: BytesRow = self.sql().read(move |conn| {
            diesel::sql_query("SELECT encoded AS data FROM brazap_messages WHERE account=? AND chat=? AND sender=? AND id=?")
                .bind::<BigInt,_>(account).bind::<Text,_>(chat).bind::<Text,_>(sender)
                .bind::<Text,_>(id).get_result(conn).map_err(db_error)
        }).await?;
        Ok(wa::Message::decode_from_slice(&row.data)?)
    }

    pub async fn capture(
        &self,
        key: &whatsapp_rust::HistorySyncKey,
        stage: i64,
        data: Vec<u8>,
        metadata: String,
    ) -> Result<()> {
        let (account, chat, sender, id) = (
            self.account as i64,
            key.chat.clone(),
            key.sender.clone(),
            key.id.clone(),
        );
        self.sql().run(move |conn| {
            diesel::sql_query("INSERT OR IGNORE INTO brazap_history(account,chat,sender,id,stage,data,metadata,processed) VALUES(?,?,?,?,?,?,?,0)")
                .bind::<BigInt,_>(account).bind::<Text,_>(&chat).bind::<Text,_>(&sender).bind::<Text,_>(&id)
                .bind::<BigInt,_>(stage).bind::<Binary,_>(&data).bind::<Text,_>(metadata).execute(conn).map_err(db_error)?;
            let existing: BytesRow = diesel::sql_query("SELECT data FROM brazap_history WHERE account=? AND chat=? AND sender=? AND id=? AND stage=?")
                .bind::<BigInt,_>(account).bind::<Text,_>(chat).bind::<Text,_>(sender).bind::<Text,_>(id)
                .bind::<BigInt,_>(stage).get_result(conn).map_err(db_error)?;
            if existing.data != data { return Err(StoreError::Validation("History replay changed stored bytes".into())); }
            Ok(())
        }).await?;
        Ok(())
    }

    pub async fn pending_history(&self) -> Result<Vec<RecoveryRow>> {
        let account = self.account as i64;
        Ok(self.sql().read(move |conn| {
            diesel::sql_query("SELECT chat,sender,id,data FROM brazap_history WHERE +account=? AND stage=0 AND processed=0 ORDER BY rowid LIMIT 32")
                .bind::<BigInt,_>(account).load(conn).map_err(db_error)
        }).await?)
    }

    pub async fn finish_history(&self, key: &whatsapp_rust::HistorySyncKey) -> Result<()> {
        let (account, chat, sender, id) = (
            self.account as i64,
            key.chat.clone(),
            key.sender.clone(),
            key.id.clone(),
        );
        self.sql().run(move |conn| {
            diesel::sql_query("UPDATE brazap_history SET processed=1 WHERE account=? AND chat=? AND sender=? AND id=?")
                .bind::<BigInt,_>(account).bind::<Text,_>(chat).bind::<Text,_>(sender).bind::<Text,_>(id).execute(conn).map_err(db_error)?;
            Ok(())
        }).await?;
        Ok(())
    }
}

fn upsert_chat(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    jid: &str,
    name: &str,
    unread: i64,
    timestamp: i64,
) -> diesel::QueryResult<usize> {
    diesel::sql_query("INSERT INTO brazap_chats(account,jid,name,preview,updated_at,unread) VALUES(?,?,?,'',?,?) ON CONFLICT(account,jid) DO UPDATE SET name=CASE WHEN excluded.name!='' THEN excluded.name ELSE brazap_chats.name END,updated_at=MAX(brazap_chats.updated_at,excluded.updated_at)")
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(jid)
        .bind::<Text, _>(name)
        .bind::<BigInt, _>(timestamp)
        .bind::<BigInt, _>(unread)
        .execute(conn)
}

fn upsert_contact(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    jid: &str,
    name: &str,
    payload: &str,
) -> diesel::QueryResult<usize> {
    diesel::sql_query("INSERT INTO brazap_contacts(account,jid,name,payload) VALUES(?,?,?,?) ON CONFLICT(account,jid) DO UPDATE SET name=excluded.name,payload=excluded.payload")
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(jid)
        .bind::<Text, _>(name)
        .bind::<Text, _>(payload)
        .execute(conn)
}

pub(crate) fn meaningful_name(jid: &str, name: &str) -> bool {
    use whatsapp_rust::wacore_binary::JidExt;
    let name = name.trim();
    if name.is_empty()
        || matches!(
            name.to_lowercase().as_str(),
            "unknown contact"
                | "unknown"
                | "unnamed group"
                | "contato desconhecido"
                | "contacto desconocido"
        )
    {
        return false;
    }
    let bare = jid.parse::<whatsapp_rust::Jid>().ok().is_some_and(|jid| {
        let phone_like = name
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | ')' | ' '));
        name == jid.user()
            || (phone_like
                && name
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
                    == jid.user())
    });
    name != jid && !bare && name.parse::<whatsapp_rust::Jid>().is_err()
}

pub fn display_identity(jid: &str, name: &str, mapped_phone: &str) -> (String, String) {
    use whatsapp_rust::wacore_binary::JidExt;
    let parsed = jid.parse::<whatsapp_rust::Jid>().ok();
    let phone = if !mapped_phone.is_empty() {
        mapped_phone
            .split('@')
            .next()
            .unwrap_or("")
            .trim_start_matches('+')
            .to_owned()
    } else {
        parsed
            .as_ref()
            .filter(|jid| jid.is_pn())
            .map(|jid| jid.user().to_owned())
            .unwrap_or_default()
    };
    let phone = if !phone.is_empty() && phone.bytes().all(|c| c.is_ascii_digit()) {
        format!("+{phone}")
    } else {
        String::new()
    };
    let name = name.trim();
    let meaningful = meaningful_name(jid, name);
    let display = if meaningful {
        name.to_owned()
    } else if jid == "status@broadcast" {
        "WhatsApp".into()
    } else if !phone.is_empty() {
        phone.clone()
    } else if jid.ends_with("@g.us") {
        "Unnamed group".into()
    } else if jid.ends_with("@broadcast") {
        "Broadcast list".into()
    } else {
        "Unknown contact".into()
    };
    (display, phone)
}

pub fn project_message(
    chat: String,
    sender: String,
    id: String,
    from_me: bool,
    timestamp: i64,
    message: &wa::Message,
    name: String,
    metadata: String,
) -> StoredMessage {
    let mut view = Message {
        id,
        chat,
        sender: if from_me { "self".into() } else { sender },
        from_me,
        timestamp,
        text: message
            .text_content()
            .or_else(|| message.get_caption())
            .unwrap_or("")
            .to_owned(),
        kind: "text".into(),
        status: if from_me {
            "sent".into()
        } else {
            "received".into()
        },
        ..Default::default()
    };
    crate::content::project(&mut view, message);
    if !view.is_call() {
        crate::content::project_call_stub(&mut view, &metadata);
    }
    // Store the envelope without unset fields or a second copy of the body;
    // the raw message stays in `encoded` (see compaction::rehydrate_metadata).
    let metadata = crate::compaction::compact_metadata(&metadata, message).0;
    StoredMessage {
        view,
        encoded: message.encode_to_vec(),
        name,
        metadata,
        publish_incoming: false,
    }
}

impl Archive {
    /// Replaces a staged outgoing message's protobuf and payload with the one it is sent as.
    pub(crate) async fn replace_staged(&self, row: &StoredMessage) -> Result<()> {
        let account = self.account as i64;
        let payload = message_payload(&row.view)?;
        let (chat, sender, id, encoded) = (
            row.view.chat.clone(),
            row.view.sender.clone(),
            row.view.id.clone(),
            row.encoded.clone(),
        );
        self.sql()
            .run(move |conn| {
                diesel::sql_query("UPDATE brazap_messages SET payload=?, encoded=? WHERE account=? AND chat=? AND sender=? AND id=? AND status='sending'")
                    .bind::<Text, _>(payload)
                    .bind::<Binary, _>(encoded)
                    .bind::<BigInt, _>(account)
                    .bind::<Text, _>(chat)
                    .bind::<Text, _>(sender)
                    .bind::<Text, _>(id)
                    .execute(conn)
                    .map_err(db_error)?;
                Ok(())
            })
            .await?;
        Ok(())
    }
}

pub fn outgoing(chat: String, id: String, message: &wa::Message) -> StoredMessage {
    project_message(
        chat,
        "self".into(),
        id,
        true,
        now(),
        message,
        String::new(),
        "{}".into(),
    )
}

pub(crate) fn message_payload(message: &Message) -> serde_json::Result<String> {
    // Compact only the SQLite projection. The wire format and the original
    // protobuf/envelope are independent. Keep fields used by SQL predicates
    // (in particular from_me=false) and verify each row with the normal reader.
    let full = || -> serde_json::Result<serde_json::Value> {
        let mut value = serde_json::to_value(message)?;
        value["preview"] = serde_json::Value::String(message.preview());
        Ok(value)
    };
    let mut value = full()?;
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|key, v| {
            !v.is_null()
                && !match key.as_str() {
                    "title" | "footer" | "sender_name" | "sender_phone" => v == "",
                    "actions" | "reactions" | "waveform" => v.as_array().is_some_and(Vec::is_empty),
                    "forwarded" => v == false,
                    "sender_photo_version" => v == 0,
                    _ => false,
                }
        });
    }
    let compact = serde_json::to_string(&value)?;
    if serde_json::from_str::<Message>(&compact).is_ok_and(|decoded| &decoded == message) {
        Ok(compact)
    } else {
        serde_json::to_string(&full()?)
    }
}
pub(crate) fn searchable(message: &Message) -> String {
    format!(
        "{} {} {} {} {}",
        message.title,
        message.text,
        message.footer,
        message.file_name.as_deref().unwrap_or(""),
        message
            .actions
            .iter()
            .map(|a| a.label.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    )
    .to_lowercase()
}
/// Index a visible message's text for search, keeping its transcript. The row
/// is rebuilt from the message, so the current transcript is appended once, as
/// the suffix `transcription::index_transcript` replaces on re-transcription.
pub(crate) fn index_message(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    m: &Message,
) -> diesel::QueryResult<usize> {
    diesel::sql_query("INSERT INTO brazap_message_search(account,chat,sender,id,text) VALUES(?1,?2,?3,?4,?5 || COALESCE((SELECT ' ' || t.search FROM brazap_transcripts t WHERE t.account=?1 AND t.chat=?2 AND t.sender=?3 AND t.id=?4 AND t.search!=''),'')) ON CONFLICT(account,chat,sender,id) DO UPDATE SET text=excluded.text")
        .bind::<BigInt,_>(account).bind::<Text,_>(&m.chat).bind::<Text,_>(&m.sender).bind::<Text,_>(&m.id).bind::<Text,_>(searchable(m)).execute(conn)
}
/// Drop any bytes, previews or transcript kept for a message that turned out to
/// be view once (older archives showed it as ordinary media). The raw message
/// stays in `brazap_messages.encoded`.
pub(crate) fn forget_view_once_media(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    chats: &str,
    senders: &str,
    id: &str,
) -> diesel::QueryResult<()> {
    for table in ["brazap_media", "brazap_media_usage", "brazap_transcripts"] {
        diesel::sql_query(format!("DELETE FROM {table} WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND sender IN (SELECT value FROM json_each(?)) AND id=?"))
            .bind::<BigInt,_>(account).bind::<Text,_>(chats).bind::<Text,_>(senders).bind::<Text,_>(id).execute(conn)?;
    }
    diesel::sql_query("DELETE FROM brazap_assets WHERE account=?1 AND key IN (SELECT p.value || ':' || c.value || ':' || s.value || ':' || ?4 FROM json_each('[\"thumb\",\"image\"]') p, json_each(?2) c, json_each(?3) s)")
        .bind::<BigInt,_>(account).bind::<Text,_>(chats).bind::<Text,_>(senders).bind::<Text,_>(id).execute(conn)?;
    Ok(())
}
pub(crate) fn status_rank(status: &str) -> i64 {
    match status {
        "read" => 4,
        "delivered" => 3,
        "sent" => 2,
        "failed" => 1,
        _ => 0,
    }
}

/// Receipts can be delivered before a phone's outgoing message is synced.
/// Reconcile all known aliases without ever downgrading confirmed progress.
pub(crate) fn apply_receipts(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    aliases: &str,
    id: &str,
) -> diesel::QueryResult<usize> {
    diesel::sql_query(include_str!("../queries/apply_receipts.sql"))
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(aliases)
        .bind::<Text, _>(id)
        .execute(conn)
}

pub(crate) fn history_status(info: &wa::WebMessageInfo, chat: &str) -> &'static str {
    use wa::web_message_info::Status;
    let status = match info.status {
        Some(Status::READ | Status::PLAYED) => "read",
        Some(Status::DELIVERY_ACK) => "delivered",
        Some(Status::ERROR) => "failed",
        Some(Status::PENDING) => "sending",
        _ => "sent",
    };
    upgrade_history_status(
        status,
        chat,
        info.user_receipt.iter().map(|receipt| {
            (
                receipt.read_timestamp.is_some_and(|t| t > 0)
                    || receipt.played_timestamp.is_some_and(|t| t > 0),
                receipt.receipt_timestamp.is_some_and(|t| t > 0),
            )
        }),
    )
}

/// The pinned SDK only derives Serialize for these messages. Read archived
/// metadata as JSON instead of requiring its optional Deserialize feature.
pub(crate) fn archived_history_status(metadata: &serde_json::Value, chat: &str) -> &'static str {
    let status = match metadata.get("status").and_then(serde_json::Value::as_str) {
        Some("READ" | "PLAYED") => "read",
        Some("DELIVERY_ACK") => "delivered",
        Some("ERROR") => "failed",
        Some("PENDING") => "sending",
        _ => "sent",
    };
    let positive = |receipt: &serde_json::Value, snake: &str, camel: &str| {
        receipt
            .get(snake)
            .or_else(|| receipt.get(camel))
            .is_some_and(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str()?.parse::<i64>().ok())
                    .is_some_and(|t| t > 0)
            })
    };
    let receipts = metadata
        .get("user_receipt")
        .or_else(|| metadata.get("userReceipt"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    upgrade_history_status(
        status,
        chat,
        receipts.map(|receipt| {
            (
                positive(receipt, "read_timestamp", "readTimestamp")
                    || positive(receipt, "played_timestamp", "playedTimestamp"),
                positive(receipt, "receipt_timestamp", "receiptTimestamp"),
            )
        }),
    )
}

fn upgrade_history_status(
    mut status: &'static str,
    chat: &str,
    receipts: impl Iterator<Item = (bool, bool)>,
) -> &'static str {
    // Per-recipient timestamps may carry newer progress than the aggregate
    // status. A single member's receipt does not establish group delivery.
    if chat.ends_with("@s.whatsapp.net") || chat.ends_with("@lid") {
        for (read, delivered) in receipts {
            let progress = if read {
                "read"
            } else if delivered {
                "delivered"
            } else {
                continue;
            };
            if status_rank(progress) > status_rank(status) {
                status = progress;
            }
        }
    }
    status
}

fn store_deletion(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    chat: &str,
    time: i64,
    bytes: &[u8],
) -> diesel::QueryResult<()> {
    let Ok(proto) = wa::Message::decode(&mut &*bytes) else {
        return Ok(());
    };
    let inner = crate::content::media_message(&proto);
    let Some(protocol) = inner.protocol_message.as_option() else {
        return Ok(());
    };
    if protocol.r#type != Some(wa::message::protocol_message::Type::REVOKE) {
        return Ok(());
    }
    if let Some(key) = protocol.key.as_option() {
        if let Some(id) = key.id.as_deref().filter(|s| !s.is_empty()) {
            diesel::sql_query("INSERT OR IGNORE INTO brazap_deletions(account,chat,id,deleted_at) VALUES(?,?,?,?)")
                .bind::<BigInt,_>(account).bind::<Text,_>(chat).bind::<Text,_>(id).bind::<BigInt,_>(time).execute(conn)?;
        }
    }
    Ok(())
}
impl Archive {
    pub async fn backfill_deletions(&self) -> Result<()> {
        if self.preference("deletions_v1".into()).await?.is_some() {
            return Ok(());
        }
        #[derive(QueryableByName)]
        struct Row {
            #[diesel(sql_type=Text)]
            chat: String,
            #[diesel(sql_type=BigInt)]
            timestamp: i64,
            #[diesel(sql_type=Binary)]
            encoded: Vec<u8>,
        }
        let account = self.account as i64;
        self.sql().run(move|conn| {
            let rows=diesel::sql_query("SELECT chat,timestamp,encoded FROM brazap_messages WHERE account=? AND json_extract(payload,'$.kind')='protocol'").bind::<BigInt,_>(account).load::<Row>(conn).map_err(db_error)?;
            conn.transaction::<_,diesel::result::Error,_>(|conn| {for row in rows {store_deletion(conn,account,&row.chat,row.timestamp,&row.encoded)?;} Ok(())}).map_err(db_error)
        }).await?;
        self.set_preference("deletions_v1".into(), "1".into()).await
    }
}
