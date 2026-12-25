use crate::{
    calls::{CALL_LOG_PREFIX, TimelineCall, timeline_calls},
    model::{Message, MessageCursor, MessagePage},
    search::decode,
    storage::{Archive, MESSAGE_SELECT, MessageRow, db_error, message_payload, project_message},
};
use anyhow::{Context, Result};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Binary, Text},
};
use whatsapp_rust::{prelude::wa, waproto::buffa::Message as ProtoMessage};

pub(crate) const CHAT_PAGE_SIZE: usize = 30;

pub(crate) fn timeline_select() -> String {
    // ORDER BY can otherwise tempt SQLite into scanning the account-wide
    // search index, especially for an alias with few or no stored messages.
    MESSAGE_SELECT.replacen(
        "FROM brazap_messages m",
        "FROM brazap_messages m INDEXED BY brazap_messages_timeline",
        1,
    )
}

#[derive(QueryableByName)]
struct RawRow {
    #[diesel(sql_type=BigInt)]
    cursor: i64,
    #[diesel(sql_type=Text)]
    payload: String,
    #[diesel(sql_type=Text)]
    metadata: String,
    #[diesel(sql_type=Binary)]
    encoded: Vec<u8>,
}
#[derive(QueryableByName)]
struct Chunk {
    #[diesel(sql_type=BigInt)]
    cursor: i64,
    #[diesel(sql_type=Binary)]
    data: Vec<u8>,
}

// Existing profiles already projected regular conversations. Read only the
// notifications to locate status chunks, falling back to the chunk itself
// when an older capture has no typed notification.
fn next_status_chunk(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    cursor: i64,
) -> QueryResult<Option<Chunk>> {
    let notifications = diesel::sql_query(
        "SELECT c.rowid AS cursor, COALESCE(n.data, X'') AS data FROM brazap_history c
         LEFT JOIN brazap_history n ON n.account=c.account AND n.chat=c.chat
           AND n.sender=c.sender AND n.id=c.id AND n.stage=0
         WHERE +c.account=? AND c.stage=1 AND c.rowid>? ORDER BY c.rowid",
    )
    .bind::<BigInt, _>(account)
    .bind::<BigInt, _>(cursor)
    .load_iter::<Chunk, diesel::connection::DefaultLoadingMode>(conn)?;
    let mut selected = None;
    for notification in notifications {
        let notification = notification?;
        let kind =
            whatsapp_rust::waproto::codec::history_sync_notification_decode(&notification.data)
                .ok()
                .and_then(|n| n.sync_type);
        if kind.is_none_or(|kind| kind == wa::message::HistorySyncType::INITIAL_STATUS_V3) {
            selected = Some(notification.cursor);
            break;
        }
    }
    let Some(rowid) = selected else {
        return Ok(None);
    };
    diesel::sql_query(
        "SELECT rowid AS cursor,data FROM brazap_history WHERE account=? AND rowid=? AND stage=1",
    )
    .bind::<BigInt, _>(account)
    .bind::<BigInt, _>(rowid)
    .get_result(conn)
    .optional()
}

