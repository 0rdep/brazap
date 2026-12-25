//! Status updates share the durable message/media archive but never the chat list.
use crate::{
    history::timeline_select,
    model::{Message, StatusUpdate, now},
    service::Service,
    storage::{Archive, MessageRow, db_error, project_message},
};
use anyhow::{Context, Result};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
};
use whatsapp_rust::prelude::wa;

pub(crate) const CHAT: &str = "status@broadcast";

const STATUS_LIFETIME: i64 = 24 * 60 * 60;

impl StatusUpdate {
    pub(crate) fn expires_at(&self) -> i64 {
        self.message.timestamp.saturating_add(STATUS_LIFETIME)
    }

    pub(crate) fn remaining(&self) -> std::time::Duration {
        let millis = self
            .expires_at()
            .saturating_mul(1000)
            .saturating_sub(chrono::Utc::now().timestamp_millis());
        std::time::Duration::from_millis(millis.max(0) as u64)
    }
}

/// Status updates kept in every snapshot (the status pane and its viewer).
const STATUS_LIMIT: usize = 500;

#[derive(QueryableByName)]
struct Viewed {
    #[diesel(sql_type=Text)]
    sender: String,
    #[diesel(sql_type=Text)]
    id: String,
}

impl Archive {
    pub(crate) async fn mark_status_views(
        &self,
        sender: Option<&str>,
        ids: &[String],
    ) -> Result<()> {
        let account = self.account as i64;
        let aliases = match sender {
            Some(sender) => self.identities().await?.aliases_json(sender),
            None => "[]".into(),
        };
        let ids = serde_json::to_string(ids)?;
        let when = now();
        self.sql().run(move |conn| {
            diesel::sql_query("INSERT OR IGNORE INTO brazap_status_views(account,sender,id,viewed_at) SELECT account,sender,id,? FROM brazap_messages WHERE account=? AND chat='status@broadcast' AND id IN (SELECT value FROM json_each(?)) AND (?='[]' OR sender IN (SELECT value FROM json_each(?)))")
                .bind::<BigInt,_>(when).bind::<BigInt,_>(account).bind::<Text,_>(ids).bind::<Text,_>(&aliases).bind::<Text,_>(&aliases).execute(conn).map_err(db_error)?;
            Ok(())
        }).await?;
        Ok(())
    }
    pub async fn next_audio(
        &self,
        chat: String,
        cursor: crate::model::MessageCursor,
    ) -> Result<Option<Message>> {
        let identities = self.chat_history_identities(&chat).await?;
        let account = self.account as i64;
        let sources = identities.aliases(&chat);
        let select = timeline_select();
        let rows: Vec<MessageRow> = self.sql().read(move |conn| {
            let mut rows=Vec::new();
            for source in sources {
            rows.extend(diesel::sql_query(format!("{select} WHERE m.account=? AND m.chat=? AND json_extract(m.payload,'$.kind')='audio' AND (m.timestamp,m.id,m.sender)>(?,?,?) AND NOT EXISTS(SELECT 1 FROM brazap_deletions d WHERE d.account=m.account AND d.chat=m.chat AND d.id=m.id) ORDER BY m.timestamp,m.id,m.sender LIMIT 1"))
                .bind::<BigInt,_>(account).bind::<Text,_>(source).bind::<BigInt,_>(cursor.timestamp).bind::<Text,_>(&cursor.id).bind::<Text,_>(&cursor.sender)
                .load::<MessageRow>(conn).map_err(db_error)?);
            } Ok(rows)
        }).await?;
        let next = rows
            .into_iter()
            .map(crate::search::decode)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .min_by(|a, b| (a.timestamp, &a.id, &a.sender).cmp(&(b.timestamp, &b.id, &b.sender)));
        Ok(next.map(|m| identities.message(m)))
    }

    /// Initial status sync arrives outside the regular conversations. Import
    /// it without generating notifications or sending read receipts.
    pub(crate) async fn ingest_status_history(
        &self,
        statuses: &[wa::WebMessageInfo],
    ) -> Result<()> {
        if statuses.is_empty() {
            return Ok(());
        }
        let identities = self.identities().await?;
        let mut rows = Vec::new();
        let mut viewed = std::collections::HashMap::<&str, Vec<String>>::new();
        for info in statuses {
            let (Some(key), Some(message)) = (info.key.as_option(), info.message.as_option())
            else {
                continue;
            };
            let Some(id) = key.id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            if key.remote_jid.as_deref().is_some_and(|jid| jid != CHAT) {
                continue;
            }
            let from_me = key.from_me.unwrap_or_default();
            let sender = key
                .participant
                .as_deref()
                .filter(|jid| !jid.is_empty())
                .or(info.participant.as_deref())
                .unwrap_or_default();
            if !from_me && (sender.is_empty() || identities.skips_archive(sender)) {
                continue;
            }
            let mut row = project_message(
                CHAT.into(),
                sender.into(),
                id.into(),
                from_me,
                info.message_timestamp.unwrap_or_default() as i64,
                message,
                String::new(),
                serde_json::to_string(info)?,
            );
            if from_me {
                row.view.status = crate::storage::history_status(info, CHAT).into();
            } else {
                row.view.sender_name = info.push_name.clone().unwrap_or_default();
                if matches!(
                    info.status,
                    Some(wa::web_message_info::Status::READ | wa::web_message_info::Status::PLAYED)
                ) {
                    viewed.entry(sender).or_default().push(id.to_owned());
                }
            }
            rows.push(row);
        }
        self.store_messages(rows, false).await?;
        for (sender, ids) in viewed {
            self.mark_status_views(Some(sender), &ids).await?;
        }
        Ok(())
    }

