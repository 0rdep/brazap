//! Local Streamable HTTP transport and OAuth 2.1 (PKCE) authorization for the
//! Brazap MCP server.
//!
//! The listener is loopback-only and off by default. It closes whenever the
//! `Settings → MCP` switch (or `BRAZAP_MCP`) turns MCP off. Authorization
//! requests are approved in the native Brazap window through
//! `brazap/mcp_clients`, `brazap/mcp_decide` and `brazap/mcp_revoke`.
//!
//! The HTTP surface exposes only MCP methods. The desktop-only `brazap/*`
//! methods continue to use the authenticated IPC channel and are refused here.

use std::{
    collections::{HashMap, VecDeque},
    future::IntoFuture,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use diesel::prelude::*;
use diesel::sql_types::{BigInt, Nullable, Text};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::{
    mcp::{self, Scopes},
    mcp_events,
    service::Service,
    storage::db_error,
};

mod approval;
mod events;

/// The default port of the local MCP HTTP listener.
pub const DEFAULT_PORT: u16 = 3789;

const MAX_BODY: usize = 1024 * 1024;
const ACCESS_TTL: i64 = 60 * 60;
const REFRESH_TTL: i64 = 30 * 24 * 60 * 60;
const CODE_TTL: i64 = 60;
const APPROVAL_TTL: i64 = 5 * 60;
const DECISION_TTL: i64 = 5 * 60;
const SESSION_IDLE: i64 = 60 * 60;
const READ_SCOPE: &str = "brazap.read";
const SEND_SCOPE: &str = "brazap.send";
const MAX_CLIENTS: usize = 64;
const MAX_PENDING: usize = 16;
const MAX_SESSIONS: usize = 128;
const MAX_CODES: usize = 256;
const MAX_COMPLETED: usize = 128;
const MAX_TOKENS_PER_CLIENT: usize = 64;
/// Unapproved dynamic registrations stay only in memory, for this long.
const REGISTRATION_TTL: i64 = 60 * 60;
/// New registrations/authorization prompts allowed in one window.
const NEW_REQUEST_WINDOW: i64 = 60;
const MAX_NEW_REQUESTS: usize = 12;
const REVOKED_TOKEN_RETENTION: i64 = 24 * 60 * 60;

static MANAGER: OnceLock<Arc<Manager>> = OnceLock::new();

/// Run the local Streamable HTTP MCP endpoint. The future supervises the
/// listener: it binds only while MCP is enabled and closes the listener when
/// MCP is switched off. Spawn it once for the process that owns the service.
pub async fn serve(service: Arc<Service>, data_dir: PathBuf) -> Result<()> {
    let port = service.config.mcp_port;
    let manager = match MANAGER.get() {
        Some(existing) => {
            ensure!(
                existing.data_dir == data_dir && existing.port == port,
                "The MCP HTTP server was already started for another profile"
            );
            existing.clone()
        }
        None => {
            let manager = Arc::new(Manager::new(service, data_dir, port).await?);
            let _ = MANAGER.set(manager.clone());
            MANAGER
                .get()
                .context("Could not install the MCP HTTP manager")?
                .clone()
        }
    };
    if manager.running.swap(true, Ordering::SeqCst) {
        // One supervisor per process; a second call is not a second listener.
        return Ok(());
    }
    let cleanup = manager.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15 * 60)).await;
            if let Err(error) = cleanup_tokens(&cleanup.service).await {
                log::warn!("Could not clean up expired MCP tokens: {error:#}");
            }
        }
    });
    let result = manager.supervise().await;
    manager.running.store(false, Ordering::SeqCst);
    result
}

/// Wake the supervisor after Settings → MCP changed, so turning MCP off closes
/// the listener immediately. Call this after every change to that setting.
pub async fn settings_changed() {
    if let Some(manager) = MANAGER.get() {
        manager.changed.notify_waiters();
    }
}

/// Pending authorization requests and approved, revocable clients. A listener
/// bind failure is reported as the optional `listener_error` string.
///
/// Shape: `{ "pending": [{"id","name","write"}],
/// "clients": [{"id","name","write","connected"}], "listener_error"?: string }`.
/// `connected` is true for a valid MCP session or active event stream.
pub async fn clients_snapshot() -> Result<Value> {
    let Some(manager) = MANAGER.get() else {
        return Ok(json!({"pending":[],"clients":[]}));
    };
    let now = now();
    let mut state = manager.state.lock().await;
    prune(&mut state, now);
    let listener_error = state.listener_error.clone();
    let listener_active = manager.active.load(Ordering::SeqCst);
    let mut pending: Vec<_> = state
        .pending
        .values()
        .map(|pending| {
            json!({
                "id": pending.id,
                "name": pending.name,
                "write": pending.requested.send,
            })
        })
        .collect();
    pending.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    let sessions = &state.sessions;
    let access = &state.access;
    let mut clients: Vec<_> = state
        .clients
        .values()
        .filter_map(|client| {
            let approved = client.approved?;
            let connected = listener_active
                && (sessions.values().any(|session| {
                    session.client_id == client.id
                        && access
                            .get(&session.token_hash)
                            .is_some_and(|token| token.expires_at > now)
                }) || manager.event_streams.has_client(access, &client.id, now));
            Some(json!({
                "id": client.id,
                "name": client.name,
                "write": approved.send,
                "connected": connected,
            }))
        })
        .collect();
    clients.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["name"].as_str().unwrap_or_default())
    });
    drop(state);
    let mut value = json!({"pending":pending,"clients":clients});
    if let Some(error) = listener_error {
        value["listener_error"] = json!(error);
    }
    Ok(value)
}

pub(crate) async fn pending_approval() -> bool {
    match MANAGER.get() {
        Some(manager) => !manager.state.lock().await.pending.is_empty(),
        None => false,
    }
}

/// Approve or deny a pending authorization request. `write` only has an effect
/// when the client requested the send scope.
pub async fn decide(id: &str, allow: bool, write: bool) -> Result<Value> {
    let manager = MANAGER
        .get()
        .context("The MCP HTTP server is not running")?
        .clone();
    let now = now();
    let (pending, client) = {
        let mut state = manager.state.lock().await;
        prune(&mut state, now);
        let Some(pending) = state.pending.remove(id) else {
            bail!("This MCP authorization request is no longer pending");
        };
        if pending.expires_at <= now {
            state
                .completed
                .insert(pending.id.clone(), Completed::expired(now));
            manager.service.changed();
            bail!("This MCP authorization request expired");
        }
        let Some(client) = state.clients.get(&pending.client_id).cloned() else {
            state
                .completed
                .insert(pending.id.clone(), Completed::expired(now));
            manager.service.changed();
            bail!("This MCP client registration expired");
        };
        (pending, client)
    };

    let granted = Scopes {
        read: true,
        send: allow && write && pending.requested.send,
    };
    let redirect = if allow {
        if let Err(error) = approve_client(&manager.service, &client, granted).await {
            let redirect = error_redirect(
                &pending.redirect_uri,
                "server_error",
                "Brazap could not save the approval",
                pending.state.as_deref(),
                &manager.base_url,
            );
            let mut state = manager.state.lock().await;
            state.pending.insert(pending.id.clone(), pending.clone());
            state
                .completed
                .insert(pending.id.clone(), Completed::denied(redirect, now));
            manager.service.changed();
            return Err(error);
        }
        let code = random_hex(32);
        let record = CodeRecord {
            client_id: pending.client_id.clone(),
            redirect_uri: pending.redirect_uri.clone(),
            challenge: pending.challenge.clone(),
            scopes: granted,
            resource: pending.resource.clone(),
            expires_at: now + CODE_TTL,
        };
        let mut state = manager.state.lock().await;
        let Some(client) = state.clients.get_mut(&pending.client_id) else {
            state
                .completed
                .insert(pending.id.clone(), Completed::expired(now));
            drop(state);
            manager.service.changed();
            bail!("This MCP client was revoked");
        };
        // Apply the narrowed grant before the code can be exchanged, so any
        // existing token/session is clamped on its next request.
        client.approved = Some(granted);
        if state.codes.len() >= MAX_CODES
            && let Some(oldest) = state
                .codes
                .iter()
                .min_by_key(|(_, code)| code.expires_at)
                .map(|(code, _)| code.clone())
        {
            state.codes.remove(&oldest);
        }
        state.codes.insert(code.clone(), record);
        success_redirect(
            &pending.redirect_uri,
            &code,
            pending.state.as_deref(),
            &manager.base_url,
        )
    } else {
        error_redirect(
            &pending.redirect_uri,
            "access_denied",
            "The user denied the request",
            pending.state.as_deref(),
            &manager.base_url,
        )
    };

    {
        let mut state = manager.state.lock().await;
        let completed = if allow {
            Completed::approved(redirect, now)
        } else {
            Completed::denied(redirect, now)
        };
        state.completed.insert(pending.id.clone(), completed);
        if !allow && client.approved.is_none() {
            // A registration that was never approved is discarded with its
            // denied prompt; approved clients keep their existing grant.
            state.clients.remove(&pending.client_id);
        }
    }
    manager.service.changed();
    Ok(json!({"id":pending.id,"allowed":allow,"write":granted.send}))
}

