//! Desktop operations with a stable identity across transport reconnects.
//! The server is the authority for completed operations. An RPC timeout does
//! not mean that the send failed.
use crate::{
    model::{Phase, now},
    service::Service,
    storage::{Archive, db_error},
};
use anyhow::{Context, Result, ensure};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Nullable, Text},
};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

#[derive(QueryableByName)]
struct Row {
    #[diesel(sql_type=Text)]
    state: String,
    #[diesel(sql_type=Nullable<Text>)]
    body: Option<String>,
    #[diesel(sql_type=BigInt)]
    attempts: i64,
    #[diesel(sql_type=BigInt)]
    due: i64,
}

const SESSION: &str = "delivery_session_v1";

pub(crate) async fn session(archive: &Archive, restored: bool) -> Result<String> {
    let saved = archive.preference(SESSION.into()).await?;
    let scope = if restored && let Some(saved) = saved.filter(|s| !s.is_empty()) {
        saved
    } else {
        let scope = uuid::Uuid::new_v4().to_string();
        archive
            .set_preference(SESSION.into(), scope.clone())
            .await?;
        scope
    };
    let keep = scope.clone();
    archive
        .sql()
        .run(move |db| {
            diesel::sql_query("DELETE FROM brazap_delivery WHERE scope<>?")
                .bind::<Text, _>(keep)
                .execute(db)
                .map_err(db_error)?;
            Ok(())
        })
        .await?;
    Ok(scope)
}

impl Service {
    pub(crate) async fn delivery_scope(&self) -> Option<String> {
        let connection = self.connection.read().await;
        if !connection.has_session
            || connection.initial_sync
            || self.logout_in_progress.load(Ordering::Acquire)
        {
            return None;
        }
        Some(self.delivery_session.read().await.clone())
    }

    pub(crate) async fn rotate_delivery_session(&self) -> Result<()> {
        *self.delivery_session.write().await = session(&self.archive, false).await?;
        Ok(())
    }

