use crate::{
    model::now,
    storage::{Archive, db_error},
};
use anyhow::{Result, ensure};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
};
use whatsapp_rust::prelude::wa;

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type=BigInt)]
    value: i64,
}

#[derive(Debug)]
pub(crate) struct ChatLock {
    pub(crate) jid: String,
    pub(crate) locked: bool,
    pub(crate) changed_at: i64,
}

fn store_lock(conn: &mut SqliteConnection, account: i64, lock: &ChatLock) -> QueryResult<usize> {
    diesel::sql_query("INSERT INTO brazap_chat_locks(account,jid,locked,changed_at) VALUES(?,?,?,?) ON CONFLICT(account,jid) DO UPDATE SET locked=excluded.locked,changed_at=excluded.changed_at WHERE excluded.changed_at>=brazap_chat_locks.changed_at")
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(&lock.jid)
        .bind::<BigInt, _>(i64::from(lock.locked))
        .bind::<BigInt, _>(lock.changed_at)
        .execute(conn)
}

fn note_visibility(conn: &mut SqliteConnection, account: i64, jid: &str) -> QueryResult<usize> {
    diesel::sql_query(
        "INSERT OR IGNORE INTO brazap_chat_locks(account,jid,locked,changed_at) VALUES(?,?,0,0)",
    )
    .bind::<BigInt, _>(account)
    .bind::<Text, _>(jid)
    .execute(conn)
}

pub(crate) fn mark_complete(
    conn: &mut SqliteConnection,
    account: i64,
    chat: &str,
    reason: &str,
) -> QueryResult<usize> {
    diesel::sql_query("INSERT INTO brazap_history_complete(account,chat,completed_at,reason) VALUES(?,?,?,?) ON CONFLICT(account,chat) DO UPDATE SET completed_at=excluded.completed_at,reason=excluded.reason")
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(chat)
        .bind::<BigInt, _>(now())
        .bind::<Text, _>(reason)
        .execute(conn)
}