/// Revoke an approved client (or reject a pending request). Removing a client
/// invalidates its access and refresh tokens and closes its HTTP sessions.
pub async fn revoke(id: &str) -> Result<Value> {
    let manager = MANAGER
        .get()
        .context("The MCP HTTP server is not running")?
        .clone();
    let now = now();
    let pending = { manager.state.lock().await.pending.remove(id) };
    if let Some(pending) = pending {
        let redirect = error_redirect(
            &pending.redirect_uri,
            "access_denied",
            "The user denied the request",
            pending.state.as_deref(),
            &manager.base_url,
        );
        let mut state = manager.state.lock().await;
        if state
            .clients
            .get(&pending.client_id)
            .is_some_and(|client| client.approved.is_none())
        {
            state.clients.remove(&pending.client_id);
        }
        state
            .completed
            .insert(pending.id, Completed::denied(redirect, now));
        drop(state);
        manager.service.changed();
        return Ok(json!({"id":id,"revoked":true}));
    }

    let known = manager.state.lock().await.clients.contains_key(id);
    let changed = revoke_client(&manager.service, id, now).await?;
    ensure!(
        known || changed > 0,
        "Unknown MCP client or authorization request"
    );

    let mut state = manager.state.lock().await;
    state.clients.remove(id);
    state.access.retain(|_, token| token.client_id != id);
    state.refresh.retain(|_, token| token.client_id != id);
    state.sessions.retain(|_, session| session.client_id != id);
    state.codes.retain(|_, code| code.client_id != id);
    let denied: Vec<_> = state
        .pending
        .values()
        .filter(|pending| pending.client_id == id)
        .map(|pending| pending.id.clone())
        .collect();
    for pending_id in denied {
        if let Some(pending) = state.pending.remove(&pending_id) {
            let redirect = error_redirect(
                &pending.redirect_uri,
                "access_denied",
                "The client was revoked",
                pending.state.as_deref(),
                &manager.base_url,
            );
            state
                .completed
                .insert(pending_id, Completed::denied(redirect, now));
        }
    }
    drop(state);
    manager.changed.notify_waiters();
    manager.service.changed();
    Ok(json!({"id":id,"revoked":true}))
}

struct Manager {
    service: Arc<Service>,
    data_dir: PathBuf,
    port: u16,
    base_url: String,
    state: tokio::sync::Mutex<Inner>,
    event_streams: events::Streams,
    changed: tokio::sync::Notify,
    active: AtomicBool,
    running: AtomicBool,
}

#[derive(Default)]
struct Inner {
    clients: HashMap<String, Client>,
    pending: HashMap<String, Pending>,
    completed: HashMap<String, Completed>,
    sessions: HashMap<String, Arc<SessionInner>>,
    codes: HashMap<String, CodeRecord>,
    access: HashMap<String, TokenRecord>,
    refresh: HashMap<String, TokenRecord>,
    /// Why the listener is not accepting connections while MCP is enabled.
    listener_error: Option<String>,
    /// Recent new registrations and authorization prompts, for loopback
    /// prompt-storm mitigation.
    new_requests: VecDeque<i64>,
}

#[derive(Clone)]
struct Client {
    id: String,
    name: String,
    redirect_uris: Vec<String>,
    requested: Scopes,
    approved: Option<Scopes>,
    created_at: i64,
}

#[derive(Clone)]
struct Pending {
    id: String,
    client_id: String,
    name: String,
    redirect_uri: String,
    challenge: String,
    state: Option<String>,
    requested: Scopes,
    resource: Option<String>,
    expires_at: i64,
}

#[derive(Clone)]
struct Completed {
    outcome: Outcome,
    expires_at: i64,
}

#[derive(Clone)]
enum Outcome {
    Approved(String),
    Denied(String),
    Expired,
}

impl Completed {
    fn approved(redirect: String, now: i64) -> Self {
        Self {
            outcome: Outcome::Approved(redirect),
            expires_at: now + DECISION_TTL,
        }
    }
    fn denied(redirect: String, now: i64) -> Self {
        Self {
            outcome: Outcome::Denied(redirect),
            expires_at: now + DECISION_TTL,
        }
    }
    fn expired(now: i64) -> Self {
        Self {
            outcome: Outcome::Expired,
            expires_at: now + DECISION_TTL,
        }
    }
}

#[derive(Clone)]
struct CodeRecord {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scopes: Scopes,
    resource: Option<String>,
    expires_at: i64,
}

#[derive(Clone)]
struct TokenRecord {
    client_id: String,
    grant_id: String,
    scopes: Scopes,
    expires_at: i64,
}

struct SessionInner {
    client_id: String,
    token_hash: String,
    last_seen: AtomicI64,
    mcp: tokio::sync::Mutex<mcp::Session>,
}

impl Manager {
    async fn new(service: Arc<Service>, data_dir: PathBuf, port: u16) -> Result<Self> {
        let base_url = service.config.mcp_base();
        migrate(&service).await?;
        let (clients, access, refresh) = load_persisted(&service).await?;
        Ok(Self {
            service,
            data_dir,
            port,
            base_url,
            state: tokio::sync::Mutex::new(Inner {
                clients,
                access,
                refresh,
                ..Default::default()
            }),
            changed: tokio::sync::Notify::new(),
            event_streams: events::Streams::default(),
            active: AtomicBool::new(false),
            running: AtomicBool::new(false),
        })
    }

    async fn supervise(self: &Arc<Self>) -> Result<()> {
        let mut backoff = Duration::from_secs(1);
        loop {
            if !self.service.mcp_enabled().await {
                self.deactivate().await;
                self.wait_until(true).await;
                backoff = Duration::from_secs(1);
                continue;
            }
            let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).await {
                Ok(listener) => listener,
                Err(error) => {
                    let message = format!("Could not listen on 127.0.0.1:{}: {error}", self.port);
                    log::warn!("{message}");
                    self.set_listener_error(Some(message)).await;
                    let manager = self.clone();
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => {}
                        _ = manager.wait_until(false) => {
                            backoff = Duration::from_secs(1);
                            continue;
                        }
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
            };
            backoff = Duration::from_secs(1);
            self.activate().await;
            let app = router(self.clone());
            let server = axum::serve(listener, app).into_future();
            tokio::pin!(server);
            let manager = self.clone();
            tokio::select! {
                result = &mut server => {
                    self.deactivate().await;
                    let message = match result {
                        Ok(()) => "The MCP HTTP server stopped unexpectedly".to_owned(),
                        Err(error) => format!("The MCP HTTP server stopped: {error}"),
                    };
                    log::warn!("{message}");
                    self.set_listener_error(Some(message)).await;
                    let manager = self.clone();
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => {}
                        _ = manager.wait_until(false) => {
                            backoff = Duration::from_secs(1);
                            continue;
                        }
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
                _ = manager.wait_until(false) => {
                    self.deactivate().await;
                    drop(server);
                    backoff = Duration::from_secs(1);
                }
            }
        }
    }

    async fn wait_until(&self, enabled: bool) {
        loop {
            // Register before reading the setting: `notify_waiters` keeps no
            // permit, so a change in between would otherwise be missed.
            let changed = self.changed.notified();
            if self.service.mcp_enabled().await == enabled {
                return;
            }
            tokio::select! {
                _ = changed => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
        }
    }

    async fn set_listener_error(&self, message: Option<String>) {
        self.state.lock().await.listener_error = message;
        self.service.changed();
    }

    async fn activate(&self) {
        {
            let mut state = self.state.lock().await;
            state.sessions.clear();
            state.codes.clear();
            state.listener_error = None;
            prune(&mut state, now());
        }
        self.active.store(true, Ordering::SeqCst);
        self.service.changed();
    }

    async fn deactivate(&self) {
        self.active.store(false, Ordering::SeqCst);
        self.changed.notify_waiters();
        let now = now();
        {
            let mut state = self.state.lock().await;
            state.sessions.clear();
            state.codes.clear();
            state.listener_error = None;
            let expired: Vec<String> = state
                .pending
                .values()
                .filter(|pending| pending.expires_at <= now)
                .map(|pending| pending.id.clone())
                .collect();
            for id in expired {
                state.pending.remove(&id);
                state.completed.insert(id, Completed::expired(now));
            }
            for (id, pending) in state.pending.drain().collect::<Vec<_>>() {
                let redirect = error_redirect(
                    &pending.redirect_uri,
                    "access_denied",
                    "The MCP server was turned off",
                    pending.state.as_deref(),
                    &self.base_url,
                );
                state.completed.insert(id, Completed::denied(redirect, now));
            }
            state.completed.retain(|_, item| item.expires_at > now);
        }
        self.service.changed();
    }
}

fn router(manager: Arc<Manager>) -> Router {
    Router::new()
        .route("/mcp", any(mcp_endpoint))
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource).options(preflight),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(protected_resource).options(preflight),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server_metadata).options(preflight),
        )
        .route(
            "/.well-known/oauth-authorization-server/mcp",
            get(authorization_server_metadata).options(preflight),
        )
        .route("/oauth/register", post(register).options(preflight))
        .route("/oauth/authorize", get(authorize).options(preflight))
        .route(
            "/oauth/authorize/pending/{id}",
            get(authorize_status).options(preflight),
        )
        .route("/oauth/token", post(token).options(preflight))
        .route("/oauth/revoke", post(revoke_token).options(preflight))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(manager)
}

async fn protected_resource(State(manager): State<Arc<Manager>>, headers: HeaderMap) -> Response {
    let origin = match guard(&manager, &headers, false).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    finish(
        json_response(
            StatusCode::OK,
            json!({
                "resource": format!("{}/mcp", manager.base_url),
                "authorization_servers": [manager.base_url],
                "scopes_supported": [READ_SCOPE, SEND_SCOPE],
                "bearer_methods_supported": ["header"],
                "resource_name": "Brazap WhatsApp",
            }),
        ),
        origin.as_deref(),
    )
}

async fn authorization_server_metadata(
    State(manager): State<Arc<Manager>>,
    headers: HeaderMap,
) -> Response {
    let origin = match guard(&manager, &headers, false).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    finish(
        json_response(
            StatusCode::OK,
            json!({
                "issuer": manager.base_url,
                "authorization_endpoint": format!("{}/oauth/authorize", manager.base_url),
                "token_endpoint": format!("{}/oauth/token", manager.base_url),
                "registration_endpoint": format!("{}/oauth/register", manager.base_url),
                "revocation_endpoint": format!("{}/oauth/revoke", manager.base_url),
                "response_types_supported": ["code"],
                "response_modes_supported": ["query"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"],
                "scopes_supported": [READ_SCOPE, SEND_SCOPE],
                "authorization_response_iss_parameter_supported": true,
                "resource_indicators_supported": true,
            }),
        ),
        origin.as_deref(),
    )
}

async fn preflight(State(manager): State<Arc<Manager>>, headers: HeaderMap) -> Response {
    let origin = match guard(&manager, &headers, true).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let mut response = Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::NO_CONTENT.into_response());
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "authorization, content-type, mcp-session-id, mcp-protocol-version, mcp-method, mcp-name, last-event-id",
        ),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("mcp-session-id, www-authenticate"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    finish(response, origin.as_deref())
}