    pub(crate) fn resume_delivery(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(service) = weak.upgrade() else {
                    return;
                };
                if service.stopping.load(Ordering::Acquire) {
                    return;
                }
                if let Err(e) = service.drain_delivery().await {
                    log::warn!("Delivery recovery: {e:#}");
                }
                let wake = service.delivery_wake.clone();
                drop(service);
                tokio::select! {
                    _=wake.notified()=>{},
                    _=tokio::time::sleep(std::time::Duration::from_secs(30))=>{}
                }
            }
        });
    }

    async fn delivery_ready(&self) -> bool {
        self.config.demo
            || ((self.chat_locks_ready.load(Ordering::Acquire)
                || self.notifications_ready.load(Ordering::Acquire))
                && self.connection.read().await.phase == Phase::Connected)
    }

    async fn drain_delivery(self: &Arc<Self>) -> Result<()> {
        if !self.delivery_ready().await {
            return Ok(());
        }
        let Some(scope) = self.delivery_scope().await else {
            return Ok(());
        };
        let rows=self.archive.sql().read(move|db|{
            diesel::sql_query("SELECT state,body,attempts,due FROM brazap_delivery d WHERE scope=? AND state IN ('queued','working') AND body IS NOT NULL AND due<=? AND NOT EXISTS(SELECT 1 FROM brazap_delivery p WHERE p.scope=d.scope AND p.chat=d.chat AND p.state IN ('queued','working') AND p.body IS NOT NULL AND p.seq<d.seq) ORDER BY seq LIMIT 32")
                .bind::<Text,_>(scope).bind::<BigInt,_>(now()).load::<Row>(db).map_err(db_error)
        }).await?;
        for row in rows {
            if let Some(body) = row.body {
                let request = serde_json::from_str(&body)?;
                if let Err(e) = self.deliver(request).await {
                    log::debug!("Deferred operation: {e:#}");
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn delivery_status(&self, request: Value) -> Result<Value> {
        let scope = request["scope"].as_str().context("Missing session")?;
        ensure!(
            self.delivery_scope().await.as_deref() == Some(scope),
            "Account changed"
        );
        let chat = request["chat"].as_str().context("Missing destination")?;
        let op = request["op"].as_str().context("Missing operation")?;
        let saved = self.archive.outgoing_view(chat, op).await?;
        if saved
            .as_ref()
            .is_some_and(|m| crate::outbox::confirmed(&m.status))
        {
            return Ok(json!({"state":"done","message":saved}));
        }
        let (scope, chat, op) = (scope.to_owned(), chat.to_owned(), op.to_owned());
        let row=self.archive.sql().read(move|db|{
            diesel::sql_query("SELECT state,body,attempts,due FROM brazap_delivery WHERE scope=? AND chat=? AND op=?")
                .bind::<Text,_>(scope).bind::<Text,_>(chat).bind::<Text,_>(op).get_result::<Row>(db).optional().map_err(db_error)
        }).await?;
        if let Some(row) = row {
            if row.state == "failed" || row.state == "done" {
                return Ok(json!({"state":row.state,"message":saved}));
            }
            if row.due > now() {
                return Ok(json!({"state":"waiting"}));
            }
        }
        Ok(json!({"state":if self.delivery_ready().await {"upload"}else{"waiting"}}))
    }

    pub(crate) async fn deliver(self: &Arc<Self>, request: Value) -> Result<Value> {
        let op =
            crate::outbox::checked_id(request["op"].as_str().context("Missing operation")?.into())?;
        let scope = request["scope"]
            .as_str()
            .context("Missing session")?
            .to_owned();
        ensure!(
            self.delivery_scope().await.as_ref() == Some(&scope),
            "Account changed"
        );
        let name = request["name"].as_str().context("Missing operation name")?;
        let mut args = request["arguments"].clone();
        let chat = args["chat"]
            .as_str()
            .context("Missing destination")?
            .to_owned();

        let media = matches!(name, "send_attachment" | "send_voice");
        let outgoing = matches!(name, "send_message" | "send_sticker" | "start_album") || media;
        ensure!(
            outgoing || matches!(name, "react_message" | "edit_message"),
            "Unsupported operation"
        );
        if outgoing {
            let id = args["message_id"]
                .as_str()
                .or_else(|| args["identity"]["message_id"].as_str());
            ensure!(id == Some(op.as_str()), "Invalid outgoing identity");
        }
        let message_id = op.clone();
        let op = if name == "send_message"
            && let Some(token) = args["retry_attempt"].as_str()
        {
            format!("{}-{}", op, uuid::Uuid::parse_str(token)?)
        } else {
            op
        };
        // Serialize only one conversation. The regular text send lock uses
        // a distinct key as it is also acquired by the MCP send path.
        let lock = {
            let key = (self.archive.canonical_chat(&chat).await?, String::new());
            let mut locks = self.outbox_locks.lock().await;
            locks.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(key, Arc::downgrade(&lock));
                lock
            }
        };
        let _guard = lock.lock().await;
        ensure!(
            self.delivery_scope().await.as_ref() == Some(&scope),
            "Account changed"
        );
        if let Err(error) = self.archive.allow_chat(&chat).await {
            self.set_delivery(&scope, &op, "failed", 0).await?;
            return Err(error);
        }
        let (session, id, dest) = (scope.clone(), op.clone(), chat.clone());
        // The path is an ephemeral bridge upload. Its durable source stays on
        // the desktop, never a path to be re-opened by a future server process.
        let body = (!media).then(|| request.to_string());
        let row=self.archive.sql().run(move|db|{
            diesel::sql_query("INSERT OR IGNORE INTO brazap_delivery(scope,op,chat,body,state) VALUES(?,?,?,?,'queued')")
                .bind::<Text,_>(&session).bind::<Text,_>(&id).bind::<Text,_>(&dest).bind::<Nullable<Text>,_>(body).execute(db).map_err(db_error)?;
            diesel::sql_query("SELECT state,body,attempts,due FROM brazap_delivery WHERE scope=? AND op=? AND chat=?")
                .bind::<Text,_>(session).bind::<Text,_>(id).bind::<Text,_>(dest).get_result::<Row>(db).map_err(db_error)
        }).await?;
        if let Some(body) = row.body.as_ref() {
            ensure!(body == &request.to_string(), "Operation changed")
        }
        let saved = if outgoing {
            self.archive.outgoing_view(&chat, &message_id).await?
        } else {
            None
        };
        let confirmed = saved
            .as_ref()
            .is_some_and(|m| crate::outbox::confirmed(&m.status));
        if row.state == "done" || confirmed {
            if confirmed && row.state != "done" {
                self.set_delivery(&scope, &op, "done", 0).await?;
            }
            return Ok(json!({"state":"done","message":saved}));
        }
        if row.state == "failed" || (row.state == "working" && (saved.is_some() || !outgoing)) {
            // A previous process stopped across an external side effect.
            // Don't guess whether WhatsApp accepted it.
            self.set_delivery(&scope, &op, "failed", 0).await?;
            return Ok(json!({"state":"failed"}));
        }
        if !self.delivery_ready().await || row.due > now() {
            return Ok(json!({"state":"waiting"}));
        }
        self.set_delivery(&scope, &op, "working", 0).await?;
        args["early"] = json!(false);
        let result = crate::mcp::call(self, name, args).await;
        match result {
            Ok(value) => {
                self.set_delivery(&scope, &op, "done", 0).await?;
                Ok(json!({"state":"done","message":value.get("message")}))
            }
            Err(error) => {
                let transient = !self.delivery_ready().await
                    || error
                        .chain()
                        .any(|e| e.is::<std::io::Error>() || e.is::<tokio::time::error::Elapsed>());
                let retry = transient && row.attempts < 8;
                self.set_delivery(
                    &scope,
                    &op,
                    if retry { "queued" } else { "failed" },
                    if retry {
                        now() + (1 << row.attempts.min(5))
                    } else {
                        0
                    },
                )
                .await?;
                if retry {
                    return Ok(json!({"state":"waiting"}));
                }
                log::warn!("Delivery rejected: {error:#}");
                Ok(json!({"state":"failed"}))
            }
        }
    }

    async fn set_delivery(
        &self,
        scope: &str,
        op: &str,
        state: &'static str,
        due: i64,
    ) -> Result<()> {
        let (scope, id) = (scope.to_owned(), op.to_owned());
        self.archive.sql().run(move|db|{
            diesel::sql_query("UPDATE brazap_delivery SET state=?,due=?,attempts=attempts+(?='working'),body=CASE WHEN ? IN ('done','failed') THEN NULL ELSE body END WHERE scope=? AND op=?")
                .bind::<Text,_>(state).bind::<BigInt,_>(due).bind::<Text,_>(state).bind::<Text,_>(state)
                .bind::<Text,_>(scope).bind::<Text,_>(id).execute(db).map_err(db_error)?;
            Ok(())
        }).await?;
        Ok(())
    }
}
