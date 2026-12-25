use crate::{
    model::{Chat, Message, MessageCursor, SearchHit, SearchResults},
    storage::{Archive, CountRow, MESSAGE_SELECT, MessageRow, db_error, display_identity},
};
use anyhow::Result;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
    sqlite::SqliteConnection,
};

#[derive(QueryableByName)]
struct NamedIdentity {
    #[diesel(sql_type=Text)]
    jid: String,
    #[diesel(sql_type=Text)]
    name: String,
}

pub(crate) fn decode(row: MessageRow) -> Result<Message> {
    let mut message: Message = serde_json::from_str(&row.payload)?;
    crate::edits::apply_row(&mut message, row.edit.as_deref());
    message.deleted_at = row.deleted_at;
    if row.deleted_at.is_some() && row.retain_deleted == 0 {
        message.text = "This message was deleted".into();
        message.edited = false;
        message.edited_at = None;
        message.mentions.clear();
        message.link_preview = None;
        message.kind = "text".into();
        message.title.clear();
        message.footer.clear();
        message.file_name = None;
        message.actions.clear();
        message.quote = None;
    }
    message.status = row.status;
    message.has_media = row.has_media != 0;
    message.reactions = serde_json::from_str(&row.reactions)?;
    message.transcript = row
        .transcript
        .as_deref()
        .and_then(|value| serde_json::from_str(value).ok());
    if message.kind == "view_once" {
        // Bytes or a transcript kept before the message was known to be view once.
        message.has_media = false;
        message.transcript = None;
    }
    if !message.from_me {
        message.sender_photo_version = row.sender_photo_version;
        (message.sender_name, message.sender_phone) =
            display_identity(&message.sender, &row.sender_name, &row.sender_phone);
    }
    Ok(message)
}

/// Lower case without accents, so "fam" finds "Família".
pub(crate) fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// Messages that may contain the two-character query ?1, as rowids: a run of three
/// characters in the text index starts with it, or the text ends with it. See
/// migration 036. Callers still check the text itself.
fn pair_hits(union: &str) -> String {
    format!(
        "SELECT doc AS rowid FROM brazap_message_terms WHERE term>=?1 AND term<=?1||char(0x10ffff)
         {union} SELECT rowid FROM brazap_message_search INDEXED BY brazap_message_search_ends
         WHERE (substr(text,-1)!=' ' OR instr(text,char(0))>0)
           AND CASE WHEN instr(text,char(0))>0 THEN '' ELSE substr(text,-2) END IN (?1,'')"
    )
}

impl Archive {
    /// The chat list in its usual order, kept to one kind of conversation and to names
    /// or phone numbers that match. Filters what [`Archive::chats`] returns, so locked
    /// chats are already gone and aliases merged.
    pub async fn matching_chats(
        &self,
        query: Option<&str>,
        kind: Option<crate::model::ChatKind>,
    ) -> Result<Vec<Chat>> {
        let mut chats = self.chats().await?;
        if let Some(kind) = kind {
            chats.retain(|c| kind.includes(c));
        }
        if let Some(query) = query {
            let query = fold(query.trim());
            let digits: String = query.chars().filter(char::is_ascii_digit).collect();
            chats.retain(|c| {
                fold(&c.name).contains(&query) || (digits.len() >= 3 && c.phone.contains(&digits))
            });
        }
        Ok(chats)
    }