async fn mcp_endpoint(
    State(manager): State<Arc<Manager>>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let origin = match guard(&manager, &headers, true).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let response = match method {
        Method::OPTIONS => preflight(State(manager.clone()), headers).await,
        Method::POST => mcp_post(&manager, &headers, body).await,
        Method::GET => {
            let mut response = text_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "This MCP server does not offer a standalone SSE stream. Use POST.",
            );
            response.headers_mut().insert(
                header::ALLOW,
                HeaderValue::from_static("POST, DELETE, OPTIONS"),
            );
            response
        }
        Method::DELETE => mcp_delete(&manager, &headers).await,
        _ => {
            let mut response = text_response(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
            response.headers_mut().insert(
                header::ALLOW,
                HeaderValue::from_static("POST, GET, DELETE, OPTIONS"),
            );
            response
        }
    };
    finish(response, origin.as_deref())
}

async fn mcp_post(manager: &Arc<Manager>, headers: &HeaderMap, body: Bytes) -> Response {
    if !active(manager) {
        return service_unavailable();
    }
    if let Some(accept) = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        && !accept.contains("application/json")
        && !accept.contains("text/event-stream")
        && !accept.contains("*/*")
    {
        return text_response(
            StatusCode::NOT_ACCEPTABLE,
            "Accept must allow application/json or text/event-stream",
        );
    }
    if let Some(content_type) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        && !content_type
            .to_ascii_lowercase()
            .starts_with("application/json")
    {
        return text_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "MCP requests must be JSON",
        );
    }
    let version = headers
        .get("mcp-protocol-version")
        .and_then(|value| value.to_str().ok());
    let token = match authenticate(manager, headers).await {
        Ok(token) => token,
        Err(response) => return response,
    };
    let request: Value = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            );
        }
    };
    if request.is_array() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Batch requests are not supported"}}),
        );
    }
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if method.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid JSON-RPC request"}}),
        );
    }
    // `brazap/*` is desktop-only, but a clear transport-level refusal avoids
    // ever handing the method to the dispatcher.
    if method.starts_with("brazap/") {
        return json_response(
            StatusCode::OK,
            json!({"jsonrpc":"2.0","id":request.get("id").cloned().unwrap_or(Value::Null),"error":{"code":-32601,"message":"Method not found"}}),
        );
    }

    if version.is_some_and(|version| !mcp::SUPPORTED_PROTOCOLS.contains(&version))
        || request["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].is_string()
    {
        return modern_request(manager, headers, request, token).await;
    }

    if method == "initialize" {
        let mut session = mcp::Session::http(token.scopes);
        let reply = mcp::handle(&manager.service, request, &mut session).await;
        return match reply {
            Some(reply) if reply.get("error").is_none() => {
                let id = random_hex(16);
                let now = now();
                let mut state = manager.state.lock().await;
                if state.sessions.len() >= MAX_SESSIONS
                    && let Some(oldest) = state
                        .sessions
                        .iter()
                        .min_by_key(|(_, session)| session.last_seen.load(Ordering::Relaxed))
                        .map(|(id, _)| id.clone())
                {
                    state.sessions.remove(&oldest);
                }
                state.sessions.insert(
                    id.clone(),
                    Arc::new(SessionInner {
                        client_id: token.client_id,
                        token_hash: token.hash,
                        last_seen: AtomicI64::new(now),
                        mcp: tokio::sync::Mutex::new(session),
                    }),
                );
                let mut response = json_response(StatusCode::OK, reply);
                if let Ok(value) = HeaderValue::from_str(&id) {
                    response.headers_mut().insert("mcp-session-id", value);
                }
                response
            }
            Some(reply) => json_response(StatusCode::OK, reply),
            None => accepted(),
        };
    }

    let Some(session_id) = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
    else {
        return text_response(
            StatusCode::BAD_REQUEST,
            "Send initialize first, without Mcp-Session-Id",
        );
    };
    let session = manager.state.lock().await.sessions.get(session_id).cloned();
    let Some(session) = session else {
        return text_response(StatusCode::NOT_FOUND, "Unknown or expired MCP session");
    };
    let now = now();
    if now.saturating_sub(session.last_seen.load(Ordering::Relaxed)) > SESSION_IDLE {
        manager.state.lock().await.sessions.remove(session_id);
        return text_response(StatusCode::NOT_FOUND, "Expired MCP session");
    }
    if session.token_hash != token.hash || session.client_id != token.client_id {
        return unauthorized(manager, Some("invalid_token"));
    }
    session.last_seen.store(now, Ordering::Relaxed);
    let reply = {
        let mut inner = session.mcp.lock().await;
        // A re-authorization may have narrowed the client's grant after this
        // session was initialized. Every request uses the current effective
        // scopes, so existing sessions cannot keep a removed send scope.
        inner.scopes = Some(token.scopes);
        mcp::handle(&manager.service, request, &mut inner).await
    };
    match reply {
        Some(reply) => with_session(json_response(StatusCode::OK, reply), session_id),
        None => with_session(accepted(), session_id),
    }
}

async fn modern_request(
    manager: &Arc<Manager>,
    headers: &HeaderMap,
    request: Value,
    token: AuthToken,
) -> Response {
    let id = &request["id"];
    let method = request["method"].as_str().unwrap_or_default();
    if request["jsonrpc"] != "2.0" || !(id.is_string() || id.is_i64() || id.is_u64()) {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            &Value::Null,
            -32600,
            "Invalid request",
        );
    }
    let params = &request["params"];
    let meta = &params["_meta"];
    let field = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let version = field("mcp-protocol-version");
    let name = match method {
        "tools/call" | "events/stream" => params["name"].as_str(),
        "resources/read" => params["uri"].as_str(),
        "prompts/get" => params["name"].as_str(),
        _ => None,
    };
    if version.is_none()
        || version != meta["io.modelcontextprotocol/protocolVersion"].as_str()
        || field("mcp-method") != Some(method)
        || name.is_some_and(|name| field("mcp-name") != Some(name))
    {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            id,
            -32020,
            "MCP headers do not match request metadata",
        );
    }
    if version != Some(mcp::MODERN_PROTOCOL) {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({
                "jsonrpc":"2.0","id":id,"error":{
                    "code":-32022,"message":"Unsupported protocol version",
                    "data":{"supported":[mcp::MODERN_PROTOCOL],"requested":version}
                }
            }),
        );
    }
    let cacheable = matches!(method, "server/discover" | "tools/list");
    let result = match method {
        "server/discover" => json!({
            "supportedVersions": [mcp::MODERN_PROTOCOL],
            "capabilities": {
                "tools": {},
                "extensions": { (mcp_events::EXTENSION): {} }
            },
            "_meta": {"io.modelcontextprotocol/serverInfo": {
                "name": "brazap", "version": env!("CARGO_PKG_VERSION")
            }},
            "instructions": if manager.service.config.demo {
                "Offline demo profile. No WhatsApp connection exists."
            } else {
                "Use exact chat JIDs from list_chats. Text and attachment sends deliver real WhatsApp messages."
            }
        }),
        "events/list" => events::catalog(),
        "events/stream" => return events::open(manager, headers, id, params, token).await,
        "ping" | "tools/list" | "tools/call" => {
            let mut session = mcp::Session::stateless(token.scopes);
            return match mcp::handle(&manager.service, request, &mut session).await {
                Some(reply) => modern_json_response(reply, cacheable),
                None => accepted(),
            };
        }
        _ => return rpc_error(StatusCode::OK, id, -32601, "Method not found"),
    };
    modern_json_response(json!({"jsonrpc":"2.0","id":id,"result":result}), cacheable)
}

