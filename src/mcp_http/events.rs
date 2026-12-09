use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

use axum::{
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{AuthToken, Manager, TokenRecord, active, effective_scopes, now, rpc_error};
use crate::mcp_events::{MESSAGE_RECEIVED, Occurrence, RETENTION_SECS};

const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

#[derive(Default)]
pub(super) struct Streams(Mutex<HashMap<String, usize>>);

impl Streams {
    pub(super) fn has_client(
        &self,
        access: &HashMap<String, TokenRecord>,
        client: &str,
        now: i64,
    ) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|hash| {
                access
                    .get(hash)
                    .is_some_and(|token| token.client_id == client && token.expires_at > now)
            })
    }
}

struct StreamLease {
    manager: Arc<Manager>,
    token_hash: String,
}

impl StreamLease {
    fn acquire(manager: &Arc<Manager>, hash: &str) -> Option<Self> {
        let mut streams = manager
            .event_streams
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if streams.values().sum::<usize>() >= 32 {
            return None;
        }
        *streams.entry(hash.into()).or_default() += 1;
        Some(Self {
            manager: manager.clone(),
            token_hash: hash.into(),
        })
    }
}

impl Drop for StreamLease {
    fn drop(&mut self) {
        let mut streams = self
            .manager
            .event_streams
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let std::collections::hash_map::Entry::Occupied(mut entry) =
            streams.entry(self.token_hash.clone())
        {
            *entry.get_mut() -= 1;
            if *entry.get() == 0 {
                entry.remove();
            }
        }
    }
}

pub(super) fn catalog() -> Value {
    json!({"events":[{
        "name": MESSAGE_RECEIVED,
        "description": "A new incoming WhatsApp message in a specific conversation. Use its identifiers to read the message if needed.",
        "inputSchema":{
            "type":"object", "additionalProperties":false, "required":["chat"],
            "properties":{"chat":{"type":"string","description":"Exact conversation JID from list_chats"}}
        },
        "payloadSchema":{
            "type":"object","required":["chat","sender","id","timestamp"],
            "properties":{
                "chat":{"type":"string"}, "sender":{"type":"string"},
                "id":{"type":"string"}, "timestamp":{"type":"integer"}
            }
        },
        "delivery":["push"]
    }]})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    chat: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    name: String,
    arguments: Filter,
    cursor: Option<String>,
    max_age_ms: Option<u64>,
    heartbeat_ms: Option<u64>,
}

pub(super) async fn open(
    manager: &Arc<Manager>,
    headers: &HeaderMap,
    id: &Value,
    params: &Value,
    token: AuthToken,
) -> Response {
    let error = |code, message| rpc_error(StatusCode::OK, id, code, message);
    if !headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/event-stream"))
    {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    }
    let Ok(subscription) = serde_json::from_value::<Subscription>(params.clone()) else {
        return error(-32602, "The event name and arguments.chat are required");
    };
    if subscription.name != MESSAGE_RECEIVED {
        return error(-32023, "Unknown event");
    }
    let chat = subscription.arguments.chat;
    use whatsapp_rust::wacore_binary::JidExt;
    if chat.len() > 128
        || chat
            .parse::<whatsapp_rust::Jid>()
            .ok()
            .is_none_or(|jid| jid.is_status_broadcast())
    {
        return error(-32602, "Use a conversation JID from list_chats");
    }
    if !token.scopes.read || manager.service.archive.allow_chat(&chat).await.is_err() {
        return error(-32024, "Conversation is unavailable");
    }
    let Some(lease) = StreamLease::acquire(manager, &token.hash) else {
        return rpc_error(
            StatusCode::TOO_MANY_REQUESTS,
            id,
            -32000,
            "Too many active subscriptions",
        );
    };
    let age = subscription
        .max_age_ms
        .unwrap_or(RETENTION_SECS as u64 * 1000)
        .min(RETENTION_SECS as u64 * 1000);
    let Ok(window) = manager
        .service
        .archive
        .event_window(now() - (age / 1000) as i64)
        .await
    else {
        return error(-32603, "Could not read the event journal");
    };
    // A cursor is specific to this registered client and its filter. Reusing a
    // cursor from another installation or subscription must not replay history.
    let cursor_key = blake3::hash(format!("{}:{chat}", token.client_id).as_bytes()).to_hex();
    let floor = if age == 0 { window.head } else { window.floor };
    let (position, truncated) = match subscription.cursor.as_deref() {
        None => (window.head, false),
        Some(cursor) => match cursor
            .strip_prefix(cursor_key.as_str())
            .and_then(|s| s.strip_prefix(':'))
            .and_then(|s| s.parse::<i64>().ok())
        {
            Some(pos) if (0..=window.head).contains(&pos) => (pos.max(floor), pos < floor),
            _ => (window.head, true),
        },
    };
    let heartbeat_ms = subscription
        .heartbeat_ms
        .unwrap_or(30_000)
        .clamp(5_000, 30_000);
    let watch = Watch {
        manager: manager.clone(),
        token,
        chat,
        request_id: id.clone(),
        cursor_key: cursor_key.to_string(),
        position,
        heartbeat_ms,
        backlog: VecDeque::new(),
        stage: Stage::Start(truncated),
        _lease: lease,
    };
    let mut response = Sse::new(stream::unfold(watch, step)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        "no-store".parse().expect("valid header"),
    );
    response
}

enum Stage {
    Start(bool),
    Listening,
    Complete,
    Closed,
}

enum Delivery {
    Locked,
    Waiting,
    Gap(i64),
    Message(Occurrence),
}