impl Archive {
    pub async fn message_page(
        &self,
        chat: String,
        limit: usize,
        cursor: Option<MessageCursor>,
    ) -> Result<MessagePage> {
        let identities = self.chat_history_identities(&chat).await?;
        let account = self.account as i64;
        let limit = limit.clamp(1, 500);
        let aliases = identities.aliases_json(&chat);
        let sources = identities.aliases(&chat);
        let scope = identities.timeline_scope(&chat);
        let select = timeline_select();
        let cursor = cursor.unwrap_or(MessageCursor {
            timestamp: i64::MAX,
            id: String::new(),
            sender: String::new(),
        });
        let (rows, calls)=self.sql().read(move |conn| {
            let mut rows=Vec::new();
            for source in sources {
            rows.extend(diesel::sql_query(format!("{select} WHERE m.account=? AND {scope} AND json_extract(m.payload,'$.kind') NOT IN ('protocol','album') AND (m.timestamp,m.id,m.sender)<(?,?,?) ORDER BY m.timestamp DESC,m.id DESC,m.sender DESC LIMIT ?"))
                .bind::<BigInt,_>(account).bind::<Text,_>(source).bind::<Text,_>(&aliases).bind::<BigInt,_>(cursor.timestamp).bind::<Text,_>(&cursor.id).bind::<Text,_>(&cursor.sender).bind::<BigInt,_>((limit+1) as i64).load::<MessageRow>(conn).map_err(db_error)?);
            }
            let calls = timeline_calls(conn, account, &aliases, &cursor, limit + 1, false).map_err(db_error)?;
            Ok((rows, calls))
        }).await?;
        let mut messages = rows
            .into_iter()
            .map(decode)
            .chain(calls.into_iter().map(TimelineCall::message))
            .map(|message| message.map(|m| identities.message(m)))
            .collect::<Result<Vec<_>>>()?;
        messages
            .sort_by(|a, b| (b.timestamp, &b.id, &b.sender).cmp(&(a.timestamp, &a.id, &a.sender)));
        let has_older = messages.len() > limit;
        messages.truncate(limit);
        messages.reverse();
        Ok(MessagePage {
            messages,
            has_older,
            has_newer: false,
            notice: None,
        })
    }

    pub async fn newer_message_page(
        &self,
        chat: String,
        limit: usize,
        cursor: MessageCursor,
    ) -> Result<MessagePage> {
        let identities = self.chat_history_identities(&chat).await?;
        let account = self.account as i64;
        let limit = limit.clamp(1, 500);
        let aliases = identities.aliases_json(&chat);
        let sources = identities.aliases(&chat);
        let scope = identities.timeline_scope(&chat);
        let select = timeline_select();
        let (rows, calls) = self.sql().read(move |conn| {
            let mut rows = Vec::new();
            for source in sources {
                rows.extend(diesel::sql_query(format!("{select} WHERE m.account=? AND {scope} AND json_extract(m.payload,'$.kind') NOT IN ('protocol','album') AND (m.timestamp,m.id,m.sender)>(?,?,?) ORDER BY m.timestamp,m.id,m.sender LIMIT ?"))
                    .bind::<BigInt,_>(account).bind::<Text,_>(source).bind::<Text,_>(&aliases)
                    .bind::<BigInt,_>(cursor.timestamp).bind::<Text,_>(&cursor.id).bind::<Text,_>(&cursor.sender)
                    .bind::<BigInt,_>((limit+1) as i64).load::<MessageRow>(conn).map_err(db_error)?);
            }
            let calls = timeline_calls(conn, account, &aliases, &cursor, limit + 1, true).map_err(db_error)?;
            Ok((rows, calls))
        }).await?;
        let mut messages = rows
            .into_iter()
            .map(decode)
            .chain(calls.into_iter().map(TimelineCall::message))
            .map(|message| message.map(|m| identities.message(m)))
            .collect::<Result<Vec<_>>>()?;
        messages
            .sort_by(|a, b| (a.timestamp, &a.id, &a.sender).cmp(&(b.timestamp, &b.id, &b.sender)));
        let has_newer = messages.len() > limit;
        messages.truncate(limit);
        Ok(MessagePage {
            messages,
            has_newer,
            ..Default::default()
        })
    }