fn modern_json_response(mut reply: Value, cacheable: bool) -> Response {
    // The shared dispatcher uses legacy envelopes. Modern results need a
    // discriminator, including completed tools that report isError.
    if let Some(result) = reply.get_mut("result") {
        result["resultType"] = json!("complete");
        if cacheable {
            // The catalog depends on the current OAuth grant.
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
    }
    json_response(StatusCode::OK, reply)
}

fn rpc_error(status: StatusCode, id: &Value, code: i32, message: &str) -> Response {
    json_response(
        status,
        json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
    )
}

async fn mcp_delete(manager: &Arc<Manager>, headers: &HeaderMap) -> Response {
    if !active(manager) {
        return service_unavailable();
    }
    let token = match authenticate(manager, headers).await {
        Ok(token) => token,
        Err(response) => return response,
    };
    let Some(session_id) = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
    else {
        return text_response(StatusCode::BAD_REQUEST, "Mcp-Session-Id is required");
    };
    let mut state = manager.state.lock().await;
    match state.sessions.get(session_id) {
        Some(session)
            if session.token_hash == token.hash && session.client_id == token.client_id =>
        {
            state.sessions.remove(session_id);
            StatusCode::NO_CONTENT.into_response()
        }
        Some(_) => unauthorized(manager, Some("invalid_token")),
        None => text_response(StatusCode::NOT_FOUND, "Unknown or expired MCP session"),
    }
}

async fn authenticate(manager: &Arc<Manager>, headers: &HeaderMap) -> Result<AuthToken, Response> {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    else {
        return Err(unauthorized(manager, None));
    };
    let mut parts = value.splitn(2, ' ');
    if !parts
        .next()
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer"))
    {
        return Err(unauthorized(manager, None));
    }
    let Some(raw) = parts
        .next()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    else {
        return Err(unauthorized(manager, None));
    };
    let hash = token_hash(raw);
    let now = now();
    let state = manager.state.lock().await;
    let Some(record) = state.access.get(&hash).cloned() else {
        return Err(unauthorized(manager, Some("invalid_token")));
    };
    let scopes = state
        .clients
        .get(&record.client_id)
        .and_then(|client| client.approved)
        .and_then(|approved| effective_scopes(record.scopes, approved));
    if record.expires_at <= now {
        return Err(unauthorized(manager, Some("invalid_token")));
    }
    let Some(scopes) = scopes else {
        return Err(unauthorized(manager, Some("invalid_token")));
    };
    drop(state);
    Ok(AuthToken {
        hash,
        client_id: record.client_id,
        scopes,
        expires_at: record.expires_at,
    })
}

struct AuthToken {
    hash: String,
    client_id: String,
    scopes: Scopes,
    expires_at: i64,
}

async fn register(
    State(manager): State<Arc<Manager>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let origin = match guard(&manager, &headers, true).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let response = register_inner(&manager, &headers, body).await;
    finish(response, origin.as_deref())
}

async fn register_inner(manager: &Arc<Manager>, headers: &HeaderMap, body: Bytes) -> Response {
    if !active(manager) {
        return service_unavailable();
    }
    if let Some(content_type) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        && !content_type
            .to_ascii_lowercase()
            .starts_with("application/json")
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "Client registration must be JSON",
            None,
        );
    }
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "Malformed client registration",
                None,
            );
        }
    };
    let Some(uris) = value.get("redirect_uris").and_then(Value::as_array) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "redirect_uris is required",
            None,
        );
    };
    if uris.is_empty() || uris.len() > 10 {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "Register between 1 and 10 redirect URIs",
            None,
        );
    }
    let mut redirect_uris = Vec::with_capacity(uris.len());
    for uri in uris {
        let Some(uri) = uri.as_str() else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "redirect_uris must contain strings",
                None,
            );
        };
        if !valid_redirect_uri(uri) {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "Redirect URIs must be loopback HTTP or HTTPS without a fragment",
                None,
            );
        }
        redirect_uris.push(uri.to_owned());
    }
    if let Some(method) = value
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        && !method.eq_ignore_ascii_case("none")
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "Brazap registers public clients only (token_endpoint_auth_method=none)",
            None,
        );
    }
    if let Some(grants) = value.get("grant_types").and_then(Value::as_array) {
        let supported = grants
            .iter()
            .any(|grant| grant.as_str() == Some("authorization_code"))
            && grants.iter().all(|grant| {
                matches!(grant.as_str(), Some("authorization_code" | "refresh_token"))
            });
        if !supported {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "Only the authorization_code and refresh_token grants are supported",
                None,
            );
        }
    }
    if let Some(types) = value.get("response_types").and_then(Value::as_array)
        && !types.iter().any(|kind| kind.as_str() == Some("code"))
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_response_type",
            "Only the code response type is supported",
            None,
        );
    }
    let requested = match value.get("scope").and_then(Value::as_str) {
        Some(scope) if !scope.trim().is_empty() => match Scopes::parse(scope) {
            Ok(scopes) if scopes.read => scopes,
            Ok(_) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_scope",
                    "The brazap.read scope is required; send-only requests are not supported",
                    None,
                );
            }
            Err(error) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_scope",
                    &error.to_string(),
                    None,
                );
            }
        },
        _ => Scopes {
            read: true,
            send: true,
        },
    };
    let name = sanitize_name(value.get("client_name").and_then(Value::as_str));
    let id = format!("mcp_{}", random_hex(16));
    let now = now();
    {
        // Unapproved registrations are ephemeral: they never enter SQLite and
        // the quota check and insertion are one atomic step.
        let mut state = manager.state.lock().await;
        prune(&mut state, now);
        if state.clients.len() >= MAX_CLIENTS {
            return oauth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "temporarily_unavailable",
                "Too many registered MCP clients",
                None,
            );
        }
        if !allow_new_request(&mut state, now) {
            return oauth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "temporarily_unavailable",
                "Too many new MCP requests. Wait a moment and try again.",
                None,
            );
        }
        state.clients.insert(
            id.clone(),
            Client {
                id: id.clone(),
                name: name.clone(),
                redirect_uris: redirect_uris.clone(),
                requested,
                approved: None,
                created_at: now,
            },
        );
    }
    manager.service.changed();
    let mut response = json_response(
        StatusCode::CREATED,
        json!({
            "client_id": id,
            "client_id_issued_at": now,
            "client_name": name,
            "redirect_uris": redirect_uris,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "scope": requested.to_scope(),
        }),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn authorize(
    State(manager): State<Arc<Manager>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let origin = match guard(&manager, &headers, false).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let response = authorize_inner(&manager, params).await;
    finish(response, origin.as_deref())
}

async fn authorize_inner(manager: &Arc<Manager>, params: HashMap<String, String>) -> Response {
    if !active(manager) {
        return service_unavailable();
    }
    let Some(client_id) = params.get("client_id").filter(|id| !id.is_empty()) else {
        return oauth_page_error("Missing client_id");
    };
    let Some(redirect_uri) = params.get("redirect_uri").filter(|uri| !uri.is_empty()) else {
        return oauth_page_error("Missing redirect_uri");
    };
    let client = manager.state.lock().await.clients.get(client_id).cloned();
    let Some(client) = client else {
        return oauth_page_error("Unknown or revoked OAuth client");
    };
    if !client.redirect_uris.iter().any(|uri| uri == redirect_uri) {
        return oauth_page_error("The redirect_uri is not registered for this client");
    }
    let state = params
        .get("state")
        .filter(|state| !state.is_empty() && state.len() <= 1024)
        .cloned();
    if params.get("response_type").map(String::as_str) != Some("code") {
        return redirect_response(error_redirect(
            redirect_uri,
            "unsupported_response_type",
            "Only response_type=code is supported",
            state.as_deref(),
            &manager.base_url,
        ));
    }
    let Some(challenge) = params
        .get("code_challenge")
        .filter(|challenge| valid_challenge(challenge))
    else {
        return redirect_response(error_redirect(
            redirect_uri,
            "invalid_request",
            "PKCE with code_challenge_method=S256 is required",
            state.as_deref(),
            &manager.base_url,
        ));
    };
    if params.get("code_challenge_method").map(String::as_str) != Some("S256") {
        return redirect_response(error_redirect(
            redirect_uri,
            "invalid_request",
            "code_challenge_method must be S256",
            state.as_deref(),
            &manager.base_url,
        ));
    }
    let requested = match params.get("scope") {
        Some(scope) if !scope.trim().is_empty() => match Scopes::parse(scope) {
            Ok(scopes) if scopes.read => scopes,
            Ok(_) => {
                return redirect_response(error_redirect(
                    redirect_uri,
                    "invalid_scope",
                    "The brazap.read scope is required; send-only requests are not supported",
                    state.as_deref(),
                    &manager.base_url,
                ));
            }
            Err(_) => {
                return redirect_response(error_redirect(
                    redirect_uri,
                    "invalid_scope",
                    "Unknown scope",
                    state.as_deref(),
                    &manager.base_url,
                ));
            }
        },
        _ => client.requested,
    };
    if !requested.read {
        return redirect_response(error_redirect(
            redirect_uri,
            "invalid_scope",
            "The brazap.read scope is required",
            state.as_deref(),
            &manager.base_url,
        ));
    }
    let resource = match params.get("resource").filter(|value| !value.is_empty()) {
        Some(requested) => {
            if !resource_uri_ok(&manager.base_url, requested) {
                return redirect_response(error_redirect(
                    redirect_uri,
                    "invalid_target",
                    "Unknown resource",
                    state.as_deref(),
                    &manager.base_url,
                ));
            }
            requested.clone()
        }
        None => format!("{}/mcp", manager.base_url),
    };

    let id = random_hex(16);
    let now = now();
    let pending = Pending {
        id: id.clone(),
        client_id: client.id.clone(),
        name: if manager.service.config.mcp_origin.is_some() {
            format!(
                "{} · {}",
                &blake3::hash(id.as_bytes()).to_hex()[..8],
                client.name
            )
        } else {
            client.name.clone()
        },
        redirect_uri: redirect_uri.clone(),
        challenge: challenge.clone(),
        state: state.clone(),
        requested,
        resource: Some(resource),
        expires_at: now + APPROVAL_TTL,
    };
    {
        let mut inner = manager.state.lock().await;
        prune(&mut inner, now);
        if !allow_new_request(&mut inner, now) {
            drop(inner);
            return redirect_response(error_redirect(
                redirect_uri,
                "temporarily_unavailable",
                "Too many new authorization requests. Wait a moment and try again.",
                state.as_deref(),
                &manager.base_url,
            ));
        }
        let superseded: Vec<String> = inner
            .pending
            .values()
            .filter(|old| old.client_id == client.id)
            .map(|old| old.id.clone())
            .collect();
        for old in superseded {
            if let Some(old) = inner.pending.remove(&old) {
                let redirect = error_redirect(
                    &old.redirect_uri,
                    "access_denied",
                    "Superseded by a newer authorization request",
                    old.state.as_deref(),
                    &manager.base_url,
                );
                inner
                    .completed
                    .insert(old.id, Completed::denied(redirect, now));
            }
        }
        if inner.pending.len() >= MAX_PENDING {
            drop(inner);
            return redirect_response(error_redirect(
                redirect_uri,
                "temporarily_unavailable",
                "Too many pending authorization requests",
                state.as_deref(),
                &manager.base_url,
            ));
        }
        inner.pending.insert(id.clone(), pending);
    }
    manager.service.changed();
    let language = manager
        .service
        .settings
        .read()
        .await
        .appearance
        .language
        .clone();
    let name = if manager.service.config.mcp_origin.is_some() {
        format!(
            "{} · {}",
            &blake3::hash(id.as_bytes()).to_hex()[..8],
            client.name
        )
    } else {
        client.name
    };
    html_response(approval::page(&language, &id, &name, requested))
}

async fn authorize_status(
    State(manager): State<Arc<Manager>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let origin = match guard(&manager, &headers, false).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    if !active(&manager) {
        return finish(service_unavailable(), origin.as_deref());
    }
    if !valid_secret(&id) {
        return finish(
            json_response(StatusCode::OK, json!({"status":"unknown"})),
            origin.as_deref(),
        );
    }
    let now = now();
    let mut state = manager.state.lock().await;
    prune(&mut state, now);
    let status = if state.pending.contains_key(&id) {
        json!({"status":"pending"})
    } else if let Some(completed) = state.completed.get(&id) {
        match &completed.outcome {
            Outcome::Approved(redirect) => json!({"status":"approved","redirect":redirect}),
            Outcome::Denied(redirect) => json!({"status":"denied","redirect":redirect}),
            Outcome::Expired => json!({"status":"expired"}),
        }
    } else {
        json!({"status":"unknown"})
    };
    drop(state);
    finish(json_response(StatusCode::OK, status), origin.as_deref())
}

async fn token(State(manager): State<Arc<Manager>>, headers: HeaderMap, body: Bytes) -> Response {
    let origin = match guard(&manager, &headers, true).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let response = token_inner(&manager, &headers, body).await;
    finish(response, origin.as_deref())
}

async fn token_inner(manager: &Arc<Manager>, headers: &HeaderMap, body: Bytes) -> Response {
    if !active(manager) {
        return service_unavailable();
    }
    let params = match parse_params(headers, &body) {
        Ok(params) => params,
        Err(response) => return response,
    };
    match params.get("grant_type").map(String::as_str) {
        Some("authorization_code") => authorization_code_grant(manager, &params).await,
        Some("refresh_token") => refresh_token_grant(manager, &params).await,
        Some(_) => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "Only authorization_code and refresh_token are supported",
            None,
        ),
        None => oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "grant_type is required",
            None,
        ),
    }
}