struct Watch {
    manager: Arc<Manager>,
    token: AuthToken,
    chat: String,
    request_id: Value,
    cursor_key: String,
    position: i64,
    heartbeat_ms: u64,
    backlog: VecDeque<Occurrence>,
    stage: Stage,
    _lease: StreamLease,
}

type Frame = Result<Event, std::convert::Infallible>;

async fn step(mut watch: Watch) -> Option<(Frame, Watch)> {
    let frame = watch.next().await?;
    Some((Ok(Event::default().data(frame.to_string())), watch))
}

impl Watch {
    fn cursor(&self) -> String {
        format!("{}:{}", self.cursor_key, self.position)
    }

    fn notify(&self, method: &str, mut params: Value) -> Value {
        params["_meta"] = json!({(SUBSCRIPTION_ID):self.request_id});
        json!({"jsonrpc":"2.0","method":method,"params":params})
    }

    fn confirmation(&self, truncated: bool) -> Value {
        self.notify(
            "notifications/events/active",
            json!({
                "cursor":self.cursor(), "truncated":truncated, "heartbeatMs":self.heartbeat_ms
            }),
        )
    }

    fn complete(&mut self) -> Value {
        self.stage = Stage::Closed;
        json!({"jsonrpc":"2.0","id":self.request_id,"result":{
            "resultType":"complete","_meta":{(SUBSCRIPTION_ID):self.request_id}
        }})
    }

    fn terminate(&mut self) -> Value {
        self.stage = Stage::Complete;
        self.notify(
            "notifications/events/terminated",
            json!({"error":{
                "code":-32024,"message":"Access revoked"
            }}),
        )
    }

    fn event(&mut self, row: Occurrence) -> Value {
        self.position = row.seq;
        let timestamp = chrono::DateTime::from_timestamp(row.timestamp, 0)
            .unwrap_or_default()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        self.notify("notifications/events/event", json!({
            "eventId":format!("wa-{}", row.seq), "name":MESSAGE_RECEIVED,
            "timestamp":timestamp, "cursor":self.cursor(),
            "data":{"chat":row.chat,"sender":row.sender,"id":row.message_id,"timestamp":row.timestamp}
        }))
    }

    async fn read_next(&mut self, service: &crate::service::Service) -> anyhow::Result<Delivery> {
        let archive = &service.archive;
        // Read readiness first so newly ready streams load locks after the
        // recovery transaction commits.
        let locks_ready = service.chat_locks_ready.load(Ordering::Acquire);
        let identities = archive.identities().await?;
        match identities.chat_lock(&self.chat) {
            Some(true) => return Ok(Delivery::Locked),
            None if !locks_ready && !service.config.demo => return Ok(Delivery::Waiting),
            _ => {}
        }
        let window = archive.event_window(now() - RETENTION_SECS).await?;
        if self.position < window.floor {
            return Ok(Delivery::Gap(window.floor));
        }
        if self.backlog.is_empty() {
            self.backlog = archive
                .incoming_events(
                    identities.aliases_json(&self.chat),
                    self.position,
                    window.head,
                )
                .await?
                .into();
        }
        match self.backlog.pop_front() {
            Some(row) => Ok(Delivery::Message(row)),
            None => {
                self.position = window.head;
                Ok(Delivery::Waiting)
            }
        }
    }

    async fn check_authorization(&mut self, manager: &Manager) -> Option<Value> {
        if now() >= self.token.expires_at
            || !active(manager)
            || manager.service.stopping.load(Ordering::Relaxed)
            || !manager.service.mcp_enabled().await
        {
            return Some(self.complete());
        }
        let state = manager.state.lock().await;
        let can_read = state
            .access
            .get(&self.token.hash)
            .and_then(|token| {
                let approved = state.clients.get(&token.client_id)?.approved?;
                effective_scopes(token.scopes, approved)
            })
            .is_some_and(|scopes| scopes.read);
        (!can_read).then(|| self.terminate())
    }

    async fn next(&mut self) -> Option<Value> {
        match self.stage {
            Stage::Closed => return None,
            Stage::Complete => return Some(self.complete()),
            _ => {}
        }
        let manager = self.manager.clone();
        let service = &manager.service;
        let wait = tokio::time::sleep(Duration::from_millis(self.heartbeat_ms));
        tokio::pin!(wait);
        let mut heartbeat_due = false;
        loop {
            // Register before querying, so a commit between the query and
            // waiting still wakes this subscription.
            let incoming = service.mcp_events_changed.notified();
            let changed = manager.changed.notified();
            if let Some(frame) = self.check_authorization(&manager).await {
                return Some(frame);
            }
            if let Stage::Start(truncated) = self.stage {
                self.stage = Stage::Listening;
                return Some(self.confirmation(truncated));
            }
            match self.read_next(service).await {
                Ok(Delivery::Locked) => return Some(self.terminate()),
                Ok(Delivery::Gap(floor)) => {
                    self.backlog.clear();
                    self.position = floor;
                    return Some(self.confirmation(true));
                }
                Err(error) => {
                    log::warn!("MCP event stream could not read the journal: {error:#}");
                    return Some(self.complete());
                }
                Ok(Delivery::Message(row)) => {
                    if let Some(frame) = self.check_authorization(&manager).await {
                        return Some(frame);
                    }
                    return Some(self.event(row));
                }
                Ok(Delivery::Waiting) => {}
            }
            if heartbeat_due {
                return Some(self.notify(
                    "notifications/events/heartbeat",
                    json!({"cursor":self.cursor()}),
                ));
            }
            tokio::select! {
                _ = incoming => {}
                _ = changed => {}
                _ = &mut wait => heartbeat_due = true,
            }
        }
    }
}