    pub async fn message_window(
        &self,
        chat: String,
        id: String,
        sender: String,
    ) -> Result<MessagePage> {
        let identities = self.chat_history_identities(&chat).await?;
        let account = self.account as i64;
        let aliases = identities.aliases_json(&chat);
        let authors = identities.aliases_json(&sender);
        let scope = identities.message_scope(&chat);
        let target: MessageRow =
            self.sql()
                .read({
                    let aliases=aliases.clone();let authors=authors.clone();let scope=scope.clone();
                    move |conn| {
                        let exact:Option<MessageRow>=diesel::sql_query(format!(
                        "{MESSAGE_SELECT} WHERE m.account=? AND {scope} AND m.id=? AND m.sender IN (SELECT value FROM json_each(?))"
                    ))
                    .bind::<BigInt, _>(account)
                    .bind::<Text, _>(&aliases)
                    .bind::<Text, _>(&aliases)
                    .bind::<Text, _>(&id)
                    .bind::<Text, _>(authors)
                    .get_result(conn)
                    .optional().map_err(db_error)?;
                        if let Some(target) = exact {
                            return Ok(target);
                        }
                        // Quoted keys can carry a PN while the archive uses its LID,
                        // or our own JID while outgoing rows use "self". Resolve a
                        // unique ID within this chat, never an arbitrary match.
                        let mut candidates: Vec<MessageRow> = diesel::sql_query(format!(
                            "{MESSAGE_SELECT} WHERE m.account=? AND {scope} AND m.id=? LIMIT 2"
                        ))
                        .bind::<BigInt, _>(account)
                        .bind::<Text, _>(&aliases)
                        .bind::<Text, _>(&aliases)
                        .bind::<Text, _>(id)
                        .load(conn)
                        .map_err(db_error)?;
                        if candidates.len() == 1 {
                            Ok(candidates.remove(0))
                        } else {
                            Err(db_error(diesel::result::Error::NotFound))
                        }
                    }
                })
                .await
                .context("The original message is not available in the saved history")?;
        let pivot = identities.message(decode(target)?);
        let mut page = self
            .message_page(chat.clone(), 50, Some(pivot.cursor()))
            .await?;
        let sources = identities.aliases(&chat);
        let scope = identities.timeline_scope(&chat);
        let select = timeline_select();
        let (rows, calls)=self.sql().read(move |conn| {
            let mut rows=Vec::new();
            for source in sources {
                rows.extend(diesel::sql_query(format!("{select} WHERE m.account=? AND {scope} AND json_extract(m.payload,'$.kind') NOT IN ('protocol','album') AND (m.timestamp,m.id,m.sender)>=(?,?,?) ORDER BY m.timestamp,m.id,m.sender LIMIT 52"))
                    .bind::<BigInt,_>(account).bind::<Text,_>(source).bind::<Text,_>(&aliases).bind::<BigInt,_>(pivot.timestamp).bind::<Text,_>(&pivot.id).bind::<Text,_>(&pivot.sender).load::<MessageRow>(conn).map_err(db_error)?);
            }
            let calls = timeline_calls(conn, account, &aliases, &pivot.cursor(), 52, true).map_err(db_error)?;
            Ok((rows, calls))
        }).await?;
        let mut after = rows
            .into_iter()
            .map(decode)
            .chain(calls.into_iter().map(TimelineCall::message))
            .map(|message| message.map(|m| identities.message(m)))
            .collect::<Result<Vec<_>>>()?;
        after.sort_by(|a, b| (a.timestamp, &a.id, &a.sender).cmp(&(b.timestamp, &b.id, &b.sender)));
        page.has_newer = after.len() > 51;
        after.truncate(51);
        page.messages.extend(after);
        Ok(page)
    }