async fn authorization_code_grant(
    manager: &Arc<Manager>,
    params: &HashMap<String, String>,
) -> Response {
    let (Some(code), Some(client_id), Some(redirect_uri), Some(verifier)) = (
        params.get("code"),
        params.get("client_id"),
        params.get("redirect_uri"),
        params.get("code_verifier"),
    ) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code, client_id, redirect_uri and code_verifier are required",
            None,
        );
    };
    if !valid_verifier(verifier) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "The PKCE verifier is malformed",
            None,
        );
    }
    let now = now();
    let (record, effective) = {
        let mut state = manager.state.lock().await;
        prune(&mut state, now);
        // A code is single-use even when the verifier is wrong.
        let Some(record) = state.codes.remove(code) else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Unknown or already used authorization code",
                None,
            );
        };
        if record.expires_at <= now {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Expired authorization code",
                None,
            );
        }
        if record.client_id != *client_id || record.redirect_uri != *redirect_uri {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The authorization code was not issued to this client",
                None,
            );
        }
        let Some(approved) = state
            .clients
            .get(client_id)
            .and_then(|client| client.approved)
        else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The client was revoked",
                None,
            );
        };
        let Some(effective) = effective_scopes(record.scopes, approved) else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The client no longer has access",
                None,
            );
        };
        (record, effective)
    };
    if let Some(resource) = params.get("resource").filter(|value| !value.is_empty()) {
        let matches = resource_uri_ok(&manager.base_url, resource)
            && record.resource.as_deref().is_none_or(|expected| {
                expected == resource || resource_uri_ok(&manager.base_url, expected)
            });
        if !matches {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_target",
                "The resource does not match the authorization request",
                None,
            );
        }
    }
    let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    if !constant_time_eq(expected.as_bytes(), record.challenge.as_bytes()) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "PKCE verification failed",
            None,
        );
    }
    issue_tokens(manager, &record.client_id, effective).await
}

async fn refresh_token_grant(manager: &Arc<Manager>, params: &HashMap<String, String>) -> Response {
    let (Some(refresh), Some(client_id)) = (params.get("refresh_token"), params.get("client_id"))
    else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "refresh_token and client_id are required",
            None,
        );
    };
    if let Some(resource) = params.get("resource").filter(|value| !value.is_empty())
        && !resource_uri_ok(&manager.base_url, resource)
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "Unknown resource",
            None,
        );
    }
    let requested_scope = match params.get("scope").filter(|scope| !scope.trim().is_empty()) {
        Some(scope) => match Scopes::parse(scope) {
            Ok(scopes) => Some(scopes),
            Err(_) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_scope",
                    "Unknown scope",
                    None,
                );
            }
        },
        None => None,
    };
    let now = now();
    let hash = token_hash(refresh);
    let (record, effective) = {
        let mut state = manager.state.lock().await;
        prune(&mut state, now);
        let Some(record) = state.refresh.get(&hash).cloned() else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Unknown or revoked refresh token",
                None,
            );
        };
        if record.expires_at <= now || record.client_id != *client_id {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The refresh token is no longer valid",
                None,
            );
        }
        let Some(approved) = state
            .clients
            .get(client_id)
            .and_then(|client| client.approved)
        else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The client was revoked",
                None,
            );
        };
        let Some(effective) = effective_scopes(record.scopes, approved) else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The client no longer has access",
                None,
            );
        };
        if !effective.read {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_scope",
                "The brazap.read scope is required",
                None,
            );
        }
        (record, effective)
    };
    let scopes = match requested_scope {
        Some(requested) => {
            let requested = intersect_scopes(requested, effective);
            if !requested.read {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_scope",
                    "The brazap.read scope is required",
                    None,
                );
            }
            requested
        }
        None => effective,
    };

    let access = random_hex(32);
    let refresh = random_hex(32);
    let access_hash = token_hash(&access);
    let refresh_hash = token_hash(&refresh);
    let resource = format!("{}/mcp", manager.base_url);
    // Revoke the old refresh token and insert the new pair in one SQLite
    // transaction. A concurrent refresh therefore cannot win twice, and a
    // failed revoke never emits a replacement pair.
    let rotated = match rotate_refresh_tokens(
        &manager.service,
        &hash,
        &access_hash,
        &refresh_hash,
        client_id,
        &record.grant_id,
        scopes,
        now,
        &resource,
    )
    .await
    {
        Ok(rotation) => rotation,
        Err(error) => {
            log::error!("Could not rotate an MCP refresh token: {error:#}");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "Could not save the rotated tokens",
                None,
            );
        }
    };
    match rotated {
        Rotation::Rotated => {}
        Rotation::AlreadyUsed => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The refresh token was already used or revoked",
                None,
            );
        }
        Rotation::Quota => {
            return oauth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "temporarily_unavailable",
                "This MCP client has too many active tokens",
                None,
            );
        }
    }

    // The database is authoritative. Only after it commits do we replace the
    // in-memory token. Re-check the client and grant so a concurrent revoke or
    // downgrade is not undone by this refresh.
    let mut state = manager.state.lock().await;
    let current = state
        .clients
        .get(client_id)
        .and_then(|client| client.approved);
    let Some(final_scopes) = current.and_then(|approved| effective_scopes(scopes, approved)) else {
        state.refresh.remove(&hash);
        drop(state);
        let _ = revoke_token_hashes(&manager.service, &[access_hash, refresh_hash], now).await;
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "The client no longer has access",
            None,
        );
    };
    if state.refresh.remove(&hash).is_none() {
        // The old token was revoked between our transaction and this update.
        drop(state);
        let _ = revoke_token_hashes(&manager.service, &[access_hash, refresh_hash], now).await;
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "The refresh token was revoked",
            None,
        );
    }
    state.access.insert(
        access_hash,
        TokenRecord {
            client_id: client_id.into(),
            grant_id: record.grant_id.clone(),
            scopes: final_scopes,
            expires_at: now + ACCESS_TTL,
        },
    );
    state.refresh.insert(
        refresh_hash,
        TokenRecord {
            client_id: client_id.into(),
            grant_id: record.grant_id.clone(),
            scopes: final_scopes,
            expires_at: now + REFRESH_TTL,
        },
    );
    drop(state);
    manager.service.changed();
    token_response(access, refresh, final_scopes)
}

async fn issue_tokens(manager: &Arc<Manager>, client_id: &str, scopes: Scopes) -> Response {
    let access = random_hex(32);
    let refresh = random_hex(32);
    let access_hash = token_hash(&access);
    let refresh_hash = token_hash(&refresh);
    let grant_id = random_hex(16);
    let now = now();
    let resource = format!("{}/mcp", manager.base_url);
    match insert_token_pair(
        &manager.service,
        &access_hash,
        &refresh_hash,
        client_id,
        &grant_id,
        scopes,
        now,
        &resource,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            return oauth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "temporarily_unavailable",
                "This MCP client has too many active tokens",
                None,
            );
        }
        Err(error) => {
            log::error!("Could not persist an MCP token pair: {error:#}");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "Could not save the tokens",
                None,
            );
        }
    }
    let mut state = manager.state.lock().await;
    let current = state
        .clients
        .get(client_id)
        .and_then(|client| client.approved);
    let Some(final_scopes) = current.and_then(|approved| effective_scopes(scopes, approved)) else {
        drop(state);
        let _ = revoke_token_hashes(&manager.service, &[access_hash, refresh_hash], now).await;
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "The client no longer has access",
            None,
        );
    };
    if !final_scopes.read {
        drop(state);
        let _ = revoke_token_hashes(&manager.service, &[access_hash, refresh_hash], now).await;
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "The brazap.read scope is required",
            None,
        );
    }
    state.access.insert(
        access_hash,
        TokenRecord {
            client_id: client_id.into(),
            grant_id: grant_id.clone(),
            scopes: final_scopes,
            expires_at: now + ACCESS_TTL,
        },
    );
    state.refresh.insert(
        refresh_hash,
        TokenRecord {
            client_id: client_id.into(),
            grant_id,
            scopes: final_scopes,
            expires_at: now + REFRESH_TTL,
        },
    );
    drop(state);
    manager.service.changed();
    token_response(access, refresh, final_scopes)
}

fn token_response(access: String, refresh: String, scopes: Scopes) -> Response {
    let mut response = json_response(
        StatusCode::OK,
        json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": ACCESS_TTL,
            "refresh_token": refresh,
            "scope": scopes.to_scope(),
        }),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