    /// Only active statuses, oldest first. Expiry never deletes archived data.
    pub async fn statuses(&self) -> Result<Vec<StatusUpdate>> {
        let account = self.account as i64;
        let rows: Vec<crate::storage::MessageRow> = self.sql().read(move |conn| {
            diesel::sql_query(format!("{} WHERE m.account=? AND m.chat='status@broadcast' AND m.timestamp>? AND json_extract(m.payload,'$.kind') IN ('text','image','video','audio') ORDER BY m.timestamp DESC,m.id DESC LIMIT {STATUS_LIMIT}", crate::storage::MESSAGE_SELECT))
                .bind::<BigInt,_>(account).bind::<BigInt,_>(now()-STATUS_LIFETIME).load(conn).map_err(db_error)
        }).await?;
        let identities = self.identities().await?;
        let mut updates = Vec::new();
        for row in rows.into_iter().rev() {
            let mut message = crate::search::decode(row)?;
            if identities.is_locked(&message.sender) {
                continue;
            }
            if message.from_me {
                message.sender_name = "My status".into();
            } else {
                let (name, phone) = identities.person(&message.sender, &message.sender_name);
                message.sender_name = name;
                message.sender_phone = phone;
            }
            updates.push(StatusUpdate {
                message,
                viewed: false,
            });
        }
        if updates.is_empty() {
            return Ok(updates);
        }
        // The primary key includes the sender. Looking up just IDs scans
        // every status ever viewed by this account, even beyond STATUS_LIMIT.
        let keys = serde_json::to_string(
            &updates
                .iter()
                .map(|u| (&u.message.sender, &u.message.id))
                .collect::<Vec<_>>(),
        )?;
        let viewed: Vec<Viewed> = self
            .sql()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT v.sender,v.id FROM json_each(?) k CROSS JOIN brazap_status_views v
                 WHERE v.account=? AND v.sender=json_extract(k.value,'$[0]')
                   AND v.id=json_extract(k.value,'$[1]')",
                )
                .bind::<Text, _>(keys)
                .bind::<BigInt, _>(account)
                .load(conn)
                .map_err(db_error)
            })
            .await?;
        // History and live delivery can use different aliases for one sender.
        let viewed: std::collections::HashSet<_> = viewed
            .into_iter()
            .map(|v| (identities.canonical(&v.sender), v.id))
            .collect();
        let mut seen = std::collections::HashSet::new();
        updates.retain_mut(|u| {
            let key = (
                identities.canonical(&u.message.sender),
                u.message.id.clone(),
            );
            u.viewed = viewed.contains(&key);
            seen.insert(key)
        });
        Ok(updates)
    }
}

impl Service {
    pub async fn reply_status(
        &self,
        sender: String,
        id: String,
        text: String,
        message_id: String,
    ) -> Result<Message> {
        let update = self
            .archive
            .statuses()
            .await?
            .into_iter()
            .find(|s| s.message.sender == sender && s.message.id == id)
            .context("This status has expired or is unavailable")?;
        anyhow::ensure!(
            !update.message.from_me,
            "You cannot reply to your own status"
        );
        anyhow::ensure!(
            update.message.deleted_at.is_none(),
            "This status was deleted"
        );
        let jid: whatsapp_rust::Jid = sender.parse()?;
        anyhow::ensure!(
            matches!(jid.server.as_str(), "s.whatsapp.net" | "lid"),
            "This status does not accept replies"
        );
        self.send_text_with_source(
            sender,
            text,
            Some(update.message.cursor()),
            Some(CHAT.into()),
            message_id,
            None,
            Vec::new(),
            false,
        )
        .await
    }

    pub async fn view_status(
        self: &std::sync::Arc<Self>,
        sender: String,
        id: String,
    ) -> Result<()> {
        let status = self
            .archive
            .statuses()
            .await?
            .into_iter()
            .find(|s| s.message.sender == sender && s.message.id == id)
            .context("This status has expired or is unavailable")?;
        if status.viewed {
            return Ok(());
        }
        self.archive
            .mark_status_views(Some(&sender), std::slice::from_ref(&id))
            .await?;
        self.changed();
        if !status.message.from_me
            && self.settings.read().await.privacy.send_read_receipts
            && let Ok(client) = self.connected().await
        {
            tokio::spawn(async move {
                let result = async {
                    client
                        .mark_as_read(&CHAT.parse()?, Some(&sender.parse()?), &[id.as_str()])
                        .await
                }
                .await;
                if let Err(error) = result {
                    log::debug!("Could not send status view receipt: {error}");
                }
            });
        }
        Ok(())
    }
}