    /// Re-derive every stored message view from its raw protobuf. Returns
    /// whether the upgrade ran, so callers can refresh what is on screen.
    pub async fn rebuild_projections(&self) -> Result<bool> {
        let all = self.reproject("message_projection_v8", "").await?;
        // GIF playback and sticker hashes were added later; only those rows need them.
        let media = self
            .reproject(
                "message_media_flags_v1",
                " AND json_extract(payload,'$.kind') IN ('video','sticker')",
            )
            .await?;
        // Edits arrived as protocol messages before they were applied, and
        // undecrypted add-ons used to be shown as unsupported.
        let edits = self
            .reproject(
                "message_edits_v1",
                " AND json_extract(payload,'$.kind') IN ('protocol','unsupported')",
            )
            .await?;
        // View-once media used to be shown (and kept) like ordinary media, and
        // its empty placeholders as unsupported.
        let view_once = self
            .reproject(
                "message_view_once_v1",
                " AND json_extract(payload,'$.kind') IN ('image','video','audio','unsupported')",
            )
            .await?;
        // Stickers with sound arrive wrapped and were shown as unsupported.
        let audio_stickers = self
            .reproject(
                "message_audio_stickers_v1",
                " AND json_extract(payload,'$.kind')='unsupported'",
            )
            .await?;
        // Albums were shown as unsupported and their photos and videos one by one;
        // texts that tag everyone did not know it.
        let albums = self
            .reproject(
                "message_albums_v1",
                " AND json_extract(payload,'$.kind') IN ('unsupported','image','video')",
            )
            .await?;
        let everyone = self
            .reproject(
                "message_everyone_v1",
                " AND instr(json_extract(payload,'$.text'),'@all')>0",
            )
            .await?;
        // Replies kept no kind for what they quote, and a photo without a caption
        // was quoted with empty text.
        let quotes = self
            .reproject(
                "message_quote_kinds_v1",
                " AND json_extract(payload,'$.quote') IS NOT NULL",
            )
            .await?;
        // Contacts kept only their name, and pins were shown as unsupported.
        let cards = self
            .reproject(
                "message_contact_cards_v1",
                " AND json_extract(payload,'$.kind') IN ('contact','unsupported')",
            )
            .await?;
        Ok(all
            || media
            || edits
            || view_once
            || audio_stickers
            || albums
            || everyone
            || quotes
            || cards)
    }

    async fn reproject(&self, marker: &'static str, only: &'static str) -> Result<bool> {
        if self.preference(marker.into()).await?.is_some() {
            return Ok(false);
        }
        let identities = self.identities().await?;
        let mut cursor = 0;
        loop {
            let account = self.account as i64;
            // `+account` keeps SQLite on the rowid B-tree: with the account
            // index it re-scanned and sorted every remaining row per batch.
            let rows:Vec<RawRow>=self.sql().read(move |conn| {
                diesel::sql_query(format!("SELECT rowid AS cursor,payload,encoded,metadata FROM brazap_messages WHERE +account=? AND rowid>?{only} ORDER BY rowid LIMIT 256")).bind::<BigInt,_>(account).bind::<BigInt,_>(cursor).load(conn).map_err(db_error)
            }).await?;
            if rows.is_empty() {
                break;
            }
            cursor = rows.last().unwrap().cursor;
            let mut updates = Vec::new();
            for row in rows {
                let old: Message = serde_json::from_str(&row.payload)?;
                let raw = wa::Message::decode_from_slice(&row.encoded)?;
                let mut message = project_message(
                    old.chat,
                    old.sender,
                    old.id,
                    old.from_me,
                    old.timestamp,
                    &raw,
                    String::new(),
                    String::new(),
                )
                .view;
                if message.from_me
                    && let Ok(metadata) = serde_json::from_str::<serde_json::Value>(&row.metadata)
                {
                    message.status =
                        crate::storage::archived_history_status(&metadata, &message.chat).into();
                }
                let aliases = identities.aliases_json(&message.chat);
                let senders = identities.aliases_json(&message.sender);
                updates.push((
                    row.cursor,
                    message_payload(&message)?,
                    message,
                    aliases,
                    senders,
                ));
            }
            self.sql().run(move |conn| {
                conn.transaction::<_,diesel::result::Error,_>(|conn| {
                    for (rowid,payload,mut m,aliases,senders) in updates {
                        crate::message_actions::store_reaction(conn, account, &m)?;
                        crate::edits::store(conn, account, &m, &aliases, &senders)?;
                        diesel::sql_query("UPDATE brazap_messages SET payload=? WHERE rowid=?").bind::<Text,_>(payload).bind::<BigInt,_>(rowid).execute(conn)?;
                        if m.kind == "view_once" {
                            crate::storage::forget_view_once_media(conn, account, &aliases, &senders, &m.id)?;
                        }
                        if m.from_me && crate::storage::status_rank(&m.status)>2 {
                            diesel::sql_query("UPDATE brazap_messages SET status=? WHERE rowid=? AND status!='read'").bind::<Text,_>(&m.status).bind::<BigInt,_>(rowid).execute(conn)?;
                        }
                        if m.from_me {
                            crate::storage::apply_receipts(conn, account, &aliases, &m.id)?;
                        }
                        if m.visible(){
                            crate::edits::overlay(conn, account, &mut m, &aliases, &senders)?;
                            crate::storage::index_message(conn, account, &m)?;
                        }
                        else {diesel::sql_query("DELETE FROM brazap_message_search WHERE account=? AND chat=? AND sender=? AND id=?").bind::<BigInt,_>(account).bind::<Text,_>(&m.chat).bind::<Text,_>(&m.sender).bind::<Text,_>(&m.id).execute(conn)?;}
                    }Ok(())
                }).map_err(db_error)
            }).await?;
        }
        self.set_preference(marker.into(), "1".into()).await?;
        Ok(true)
    }