async fn revoke_token(
    State(manager): State<Arc<Manager>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let origin = match guard(&manager, &headers, true).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let response = revoke_token_inner(&manager, &headers, body).await;
    finish(response, origin.as_deref())
}

async fn revoke_token_inner(manager: &Arc<Manager>, headers: &HeaderMap, body: Bytes) -> Response {
    if !active(manager) {
        return service_unavailable();
    }
    let params = match parse_params(headers, &body) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let Some(raw) = params.get("token").filter(|token| !token.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "token is required",
            None,
        );
    };
    let hash = token_hash(raw);
    let now = now();
    // Look up without consuming anything. RFC 7009 requires client validation
    // before the request can affect state.
    let found = {
        let state = manager.state.lock().await;
        if let Some(record) = state.access.get(&hash) {
            Some((false, record.clone()))
        } else {
            state
                .refresh
                .get(&hash)
                .map(|record| (true, record.clone()))
        }
    };
    let Some((is_refresh, record)) = found else {
        return ok_empty_response();
    };
    if params
        .get("client_id")
        .is_some_and(|requested| requested != &record.client_id)
    {
        return oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "The token does not belong to this client",
            None,
        );
    }
    // Persist first. A failed write leaves the in-memory token untouched and
    // is reported to the caller instead of pretending the token was revoked.
    let revoked = if is_refresh {
        revoke_grant(&manager.service, &record.client_id, &record.grant_id, now).await
    } else {
        revoke_token_row(&manager.service, &hash, now).await
    };
    let revoked = match revoked {
        Ok(count) => count,
        Err(error) => {
            log::error!("Could not persist an MCP token revocation: {error:#}");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "Could not revoke the token",
                None,
            );
        }
    };
    if revoked == 0 {
        let state = manager.state.lock().await;
        let still_present = if is_refresh {
            state.refresh.contains_key(&hash)
                || state.access.values().any(|token| {
                    token.client_id == record.client_id && token.grant_id == record.grant_id
                })
        } else {
            state.access.contains_key(&hash)
        };
        drop(state);
        if !still_present {
            // A concurrent revocation won the race; revocation is idempotent.
            return ok_empty_response();
        }
        log::warn!("An MCP token existed in memory but not in SQLite");
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "Could not revoke the token",
            None,
        );
    }
    let mut state = manager.state.lock().await;
    if is_refresh {
        // A refresh token is the grant handle: revoking it also invalidates
        // every access/refresh token issued by that grant and their sessions.
        let mut access_hashes = Vec::new();
        state.access.retain(|hash, token| {
            if token.client_id == record.client_id && token.grant_id == record.grant_id {
                access_hashes.push(hash.clone());
                false
            } else {
                true
            }
        });
        state.refresh.retain(|_, token| {
            !(token.client_id == record.client_id && token.grant_id == record.grant_id)
        });
        state
            .sessions
            .retain(|_, session| !access_hashes.contains(&session.token_hash));
    } else {
        state.access.remove(&hash);
        state
            .sessions
            .retain(|_, session| session.token_hash != hash);
    }
    drop(state);
    manager.changed.notify_waiters();
    manager.service.changed();
    ok_empty_response()
}

fn ok_empty_response() -> Response {
    let mut response = json_response(StatusCode::OK, json!({}));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn guard(
    manager: &Arc<Manager>,
    headers: &HeaderMap,
    cors: bool,
) -> Result<Option<String>, Response> {
    // Never derive an OAuth issuer from Host or forwarded headers.
    let public = manager.base_url.strip_prefix("https://");
    let valid_host = match public {
        Some(expected) => headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| h.eq_ignore_ascii_case(expected)),
        None => host_allowed(headers, manager.port),
    };
    if !valid_host || headers.get_all(header::HOST).iter().count() != 1 {
        return Err(text_response(
            StatusCode::MISDIRECTED_REQUEST,
            "Invalid Host for the local Brazap MCP server",
        ));
    }
    let origin = match headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    {
        None => None,
        Some(origin)
            if origin == manager.base_url
                || (public.is_none() && origin_allowed(origin))
                || (public.is_some() && explicitly_allowed(origin)) =>
        {
            Some(origin.to_owned())
        }
        Some(_) => {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "Origin is not allowed for the local Brazap MCP server",
            ));
        }
    };
    if cors && headers.contains_key(header::ORIGIN) && origin.is_none() {
        return Err(text_response(
            StatusCode::FORBIDDEN,
            "Origin is not allowed",
        ));
    }
    if !active(manager) {
        return Err(service_unavailable());
    }
    Ok(origin)
}

fn active(manager: &Manager) -> bool {
    manager.active.load(Ordering::SeqCst)
}

fn host_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let host_port = authority.port_u16();
    if host_port != Some(port) && !(port == 80 && host_port.is_none()) {
        return false;
    }
    let host = authority.host();
    host.eq_ignore_ascii_case("localhost")
        || host.eq_ignore_ascii_case("127.0.0.1")
        || host == "::1"
        || host == "[::1]"
}

fn explicitly_allowed(origin: &str) -> bool {
    std::env::var("BRAZAP_MCP_ALLOWED_ORIGINS")
        .ok()
        .is_some_and(|allowed| {
            allowed
                .split(',')
                .map(str::trim)
                .any(|allowed| allowed == origin)
        })
}

fn origin_allowed(origin: &str) -> bool {
    if explicitly_allowed(origin) {
        return true;
    }
    if origin == "null" || origin.contains('@') {
        return false;
    }
    let Ok(uri) = origin.parse::<axum::http::Uri>() else {
        return false;
    };
    if !matches!(uri.scheme_str(), Some("http" | "https")) {
        return false;
    }
    uri.host().is_some_and(loopback_host)
}

fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host == "[::1]"
        || host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false)
}

fn valid_redirect_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.len() > 2048 || uri.contains('#') || uri.trim() != uri {
        return false;
    }
    let Ok(uri) = uri.parse::<axum::http::Uri>() else {
        return false;
    };
    if uri
        .authority()
        .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return false;
    }
    match uri.scheme_str() {
        // Brazap is a local server for local public clients: a browser
        // callback may only return to this machine.
        Some("http" | "https") => uri.host().is_some_and(loopback_host),
        _ => false,
    }
}

fn valid_challenge(challenge: &str) -> bool {
    (43..=128).contains(&challenge.len())
        && challenge
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_secret(secret: &str) -> bool {
    (16..=128).contains(&secret.len()) && secret.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

fn resource_uri_ok(base_url: &str, value: &str) -> bool {
    let value = value.trim_end_matches('/');
    value == format!("{base_url}/mcp") || value == base_url.trim_end_matches('/')
}

fn sanitize_name(value: Option<&str>) -> String {
    let value = value.unwrap_or("MCP client").trim();
    let mut name: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(100)
        .collect();
    if name.is_empty() {
        name = "MCP client".into();
    }
    name
}

fn parse_params(headers: &HeaderMap, body: &[u8]) -> Result<HashMap<String, String>, Response> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if content_type.starts_with("application/json") {
        let value: Value = serde_json::from_slice(body).map_err(|_| {
            oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Malformed JSON body",
                None,
            )
        })?;
        let Some(object) = value.as_object() else {
            return Err(oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Expected a JSON object",
                None,
            ));
        };
        return Ok(object
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
            .collect());
    }
    serde_urlencoded::from_bytes::<HashMap<String, String>>(body).map_err(|_| {
        oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Malformed form body",
            None,
        )
    })
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn random_hex(bytes: usize) -> String {
    let mut value = String::with_capacity(bytes * 2);
    while value.len() < bytes * 2 {
        value.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    value.truncate(bytes * 2);
    value
}

fn token_hash(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut hash = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hash, "{byte:02x}");
    }
    hash
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn intersect_scopes(left: Scopes, right: Scopes) -> Scopes {
    Scopes {
        read: left.read && right.read,
        send: left.send && right.send,
    }
}

/// Scopes a token may actually exercise now: its original grant intersected
/// with the client's current approval. `None` means the client lost every
/// scope and the token must be refused.
fn effective_scopes(token: Scopes, approved: Scopes) -> Option<Scopes> {
    let scopes = intersect_scopes(token, approved);
    (scopes.read || scopes.send).then_some(scopes)
}

fn prune(state: &mut Inner, now: i64) {
    state.clients.retain(|_, client| {
        client.approved.is_some() || client.created_at + REGISTRATION_TTL > now
    });
    let expired: Vec<String> = state
        .pending
        .values()
        .filter(|pending| pending.expires_at <= now)
        .map(|pending| pending.id.clone())
        .collect();
    for id in expired {
        state.pending.remove(&id);
        state.completed.insert(id, Completed::expired(now));
    }
    state.completed.retain(|_, item| item.expires_at > now);
    state.codes.retain(|_, code| code.expires_at > now);
    state.sessions.retain(|_, session| {
        now.saturating_sub(session.last_seen.load(Ordering::Relaxed)) <= SESSION_IDLE
    });
    state.access.retain(|_, token| token.expires_at > now);
    state.refresh.retain(|_, token| token.expires_at > now);
    while state
        .new_requests
        .front()
        .is_some_and(|request| *request <= now - NEW_REQUEST_WINDOW)
    {
        state.new_requests.pop_front();
    }
    trim_completed(state);
}

fn allow_new_request(state: &mut Inner, now: i64) -> bool {
    while state
        .new_requests
        .front()
        .is_some_and(|request| *request <= now - NEW_REQUEST_WINDOW)
    {
        state.new_requests.pop_front();
    }
    if state.new_requests.len() >= MAX_NEW_REQUESTS {
        return false;
    }
    state.new_requests.push_back(now);
    true
}

fn trim_completed(state: &mut Inner) {
    while state.completed.len() > MAX_COMPLETED {
        let Some(oldest) = state
            .completed
            .iter()
            .min_by_key(|(_, item)| item.expires_at)
            .map(|(id, _)| id.clone())
        else {
            break;
        };
        state.completed.remove(&oldest);
    }
}

fn json_response(status: StatusCode, value: Value) -> Response {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body))
        .unwrap_or_else(|_| status.into_response())
}

