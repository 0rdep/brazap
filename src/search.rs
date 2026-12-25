use crate::{
    model::{Chat, Message, MessageCursor, SearchHit, SearchResults},
    storage::{Archive, MESSAGE_SELECT, MessageRow, db_error, display_identity},
};
use anyhow::Result;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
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
        let indexed = query.chars().count() >= 3 && !query.contains('\0');
        let phrase = format!("\"{}\"", query.replace('"', "\"\""));
        let scoped = chat.is_some();
        let rows: Vec<MessageRow> = self.sql().read(move |conn| {
            // Stop probing the account-wide trigram index after one page.
            // For sparse hits, force FTS first: otherwise SQLite can scan the
            // entire account in timestamp order even on a miss.
            const CANDIDATES: usize = 401;
            let sparse = if indexed {
                #[derive(QueryableByName)]
                struct Plan {
                    #[diesel(sql_type = diesel::sql_types::Bool)]
                    sparse: bool,
                }
                diesel::sql_query(format!(
                    "SELECT NOT EXISTS (SELECT 1 FROM brazap_message_fts
                     WHERE brazap_message_fts MATCH ? LIMIT 1 OFFSET {}) AS sparse",
                    CANDIDATES - 1
                ))
                .bind::<Text, _>(&phrase)
                .get_result::<Plan>(conn)
                .map_err(db_error)?.sparse
            } else {
                false
            };
            // For common terms in one chat, stop as soon as its page fills.
            // Leave the planner free to use timestamp order for global hits.
            let timeline = scoped && !sparse;
            let (from, predicate) = if sparse {
                ("brazap_message_fts CROSS JOIN brazap_message_search s ON s.rowid=brazap_message_fts.rowid
                  CROSS JOIN brazap_messages candidate ON candidate.account=s.account AND candidate.chat=s.chat
                      AND candidate.sender=s.sender AND candidate.id=s.id", "brazap_message_fts MATCH ?1")
            } else if timeline {
                ("brazap_messages candidate INDEXED BY brazap_messages_timeline CROSS JOIN brazap_message_search s
                  ON candidate.account=s.account AND candidate.chat=s.chat
                      AND candidate.sender=s.sender AND candidate.id=s.id", "?1 != ''")
            } else if indexed {
                ("brazap_message_fts JOIN brazap_message_search s ON s.rowid=brazap_message_fts.rowid
                  JOIN brazap_messages candidate ON candidate.account=s.account AND candidate.chat=s.chat
                      AND candidate.sender=s.sender AND candidate.id=s.id", "brazap_message_fts MATCH ?1")
            } else {
                ("brazap_messages candidate INDEXED BY brazap_messages_search_order JOIN brazap_message_search s
                  ON candidate.account=s.account AND candidate.chat=s.chat
                      AND candidate.sender=s.sender AND candidate.id=s.id", "?1 != ''")
            };
            let scope = if timeline {
                "candidate.chat=alias.value"
            } else {
                "candidate.chat IN (SELECT value FROM json_each(?3))"
            };
            let mut hits = format!(
                "SELECT candidate.rowid AS message_rowid FROM {from}
                 WHERE {predicate} AND candidate.account=?2 AND {scope} AND instr(s.text,?4)>0
                   AND (candidate.timestamp,candidate.id,candidate.sender)<(?5,?6,?7)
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
            .bind::<Text, _>(phrase)
            .bind::<BigInt, _>(account)
            .bind::<Text, _>(allowed)
            .bind::<Text, _>(query)
            .bind::<BigInt, _>(cursor.timestamp)
            .bind::<Text, _>(cursor.id)
            .bind::<Text, _>(cursor.sender)
            .load(conn)
            .map_err(db_error)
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