impl Archive {
    /// Commits which chats of a history chunk are locked, and the phone/LID
    /// pairs a lock may apply through. Nothing else of the chunk may be stored
    /// before this, so no message of a chat it locks is ever readable.
    /// Returns the pairs the library has yet to learn.
    pub(crate) async fn store_history_visibility(
        &self,
        history: &wa::HistorySync,
    ) -> Result<Vec<(String, String)>> {
        let account = self.account as i64;
        let links = crate::identity::history_links(history);
        let chats: Vec<_> = history
            .conversations
            .iter()
            .map(|chat| (chat.id.clone(), chat.locked))
            .collect();
        if links.is_empty() && chats.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .sql()
            .run(move |conn| {
                conn.transaction(|conn| {
                    let mut unlearned = Vec::new();
                    for (lid, phone) in links {
                        if crate::identity::store_history_link(conn, account, &lid, &phone)? {
                            unlearned.push((lid, phone));
                        }
                    }
                    for (jid, locked) in chats {
                        match locked {
                            Some(locked) => store_lock(
                                conn,
                                account,
                                &ChatLock {
                                    jid,
                                    locked,
                                    changed_at: 0,
                                },
                            )?,
                            None => note_visibility(conn, account, &jid)?,
                        };
                    }
                    Ok(unlearned)
                })
                .map_err(db_error)
            })
            .await?)
    }

    pub(crate) async fn set_chat_locked(&self, jid: String, locked: bool, at: i64) -> Result<()> {
        self.store_chat_locks(vec![ChatLock {
            jid,
            locked,
            changed_at: at,
        }])
        .await
    }

    pub(crate) async fn store_chat_locks(&self, locks: Vec<ChatLock>) -> Result<()> {
        let account = self.account as i64;
        self.sql()
            .run(move |conn| {
                conn.transaction(|conn| {
                    for lock in locks {
                        store_lock(conn, account, &lock)?;
                    }
                    Ok(())
                })
                .map_err(db_error)
            })
            .await?;
        Ok(())
    }
    pub(crate) async fn note_history_visibility(&self, jid: String) -> Result<()> {
        let account = self.account as i64;
        self.sql()
            .run(move |conn| {
                note_visibility(conn, account, &jid).map_err(db_error)?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub(crate) async fn chat_visibility_known(&self, chat: &str) -> Result<bool> {
        let account = self.account as i64;
        let aliases = self.identities().await?.aliases_json(chat);
        let count:Count=self.sql().read(move|conn| {
            diesel::sql_query("SELECT COUNT(*) AS value FROM brazap_chat_locks WHERE account=? AND jid IN (SELECT value FROM json_each(?))")
                .bind::<BigInt,_>(account).bind::<Text,_>(aliases).get_result(conn).map_err(db_error)
        }).await?;
        Ok(count.value > 0)
    }

    pub(crate) async fn allow_chat(&self, chat: &str) -> Result<()> {
        self.unlocked_chat_identities(chat).await?;
        Ok(())
    }
    pub(crate) async fn chat_history_identities(
        &self,
        chat: &str,
    ) -> Result<std::sync::Arc<crate::identity::Identities>> {
        let identities = self.unlocked_chat_identities(chat).await?;
        ensure!(
            identities.canonical(chat) != crate::stories::CHAT,
            "Use the status viewer or list_statuses for status updates"
        );
        Ok(identities)
    }
    async fn unlocked_chat_identities(
        &self,
        chat: &str,
    ) -> Result<std::sync::Arc<crate::identity::Identities>> {
        let identities = self.identities().await?;
        ensure!(
            !identities.is_locked(chat),
            "This conversation is locked on WhatsApp and is excluded from Brazap."
        );
        Ok(identities)
    }
    pub(crate) async fn history_is_complete(&self, chat: &str) -> Result<bool> {
        let aliases = self.chat_aliases(chat).await?;
        let aliases = serde_json::to_string(&aliases)?;
        let account = self.account as i64;
        let count:Count=self.sql().read(move|conn| {
            diesel::sql_query("SELECT COUNT(*) AS value FROM brazap_history_complete WHERE account=? AND chat IN (SELECT value FROM json_each(?))")
                .bind::<BigInt,_>(account).bind::<Text,_>(aliases).get_result(conn).map_err(db_error)
        }).await?;
        Ok(count.value > 0)
    }
    pub(crate) async fn was_auto_prefetched(&self, chat: &str) -> Result<bool> {
        let aliases = serde_json::to_string(&self.chat_aliases(chat).await?)?;
        let account = self.account as i64;
        let count: Count=self.sql().read(move |conn| {
            diesel::sql_query("SELECT COUNT(*) AS value FROM brazap_history_prefetched WHERE account=? AND chat IN (SELECT value FROM json_each(?))")
                .bind::<BigInt,_>(account).bind::<Text,_>(aliases).get_result(conn).map_err(db_error)
        }).await?;
        Ok(count.value > 0)
    }
    pub(crate) async fn mark_auto_prefetched(&self, chat: &str) -> Result<()> {
        let account = self.account as i64;
        let chat = chat.to_owned();
        self.sql().run(move|conn| {
            diesel::sql_query("INSERT OR IGNORE INTO brazap_history_prefetched(account,chat,completed_at) VALUES(?,?,?)")
                .bind::<BigInt,_>(account).bind::<Text,_>(chat).bind::<BigInt,_>(now()).execute(conn).map_err(db_error)?;
            Ok(())
        }).await?;
        Ok(())
    }

    pub(crate) async fn complete_history(&self, chat: String, reason: &str) -> Result<()> {
        let (account, reason) = (self.account as i64, reason.to_owned());
        self.sql()
            .run(move |conn| {
                mark_complete(conn, account, &chat, &reason).map_err(db_error)?;
                Ok(())
            })
            .await?;
        Ok(())
    }
}