fn html_response(html: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        )
        .header(header::X_FRAME_OPTIONS, "DENY")
        .body(Body::from(html))
        .unwrap_or_else(|_| StatusCode::OK.into_response())
}

fn text_response(status: StatusCode, message: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(message.to_owned()))
        .unwrap_or_else(|_| status.into_response())
}

fn oauth_error(
    status: StatusCode,
    error: &str,
    description: &str,
    state: Option<&str>,
) -> Response {
    let mut value = json!({
        "error": error,
        "error_description": description,
    });
    if let Some(state) = state {
        value["state"] = json!(state);
    }
    let mut response = json_response(status, value);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

fn oauth_page_error(message: &str) -> Response {
    html_response(format!(
        "<!doctype html><meta charset=utf-8><title>Brazap</title><body style=\"background:#0e1116;color:#e8edf4;font:15px system-ui;padding:48px;max-width:640px;margin:auto\"><h1 style=\"font-size:22px\">Authorization error</h1><p>{}</p></body>",
        escape_html(message)
    ))
}

fn service_unavailable() -> Response {
    text_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "The Brazap MCP server is off. Turn it on in Settings → MCP.",
    )
}

fn accepted() -> Response {
    Response::builder()
        .status(StatusCode::ACCEPTED)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::ACCEPTED.into_response())
}

fn with_session(mut response: Response, session: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(session) {
        response.headers_mut().insert("mcp-session-id", value);
    }
    response
}

fn unauthorized(manager: &Manager, error: Option<&str>) -> Response {
    let mut challenge = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        manager.base_url
    );
    if let Some(error) = error {
        challenge.push_str(&format!(", error=\"{error}\""));
    }
    challenge.push_str(&format!(", scope=\"{READ_SCOPE} {SEND_SCOPE}\""));
    let mut response = text_response(StatusCode::UNAUTHORIZED, "Authorization required");
    if let Ok(value) = HeaderValue::from_str(&challenge) {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

fn finish(mut response: Response, origin: Option<&str>) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Some(origin) = origin
        && let Ok(value) = HeaderValue::from_str(origin)
    {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("mcp-session-id, www-authenticate"),
        );
    }
    response
}

fn redirect_response(target: String) -> Response {
    html_response(format!(
        "<!doctype html><meta charset=utf-8><meta http-equiv=\"refresh\" content=\"0;url={}\"><title>Brazap</title><body style=\"background:#0e1116;color:#e8edf4;font:15px system-ui;padding:48px\">Returning to your agent…</body>",
        escape_html(&target)
    ))
}

fn success_redirect(redirect_uri: &str, code: &str, state: Option<&str>, issuer: &str) -> String {
    with_query(
        redirect_uri,
        &[
            ("code", code),
            ("state", state.unwrap_or_default()),
            ("iss", issuer),
        ],
    )
}

fn error_redirect(
    redirect_uri: &str,
    error: &str,
    description: &str,
    state: Option<&str>,
    issuer: &str,
) -> String {
    with_query(
        redirect_uri,
        &[
            ("error", error),
            ("error_description", description),
            ("state", state.unwrap_or_default()),
            ("iss", issuer),
        ],
    )
}

fn with_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let mut value = base.to_owned();
    let mut first = !base.contains('?');
    for (key, item) in pairs {
        if item.is_empty() {
            continue;
        }
        value.push(if first { '?' } else { '&' });
        first = false;
        value.push_str(&url_encode(key));
        value.push('=');
        value.push_str(&url_encode(item));
    }
    value
}

fn url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

// --- SQLite persistence -------------------------------------------------

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS brazap_mcp_clients(
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    redirect_uris TEXT NOT NULL,
    requested_scopes TEXT NOT NULL,
    approved_scopes TEXT,
    created_at INTEGER NOT NULL,
    approved_at INTEGER,
    revoked_at INTEGER
);
CREATE TABLE IF NOT EXISTS brazap_mcp_tokens(
    token_hash TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    client_id TEXT NOT NULL,
    scopes TEXT NOT NULL,
    resource TEXT,
    grant_id TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    revoked_at INTEGER
);
CREATE INDEX IF NOT EXISTS brazap_mcp_tokens_client
    ON brazap_mcp_tokens(client_id);
";

#[derive(QueryableByName)]
struct ClientRow {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Text)]
    redirect_uris: String,
    #[diesel(sql_type = Text)]
    requested_scopes: String,
    #[diesel(sql_type = Nullable<Text>)]
    approved_scopes: Option<String>,
    #[diesel(sql_type = BigInt)]
    created_at: i64,
    #[diesel(sql_type = Nullable<BigInt>)]
    approved_at: Option<i64>,
}

#[derive(QueryableByName)]
struct ColumnRow {
    #[diesel(sql_type = Text)]
    name: String,
}

#[derive(QueryableByName)]
struct TokenRow {
    #[diesel(sql_type = Text)]
    token_hash: String,
    #[diesel(sql_type = Text)]
    kind: String,
    #[diesel(sql_type = Text)]
    client_id: String,
    #[diesel(sql_type = Text)]
    scopes: String,
    #[diesel(sql_type = Nullable<Text>)]
    grant_id: Option<String>,
    #[diesel(sql_type = BigInt)]
    expires_at: i64,
    #[diesel(sql_type = Nullable<BigInt>)]
    revoked_at: Option<i64>,
}

async fn migrate(service: &Arc<Service>) -> Result<()> {
    use diesel::connection::SimpleConnection;
    service
        .archive
        .sql()
        .run(|connection| {
            connection.batch_execute(SCHEMA).map_err(db_error)?;
            let columns = diesel::sql_query("PRAGMA table_info(brazap_mcp_tokens)")
                .load::<ColumnRow>(connection)
                .map_err(db_error)?;
            if !columns.iter().any(|column| column.name == "grant_id") {
                connection
                    .batch_execute("ALTER TABLE brazap_mcp_tokens ADD COLUMN grant_id TEXT")
                    .map_err(db_error)?;
            }
            // Tokens issued before grants were tracked become one grant per
            // client, so refresh revocation can still find all of them.
            connection
                .batch_execute(
                    "UPDATE brazap_mcp_tokens SET grant_id='legacy:' || client_id                      WHERE grant_id IS NULL",
                )
                .map_err(db_error)?;
            // Registrations that were never approved are ephemeral and cannot
            // occupy the durable client quota.
            connection
                .batch_execute(
                    "DELETE FROM brazap_mcp_clients WHERE approved_at IS NULL AND revoked_at IS NULL",
                )
                .map_err(db_error)?;
            Ok(())
        })
        .await?;
    cleanup_tokens(service).await?;
    Ok(())
}

async fn cleanup_tokens(service: &Arc<Service>) -> Result<()> {
    let now = now();
    let obsolete = now - REVOKED_TOKEN_RETENTION;
    service
        .archive
        .sql()
        .run(move |connection| {
            diesel::sql_query(
                "DELETE FROM brazap_mcp_tokens WHERE expires_at <= ?                  OR (revoked_at IS NOT NULL AND revoked_at <= ?)",
            )
            .bind::<BigInt, _>(now)
            .bind::<BigInt, _>(obsolete)
            .execute(connection)
            .map_err(db_error)?;
            Ok(())
        })
        .await?;
    Ok(())
}

async fn load_persisted(
    service: &Arc<Service>,
) -> Result<(
    HashMap<String, Client>,
    HashMap<String, TokenRecord>,
    HashMap<String, TokenRecord>,
)> {
    let clients = service
        .archive
        .sql()
        .read(|connection| {
            diesel::sql_query(
                "SELECT id,name,redirect_uris,requested_scopes,approved_scopes,created_at,approved_at \
                 FROM brazap_mcp_clients WHERE revoked_at IS NULL AND approved_at IS NOT NULL ORDER BY created_at",
            )
            .load::<ClientRow>(connection)
            .map_err(db_error)
        })
        .await?;
    let now = now();
    let mut approved = HashMap::new();
    for row in clients {
        if row.approved_at.is_none() {
            continue;
        }
        let Ok(redirect_uris) = serde_json::from_str::<Vec<String>>(&row.redirect_uris) else {
            log::warn!("Ignoring an MCP client with invalid redirect URIs");
            continue;
        };
        let Ok(requested) = Scopes::parse(&row.requested_scopes) else {
            log::warn!("Ignoring an MCP client with invalid requested scopes");
            continue;
        };
        let Some(approved_scopes) = row
            .approved_scopes
            .as_deref()
            .and_then(|value| Scopes::parse(value).ok())
        else {
            continue;
        };
        approved.insert(
            row.id.clone(),
            Client {
                id: row.id,
                name: row.name,
                redirect_uris,
                requested,
                approved: Some(approved_scopes),
                created_at: row.created_at,
            },
        );
    }
    let clients = approved;
    let resource = format!("{}/mcp", service.config.mcp_base());
    let tokens = service
        .archive
        .sql()
        .read(move |connection| {
            diesel::sql_query(
                "SELECT token_hash,kind,client_id,scopes,grant_id,expires_at,revoked_at \
                 FROM brazap_mcp_tokens WHERE revoked_at IS NULL AND expires_at > ? AND resource = ?",
            )
            .bind::<BigInt, _>(now)
            .bind::<Text,_>(resource)
            .load::<TokenRow>(connection)
            .map_err(db_error)
        })
        .await?;
    let mut access = HashMap::new();
    let mut refresh = HashMap::new();
    for row in tokens {
        if row.revoked_at.is_some() {
            continue;
        }
        let Some(Some(approved)) = clients.get(&row.client_id).map(|client| client.approved) else {
            continue;
        };
        let Ok(scopes) = Scopes::parse(&row.scopes) else {
            continue;
        };
        let Some(scopes) = effective_scopes(scopes, approved) else {
            continue;
        };
        let grant_id = row
            .grant_id
            .clone()
            .unwrap_or_else(|| format!("legacy:{}", row.client_id));
        let record = TokenRecord {
            client_id: row.client_id,
            grant_id,
            scopes,
            expires_at: row.expires_at,
        };
        match row.kind.as_str() {
            "access" => {
                access.insert(row.token_hash, record);
            }
            "refresh" => {
                refresh.insert(row.token_hash, record);
            }
            _ => {}
        }
    }
    Ok((clients, access, refresh))
}