    pub async fn search(
        &self,
        query: String,
        chat: Option<String>,
        before: Option<MessageCursor>,
        kind: Option<crate::model::ChatKind>,
    ) -> Result<SearchResults> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Ok(SearchResults::default());
        }
        self.with_identities(self.search_matches(query, chat, before, kind))
            .await?
    }

    async fn search_matches(
        &self,
        query: String,
        chat: Option<String>,
        before: Option<MessageCursor>,
        kind: Option<crate::model::ChatKind>,
    ) -> Result<SearchResults> {
        let identities = self.identities().await?;
        if let Some(chat) = &chat {
            self.allow_chat(chat).await?;
        }
        let scope = chat.as_deref().map(|jid| identities.aliases_json(jid));
        let mut all = self.chat_rows(scope).await?;
        if let Some(chat) = &chat {
            all.retain(|c| c.matches_jid(chat));
        } else if let Some(kind) = kind {
            // A screen's search stays within its own kind of conversation.
            all.retain(|c| kind.includes(c));
        }
        if all.is_empty() {
            return Ok(SearchResults::default());
        }
        let account = self.account as i64;
        let names = if chat.is_none() {
            self.sql().read(move|conn| {
            diesel::sql_query("SELECT jid,name FROM brazap_chats WHERE account=? UNION ALL SELECT jid,name FROM brazap_contacts WHERE account=? UNION ALL SELECT jid,name FROM brazap_saved_contacts WHERE account=?")
                .bind::<BigInt,_>(account).bind::<BigInt,_>(account).bind::<BigInt,_>(account).load::<NamedIdentity>(conn).map_err(db_error)
        }).await?
        } else {
            Vec::new()
        };
        let matching_names: std::collections::HashSet<_> = names
            .into_iter()
            .filter(|n| n.name.to_lowercase().contains(&query))
            .map(|n| identities.canonical(&n.jid))
            .collect();
        let digits: String = query.chars().filter(|c| c.is_ascii_digit()).collect();
        let chats = all
            .iter()
            .filter(|c| {
                chat.is_none()
                    && (c.name.to_lowercase().contains(&query)
                        || matching_names.contains(&c.jid)
                        || (!digits.is_empty() && digits.len() >= 3 && c.phone.contains(&digits)))
            })
            .cloned()
            .collect();
        let text_query = query.clone();
        // Filter hidden chats before LIMIT, and resolve expensive names, receipts
        // and media metadata only for the small set of matching message keys.
        let allowed = serde_json::to_string(
            &all.iter()
                .flat_map(|c| identities.aliases(&c.jid))
                .collect::<Vec<_>>(),
        )?;
        let cursor = before.unwrap_or(MessageCursor {
            timestamp: i64::MAX,
            id: String::new(),
            sender: String::new(),
        });
        // The text index has no NUL, and stores U+FFFE and U+FFFF as U+FFFD.
        let pair = query.chars().count() == 2 && !query.contains(['\0', '\u{fffe}', '\u{ffff}']);
        let indexed = pair || query.chars().count() >= 3 && !query.contains('\0');
        let term = if pair {
            query.clone()
        } else {
            format!("\"{}\"", query.replace('"', "\"\""))
        };
        let scoped = chat.is_some();
        let rows: Vec<MessageRow> = self.sql().read(move |conn| {
            const CANDIDATES: i64 = 401;
            // Text index hits worth sorting; more would make a common word slower.
            const MAX_HITS: i64 = 20_000;
            // Either read every hit from the text index and sort them, or walk the
            // messages newest first until a page fills. The walk reads about
            // CANDIDATES/hits of all messages, or every one when hits are rare or
            // in other chats, and one hit costs about two steps of the walk.
            let count_hits = |conn: &mut SqliteConnection, limit: i64| {
                let hits = if pair {
                    format!("({})", pair_hits("UNION ALL"))
                } else {
                    "brazap_message_fts WHERE brazap_message_fts MATCH ?1".into()
                };
                diesel::sql_query(format!(
                    "SELECT count(*) AS count FROM (SELECT 1 FROM {hits} LIMIT {limit})"
                ))
                .bind::<Text, _>(&term)
                .get_result::<CountRow>(conn)
                .map(|row| row.count)
                .map_err(db_error)
            };
            let mut hits = 0;
            let mut messages = 0;
            let sparse = if indexed {
                hits = count_hits(conn, MAX_HITS + 1)?;
                let worth = hits.max(hits * hits * 2 / CANDIDATES);
                messages = if scoped {
                    diesel::sql_query(
                        "SELECT count(*) AS count FROM (SELECT 1 FROM json_each(?) alias
                         CROSS JOIN brazap_messages m INDEXED BY brazap_messages_timeline
                         WHERE m.account=? AND m.chat=alias.value LIMIT ?)",
                    )
                    .bind::<Text, _>(&allowed)
                    .bind::<BigInt, _>(account)
                    .bind::<BigInt, _>(worth)
                    .get_result::<CountRow>(conn)
                } else {
                    // The newest rowid is close enough, and does not count a large table.
                    diesel::sql_query(
                        "SELECT COALESCE(MAX(rowid),0) AS count FROM brazap_message_search",
                    )
                    .get_result::<CountRow>(conn)
                }
                .map_err(db_error)?
                .count;
                hits <= MAX_HITS && worth <= messages
            } else {
                false
            };
            let page = |conn: &mut SqliteConnection, sparse: bool, since: i64| {
                // In one chat, stop as soon as its page fills.
                let timeline = scoped && !sparse;
                let pairs;
                let (from, predicate) = if sparse && pair {
                    pairs = format!("({}) hit CROSS JOIN brazap_message_search s ON s.rowid=hit.rowid
                      CROSS JOIN brazap_messages candidate ON candidate.account=s.account AND candidate.chat=s.chat
                          AND candidate.sender=s.sender AND candidate.id=s.id", pair_hits("UNION"));
                    (pairs.as_str(), "?1 != ''")
                } else if sparse {
                    ("brazap_message_fts CROSS JOIN brazap_message_search s ON s.rowid=brazap_message_fts.rowid
                      CROSS JOIN brazap_messages candidate ON candidate.account=s.account AND candidate.chat=s.chat
                          AND candidate.sender=s.sender AND candidate.id=s.id", "brazap_message_fts MATCH ?1")
                } else if timeline {
                    ("brazap_messages candidate INDEXED BY brazap_messages_timeline CROSS JOIN brazap_message_search s
                      ON candidate.account=s.account AND candidate.chat=s.chat
                          AND candidate.sender=s.sender AND candidate.id=s.id", "?1 != ''")
                } else {
                    ("brazap_messages candidate INDEXED BY brazap_messages_search_order JOIN brazap_message_search s
                      ON candidate.account=s.account AND candidate.chat=s.chat
                          AND candidate.sender=s.sender AND candidate.id=s.id", "?1 != ''")
                };
                let scope = if timeline {
                    "candidate.chat=alias.value"
                } else if sparse {
                    // Skip hits in other chats before looking up their messages.
                    "s.chat IN (SELECT value FROM json_each(?3))"
                } else {
                    "candidate.chat IN (SELECT value FROM json_each(?3))"
                };
                let mut hits = format!(
                    "SELECT candidate.rowid AS message_rowid FROM {from}
                     WHERE {predicate} AND candidate.account=?2 AND {scope} AND instr(s.text,?4)>0
                       AND (candidate.timestamp,candidate.id,candidate.sender)<(?5,?6,?7)
                       AND candidate.timestamp>=?8
                     ORDER BY candidate.timestamp DESC,candidate.id DESC,candidate.sender DESC LIMIT {CANDIDATES}"
                );
                if timeline {
                    // Apply LIMIT to each address before merging. An IN over phone
                    // and LID would sort every match in a long conversation.
                    hits = format!(
                        "SELECT m.rowid AS message_rowid FROM json_each(?3) alias
                         CROSS JOIN brazap_messages m WHERE m.rowid IN ({hits})
                         ORDER BY m.timestamp DESC,m.id DESC,m.sender DESC LIMIT {CANDIDATES}"
                    );
                }
                diesel::sql_query(format!(
                    "WITH hits AS MATERIALIZED ({hits}) {MESSAGE_SELECT}
                     WHERE m.rowid IN (SELECT message_rowid FROM hits)
                     ORDER BY m.timestamp DESC,m.id DESC,m.sender DESC"
                ))
                .bind::<Text, _>(&term)
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(&allowed)
                .bind::<Text, _>(&query)
                .bind::<BigInt, _>(cursor.timestamp)
                .bind::<Text, _>(&cursor.id)
                .bind::<Text, _>(&cursor.sender)
                .bind::<BigInt, _>(since)
                .load::<MessageRow>(conn)
                .map_err(db_error)
            };
            if indexed && !sparse && !scoped {
                // The hits may all be old. Walk twice as far as evenly spread ones
                // need; if the page is not full, read the index unless it holds more
                // than half of the messages.
                let since = diesel::sql_query(format!(
                    "SELECT timestamp AS count FROM brazap_messages INDEXED BY brazap_messages_search_order
                     WHERE account=? AND (timestamp,id,sender)<(?,?,?)
                     ORDER BY timestamp DESC,id DESC,sender DESC LIMIT 1 OFFSET {}",
                    2 * CANDIDATES * messages / hits
                ))
                .bind::<BigInt, _>(account)
                .bind::<BigInt, _>(cursor.timestamp)
                .bind::<Text, _>(&cursor.id)
                .bind::<Text, _>(&cursor.sender)
                .get_result::<CountRow>(conn)
                .optional()
                .map_err(db_error)?;
                if let Some(since) = since {
                    let rows = page(conn, false, since.count)?;
                    if rows.len() as i64 == CANDIDATES {
                        return Ok(rows);
                    }
                    let half = messages / 2;
                    let sparse = count_hits(conn, half + 1)? <= half;
                    return page(conn, sparse, i64::MIN);
                }
            }
            page(conn, sparse, i64::MIN)
        }).await?;
        let mut messages = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut next = None;
        for row in rows {
            let message = identities.message(decode(row)?);
            if identities.is_locked(&message.chat) {
                continue;
            }
            let author = if message.chat.ends_with("@g.us") {
                identities.canonical(&message.sender)
            } else {
                message.from_me.to_string()
            };
            if !seen.insert((message.chat.clone(), message.id.clone(), author)) {
                continue;
            }
            if messages.len() == 100 {
                next = messages.last().map(|hit: &SearchHit| hit.message.cursor());
                break;
            }
            if let Some(chat) = all.iter().find(|c| c.jid == message.chat) {
                messages.push(SearchHit {
                    chat: chat.clone(),
                    excerpt: excerpt(&message, &text_query),
                    message,
                });
            }
        }
        Ok(SearchResults {
            chats,
            messages,
            next,
        })
    }
}

fn excerpt(message: &Message, query: &str) -> String {
    let transcript = message
        .transcript
        .as_ref()
        .filter(|t| t.status == "done")
        .map_or("", |t| t.text.as_str());
    let text = format!(
        "{} {} {} {} {}",
        message.title,
        message.text,
        message.footer,
        message.file_name.as_deref().unwrap_or(""),
        transcript
    );
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = text.to_lowercase();
    let pos = lower
        .find(query)
        .map(|i| lower[..i].chars().count())
        .unwrap_or(0);
    let start = pos.saturating_sub(35);
    let count = text.chars().count();
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        text.chars().skip(start).take(150).collect::<String>(),
        if count > start + 150 { "…" } else { "" }
    )
}