    pub async fn recover_archived_history(&self) -> Result<bool> {
        let recovered = self
            .preference("history_recovery_v3".into())
            .await?
            .is_some();
        let marker = "status_history_v1";
        if recovered && self.preference(marker.into()).await?.is_some() {
            return Ok(false);
        }
        let account = self.account as i64;
        let mut cursor = 0;
        let mut changed = false;
        loop {
            let chunk: Option<Chunk> = self.sql().read(move |conn| {
                if recovered {
                    return next_status_chunk(conn, account, cursor).map_err(db_error);
                }
                diesel::sql_query("SELECT rowid AS cursor,data FROM brazap_history WHERE +account=? AND stage=1 AND rowid>? ORDER BY rowid LIMIT 1")
                    .bind::<BigInt,_>(account).bind::<BigInt,_>(cursor).get_result(conn).optional().map_err(db_error)
            }).await?;
            let Some(chunk) = chunk else {
                break;
            };
            cursor = chunk.cursor;
            let history =
                tokio::task::spawn_blocking(move || decode_history(&chunk.data)).await??;
            if recovered {
                self.ingest_status_history(&history.status_v3_messages)
                    .await?;
                changed |= !history.status_v3_messages.is_empty();
            } else {
                crate::service::ingest_history(self, &history).await?;
                changed = true;
            }
        }
        if !recovered {
            self.set_preference("history_recovery_v3".into(), "1".into())
                .await?;
        }
        self.set_preference(marker.into(), "1".into()).await?;
        Ok(changed)
    }
}

pub(crate) fn decode_history(bytes: &[u8]) -> Result<wa::HistorySync> {
    use std::io::Read;
    let mut decoded = Vec::new();
    flate2::read::ZlibDecoder::new(bytes)
        .take(128 * 1024 * 1024 + 1)
        .read_to_end(&mut decoded)?;
    anyhow::ensure!(
        decoded.len() <= 128 * 1024 * 1024,
        "History chunk exceeds 128 MiB"
    );
    whatsapp_rust::waproto::codec::history_sync_decode(&decoded).context("Decode stored history")
}

impl crate::service::Service {
    pub async fn older_messages(&self, chat: String, cursor: MessageCursor) -> Result<MessagePage> {
        let chat = self.archive.canonical_chat(&chat).await?;
        let page = self
            .archive
            .message_page(chat.clone(), CHAT_PAGE_SIZE, Some(cursor.clone()))
            .await?;
        if !page.messages.is_empty() {
            return Ok(page);
        }
        if self.config.demo {
            return Ok(page);
        }
        // The phone expects a real message key for an on-demand history request.
        let anchor = if cursor.id.starts_with(CALL_LOG_PREFIX) {
            let Some(anchor) = self.archive.history_boundary(chat.clone()).await? else {
                return Ok(page);
            };
            anchor
        } else {
            cursor.clone()
        };
        let client = self.connected().await?;
        let result = self.fetch_older_history(&client, &chat, &anchor).await?;
        let mut page = self
            .archive
            .message_page(chat, CHAT_PAGE_SIZE, Some(cursor))
            .await?;
        if page.messages.is_empty() {
            page.notice=Some(match result {
                crate::history_prefetch::Fetched::Empty=>"The phone returned no older messages for this chat.",
                _=>"No older messages returned yet. Keep WhatsApp online on your phone and try again.",
            }.into());
        }
        Ok(page)
    }
}