async fn approve_client(service: &Arc<Service>, client: &Client, scopes: Scopes) -> Result<()> {
    let id = client.id.clone();
    let name = client.name.clone();
    let redirect_uris = serde_json::to_string(&client.redirect_uris)?;
    let requested = client.requested.to_scope();
    let approved = scopes.to_scope();
    let created_at = client.created_at;
    let now = now();
    let changed = service
        .archive
        .sql()
        .run(move |connection| {
            diesel::sql_query(
                "INSERT INTO brazap_mcp_clients(id,name,redirect_uris,requested_scopes,approved_scopes,created_at,approved_at,revoked_at)                  VALUES(?,?,?,?,?,?,?,NULL)                  ON CONFLICT(id) DO UPDATE SET                      name=excluded.name,                      redirect_uris=excluded.redirect_uris,                      requested_scopes=excluded.requested_scopes,                      approved_scopes=excluded.approved_scopes,                      approved_at=excluded.approved_at                  WHERE brazap_mcp_clients.revoked_at IS NULL",
            )
            .bind::<Text, _>(id)
            .bind::<Text, _>(name)
            .bind::<Text, _>(redirect_uris)
            .bind::<Text, _>(requested)
            .bind::<Text, _>(approved)
            .bind::<BigInt, _>(created_at)
            .bind::<BigInt, _>(now)
            .execute(connection)
            .map_err(db_error)
        })
        .await?;
    ensure!(changed > 0, "The MCP client was revoked");
    Ok(())
}

async fn revoke_client(service: &Arc<Service>, id: &str, now: i64) -> Result<usize> {
    let id = id.to_owned();
    let tokens = id.clone();
    let changed = service
        .archive
        .sql()
        .run(move |connection| {
            connection
                .transaction::<usize, diesel::result::Error, _>(|connection| {
                    let changed = diesel::sql_query(
                        "UPDATE brazap_mcp_clients SET revoked_at=COALESCE(revoked_at,?) WHERE id=?",
                    )
                    .bind::<BigInt, _>(now)
                    .bind::<Text, _>(id)
                    .execute(connection)?;
                    diesel::sql_query(
                        "UPDATE brazap_mcp_tokens SET revoked_at=COALESCE(revoked_at,?) \
                         WHERE client_id=? AND revoked_at IS NULL",
                    )
                    .bind::<BigInt, _>(now)
                    .bind::<Text, _>(tokens)
                    .execute(connection)?;
                    Ok(changed)
                })
                .map_err(db_error)
        })
        .await?;
    Ok(changed)
}

#[derive(QueryableByName)]
struct TokenCountRow {
    #[diesel(sql_type = BigInt)]
    count: i64,
}

fn active_token_count(
    connection: &mut diesel::SqliteConnection,
    client_id: &str,
    now: i64,
) -> diesel::QueryResult<i64> {
    Ok(diesel::sql_query(
        "SELECT COUNT(*) AS count FROM brazap_mcp_tokens \
         WHERE client_id=? AND revoked_at IS NULL AND expires_at > ?",
    )
    .bind::<Text, _>(client_id)
    .bind::<BigInt, _>(now)
    .get_result::<TokenCountRow>(connection)?
    .count)
}

fn insert_token_query(
    connection: &mut diesel::SqliteConnection,
    hash: &str,
    kind: &str,
    client_id: &str,
    grant_id: &str,
    scopes: &str,
    resource: &str,
    created_at: i64,
    expires_at: i64,
) -> diesel::QueryResult<usize> {
    diesel::sql_query(
        "INSERT OR REPLACE INTO brazap_mcp_tokens(token_hash,kind,client_id,grant_id,scopes,resource,created_at,expires_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind::<Text, _>(hash)
    .bind::<Text, _>(kind)
    .bind::<Text, _>(client_id)
    .bind::<Text, _>(grant_id)
    .bind::<Text, _>(scopes)
    .bind::<Nullable<Text>, _>(Some(resource))
    .bind::<BigInt, _>(created_at)
    .bind::<BigInt, _>(expires_at)
    .execute(connection)
}

async fn insert_token_pair(
    service: &Arc<Service>,
    access_hash: &str,
    refresh_hash: &str,
    client_id: &str,
    grant_id: &str,
    scopes: Scopes,
    now: i64,
    resource: &str,
) -> Result<bool> {
    let access = access_hash.to_owned();
    let refresh = refresh_hash.to_owned();
    let client_id = client_id.to_owned();
    let grant_id = grant_id.to_owned();
    let scopes = scopes.to_scope();
    let resource = resource.to_owned();
    let inserted = service
        .archive
        .sql()
        .run(move |connection| {
            connection
                .transaction::<bool, diesel::result::Error, _>(|connection| {
                    let count = active_token_count(connection, &client_id, now)?;
                    if count + 2 > MAX_TOKENS_PER_CLIENT as i64 {
                        return Ok(false);
                    }
                    insert_token_query(
                        connection,
                        &access,
                        "access",
                        &client_id,
                        &grant_id,
                        &scopes,
                        &resource,
                        now,
                        now + ACCESS_TTL,
                    )?;
                    insert_token_query(
                        connection,
                        &refresh,
                        "refresh",
                        &client_id,
                        &grant_id,
                        &scopes,
                        &resource,
                        now,
                        now + REFRESH_TTL,
                    )?;
                    Ok(true)
                })
                .map_err(db_error)
        })
        .await?;
    Ok(inserted)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rotation {
    Rotated,
    AlreadyUsed,
    Quota,
}

/// Atomically revoke one refresh token and insert its replacement pair.
async fn rotate_refresh_tokens(
    service: &Arc<Service>,
    old_hash: &str,
    access_hash: &str,
    refresh_hash: &str,
    client_id: &str,
    grant_id: &str,
    scopes: Scopes,
    now: i64,
    resource: &str,
) -> Result<Rotation> {
    let old_hash = old_hash.to_owned();
    let access = access_hash.to_owned();
    let refresh = refresh_hash.to_owned();
    let client_id = client_id.to_owned();
    let grant_id = grant_id.to_owned();
    let scopes = scopes.to_scope();
    let resource = resource.to_owned();
    let rotation = service
        .archive
        .sql()
        .run(move |connection| {
            connection
                .transaction::<Rotation, diesel::result::Error, _>(|connection| {
                    // Rotation revokes one refresh token and adds an access
                    // and a refresh token: the active count grows by one.
                    let count = active_token_count(connection, &client_id, now)?;
                    if count + 1 > MAX_TOKENS_PER_CLIENT as i64 {
                        return Ok(Rotation::Quota);
                    }
                    let revoked = diesel::sql_query(
                        "UPDATE brazap_mcp_tokens SET revoked_at=? \
                         WHERE token_hash=? AND kind='refresh' AND revoked_at IS NULL",
                    )
                    .bind::<BigInt, _>(now)
                    .bind::<Text, _>(old_hash)
                    .execute(connection)?;
                    if revoked == 0 {
                        return Ok(Rotation::AlreadyUsed);
                    }
                    insert_token_query(
                        connection,
                        &access,
                        "access",
                        &client_id,
                        &grant_id,
                        &scopes,
                        &resource,
                        now,
                        now + ACCESS_TTL,
                    )?;
                    insert_token_query(
                        connection,
                        &refresh,
                        "refresh",
                        &client_id,
                        &grant_id,
                        &scopes,
                        &resource,
                        now,
                        now + REFRESH_TTL,
                    )?;
                    Ok(Rotation::Rotated)
                })
                .map_err(db_error)
        })
        .await?;
    Ok(rotation)
}

async fn revoke_token_hashes(service: &Arc<Service>, hashes: &[String], now: i64) -> Result<()> {
    let hashes = hashes.to_vec();
    service
        .archive
        .sql()
        .run(move |connection| {
            connection
                .transaction::<(), diesel::result::Error, _>(|connection| {
                    for hash in &hashes {
                        diesel::sql_query(
                            "UPDATE brazap_mcp_tokens SET revoked_at=COALESCE(revoked_at,?) \
                             WHERE token_hash=?",
                        )
                        .bind::<BigInt, _>(now)
                        .bind::<Text, _>(hash)
                        .execute(connection)?;
                    }
                    Ok(())
                })
                .map_err(db_error)
        })
        .await?;
    Ok(())
}

async fn revoke_grant(
    service: &Arc<Service>,
    client_id: &str,
    grant_id: &str,
    now: i64,
) -> Result<usize> {
    let client_id = client_id.to_owned();
    let grant_id = grant_id.to_owned();
    let changed = service
        .archive
        .sql()
        .run(move |connection| {
            diesel::sql_query(
                "UPDATE brazap_mcp_tokens SET revoked_at=COALESCE(revoked_at,?) \
                 WHERE client_id=? AND grant_id=? AND revoked_at IS NULL",
            )
            .bind::<BigInt, _>(now)
            .bind::<Text, _>(client_id)
            .bind::<Text, _>(grant_id)
            .execute(connection)
            .map_err(db_error)
        })
        .await?;
    Ok(changed)
}

async fn revoke_token_row(service: &Arc<Service>, hash: &str, now: i64) -> Result<usize> {
    let hash = hash.to_owned();
    let changed = service
        .archive
        .sql()
        .run(move |connection| {
            diesel::sql_query(
                "UPDATE brazap_mcp_tokens SET revoked_at=COALESCE(revoked_at,?) \
                 WHERE token_hash=?",
            )
            .bind::<BigInt, _>(now)
            .bind::<Text, _>(hash)
            .execute(connection)
            .map_err(db_error)
        })
        .await?;
    Ok(changed)
}

// Re-exported so axum's IntoResponse is in scope for status-only responses.
#[allow(dead_code)]
fn _assert_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Arc<Manager>>();
    assert_send_sync::<AuthToken>();
}
