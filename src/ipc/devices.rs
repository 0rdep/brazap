//! Desktop owner credentials. Independent of WhatsApp pairing and MCP grants.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Instant,
};
use tokio::sync::{Mutex, oneshot, watch};

const KEY: &str = "sync_devices_v1";
const TTL: Duration = Duration::from_secs(300);

#[derive(Debug)]
pub(crate) struct NotLinked;

impl std::fmt::Display for NotLinked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Device not linked or invitation expired")
    }
}
impl std::error::Error for NotLinked {}

fn secret() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(super) fn fingerprint(key: &str) -> String {
    blake3::hash(key.as_bytes()).to_hex().to_string()
}

const NAMES: &str = "sync_device_names_v1";
pub(super) const REQUEST_TTL: Duration = Duration::from_secs(120);

/// Labels are untrusted display text. Only the full key fingerprint grants access.
fn hostname(value: &str) -> String {
    let clean: String = value
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(48)
        .collect();
    if clean.is_empty() {
        "Brazap".into()
    } else {
        clean
    }
}

pub(crate) fn local_name() -> String {
    hostname(&gethostname::gethostname().to_string_lossy())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub(crate) struct Request {
    pub id: String,
    pub name: String,
    pub code: String,
}

struct Pending {
    request: Request,
    at: Instant,
    reply: oneshot::Sender<bool>,
}
impl Pending {
    fn active(&self) -> bool {
        self.at.elapsed() < REQUEST_TTL && !self.reply.is_closed()
    }
}

#[derive(Default)]
struct State {
    invite: Option<(String, Instant)>,
    devices: BTreeSet<String>,
    names: BTreeMap<String, String>,
    pending: Vec<Pending>,
    requests: VecDeque<Instant>,
}

pub(crate) struct Devices {
    state: Mutex<State>,
    trusted: watch::Sender<BTreeSet<String>>,
}

impl Devices {
    pub(crate) async fn load(archive: &crate::storage::Archive, server: bool) -> Result<Self> {
        let mut state = State::default();
        if server && let Some(value) = archive.preference(KEY.into()).await? {
            state.devices = serde_json::from_str(&value)?;
            if let Some(data) = archive.preference(NAMES.into()).await? {
                state.names = serde_json::from_str(&data)?;
                state.names.retain(|id, _| state.devices.contains(id));
            }
        }
        Ok(Self {
            trusted: watch::channel(state.devices.clone()).0,
            state: Mutex::new(state),
        })
    }

    async fn name(service: &Service, state: &mut State, id: &str, raw: &str) -> Result<()> {
        if state.names.contains_key(id) || raw.is_empty() {
            return Ok(());
        }
        let base = hostname(raw);
        let mut label = base.clone();
        while state
            .names
            .values()
            .any(|name| name.to_lowercase() == label.to_lowercase())
        {
            label = format!("{base}_{}", &secret()[..5]);
        }
        let mut names = state.names.clone();
        names.insert(id.into(), label);
        service
            .archive
            .set_preference(NAMES.into(), serde_json::to_string(&names)?)
            .await?;
        state.names = names;
        Ok(())
    }

    pub(crate) async fn requests(&self) -> Vec<Request> {
        self.state
            .lock()
            .await
            .pending
            .iter()
            .filter(|p| p.active())
            .map(|p| p.request.clone())
            .collect()
    }

    pub(super) async fn request(
        &self,
        service: &Service,
        auth: &Value,
    ) -> Result<(String, oneshot::Receiver<bool>)> {
        let id = checked_id(auth)?;
        let mut state = self.state.lock().await;
        state.pending.retain(Pending::active);
        state
            .requests
            .retain(|at| at.elapsed() < Duration::from_secs(60));
        ensure!(
            state.pending.len() < 6
                && state.requests.len() < 12
                && !state.devices.contains(&id)
                && !state.pending.iter().any(|p| p.request.id == id),
            "Request unavailable"
        );
        let code = loop {
            let candidate = secret()[..10].to_ascii_uppercase();
            if state.pending.iter().all(|p| p.request.code != candidate) {
                break candidate;
            }
        };
        let name = hostname(auth["hostname"].as_str().unwrap_or_default());
        let (reply, wait) = oneshot::channel();
        state.requests.push_back(Instant::now());
        state.pending.push(Pending {
            request: Request {
                id,
                name,
                code: code.clone(),
            },
            at: Instant::now(),
            reply,
        });
        service.changed();
        Ok((code, wait))
    }

    pub(super) async fn withdraw(&self, service: &Service, code: &str) {
        let mut state = self.state.lock().await;
        state.pending.retain(|p| p.request.code != code);
        service.changed();
    }

    async fn update(
        &self,
        service: &Service,
        state: &mut State,
        id: &str,
        add: bool,
    ) -> Result<()> {
        ensure!(
            id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid device code"
        );
        let mut next = state.devices.clone();
        if add {
            ensure!(next.len() < 64, "Too many devices");
            if let Some(name) = state
                .pending
                .iter()
                .find(|p| p.request.id == id)
                .map(|p| p.request.name.clone())
            {
                Self::name(service, state, id, &name).await?;
            }
            next.insert(id.to_ascii_lowercase());
        } else {
            ensure!(next.remove(id), "Unknown device");
            state.invite = None;
        }
        service
            .archive
            .set_preference(KEY.into(), serde_json::to_string(&next)?)
            .await?;
        state.devices = next.clone();
        self.trusted.send_replace(next);
        if !add {
            state.names.remove(id);
            service
                .archive
                .set_preference(NAMES.into(), serde_json::to_string(&state.names)?)
                .await?;
        }
        if let Some(index) = state
            .pending
            .iter()
            .position(|p| p.request.id.eq_ignore_ascii_case(id))
        {
            let _ = state.pending.remove(index).reply.send(add);
        }
        service.changed();
        Ok(())
    }

    pub(super) async fn authenticate(
        &self,
        service: &Service,
        auth: &Value,
    ) -> Result<watch::Receiver<BTreeSet<String>>> {
        let id = checked_id(auth)?;
        let mut state = self.state.lock().await;
        if !state.devices.contains(&id) {
            let code = auth["invite"].as_str().context("Device not linked")?;
            ensure!(
                state
                    .invite
                    .as_ref()
                    .is_some_and(|(hash, at)| at.elapsed() < TTL && *hash == fingerprint(code)),
                "Invalid or expired invitation"
            );
            state.invite = None;
            self.update(service, &mut state, &id, true).await?;
        }
        Self::name(
            service,
            &mut state,
            &id,
            auth["hostname"].as_str().unwrap_or_default(),
        )
        .await?;
        Ok(self.trusted.subscribe())
    }

    pub(crate) async fn manage(&self, service: &Service, params: &Value) -> Result<Value> {
        ensure!(service.config.server, "Start Brazap in server mode");
        let mut state = self.state.lock().await;
        match params["action"].as_str() {
            Some("invite") => {
                let code = secret();
                state.invite = Some((fingerprint(&code), Instant::now()));
                Ok(json!({"code":code,"expires_in":TTL.as_secs()}))
            }
            Some("devices") => Ok(
                json!({"devices":state.devices,"names":state.names,"pending":state.pending.iter().filter(|p|p.active()).map(|p| &p.request).collect::<Vec<_>>()}),
            ),
            Some("decide") => {
                let index = state
                    .pending
                    .iter()
                    .position(|p| {
                        p.active()
                            && p.request.id == params["id"]
                            && p.request.code == params["code"]
                    })
                    .context("Request expired")?;
                if params["allow"] == true {
                    let id = state.pending[index].request.id.clone();
                    self.update(service, &mut state, &id, true).await?;
                } else {
                    let _ = state.pending.remove(index).reply.send(false);
                    service.changed();
                }
                Ok(json!({"updated":true}))
            }
            Some(action @ ("approve" | "revoke")) => {
                let id = params["id"].as_str().context("Missing device code")?;
                let id = if action == "approve" && id.len() == 10 {
                    state
                        .pending
                        .iter()
                        .find(|p| p.active() && p.request.code.eq_ignore_ascii_case(id))
                        .context("Request expired")?
                        .request
                        .id
                        .clone()
                } else {
                    id.to_ascii_lowercase()
                };
                self.update(service, &mut state, &id, action == "approve")
                    .await?;
                Ok(json!({"updated":true}))
            }
            _ => bail!("Invalid device operation"),
        }
    }
}

fn checked_id(auth: &Value) -> Result<String> {
    let key = auth["key"].as_str().context("Missing credential")?;
    ensure!(
        key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid key"
    );
    let id = fingerprint(key);
    Ok(id)
}

pub(super) fn device_id(auth: &Value) -> String {
    fingerprint(auth["key"].as_str().unwrap_or_default())
}

pub(super) fn credential(config: &Config, create: bool) -> Result<String> {
    use std::io::Write;
    let path = config.data_dir.join("sync.key");
    if create && !path.exists() {
        let mut file = tempfile::NamedTempFile::new_in(&config.data_dir)?;
        file.write_all(secret().as_bytes())?;
        file.persist_noclobber(&path)?;
    }
    std::fs::read_to_string(path).context("Link this device with --pair or use --device-code first")
}

pub fn local_id(config: &Config) -> Result<String> {
    ensure!(
        config
            .connect
            .as_deref()
            .is_some_and(|h| h.starts_with("wss://")),
        "Use --connect wss://HOST"
    );
    Ok(fingerprint(&credential(config, true)?))
}

#[cfg(feature = "desktop")]
pub(crate) async fn ask(
    config: &Config,
    on_code: impl FnOnce(String) + Send + 'static,
) -> Result<()> {
    let host = config.connect.as_deref().context("Missing server")?;
    let key = credential(config, true)?;
    tokio::time::timeout(
        REQUEST_TTL + Duration::from_secs(15),
        super::socket::handshake(host, config.demo, &key, None, Some(Box::new(on_code)), None),
    )
    .await??;
    Ok(())
}

pub async fn pair(config: &Config, code: &str) -> Result<()> {
    let host = config.connect.as_deref().context("Missing server")?;
    let key = credential(config, true)?;
    let code = code.trim();
    ensure!(
        code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid invitation format"
    );
    tokio::time::timeout(
        Duration::from_secs(15),
        super::socket::connect(host, config.demo, &key, Some(code)),
    )
    .await??;
    Ok(())
}

pub async fn command(config: &Config, action: &str, id: Option<&str>) -> Result<()> {
    if matches!(action, "pair" | "device-code") {
        let host = config
            .connect
            .as_deref()
            .filter(|h| h.starts_with("wss://"))
            .context("Use --connect wss://HOST")?;
        let id = local_id(config)?;
        if action == "pair" {
            eprintln!("Enter the one-time Brazap invitation code:");
            let mut code = String::new();
            std::io::stdin().read_line(&mut code)?;
            pair(config, &code).await?;
            println!("Linked to {host}");
        }
        println!("Device code: {id}");
        return Ok(());
    }
    let result = Remote::load(config)?
        .request("brazap/devices", json!({"action":action,"id":id}))
        .await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
