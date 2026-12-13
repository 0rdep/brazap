//! Desktop owner credentials. Independent of WhatsApp pairing and MCP grants.
use super::*;
use std::{collections::BTreeSet, time::Instant};
use tokio::sync::{Mutex, watch};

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

#[derive(Default)]
struct State {
    invite: Option<(String, Instant)>,
    devices: BTreeSet<String>,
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
        }
        Ok(Self {
            trusted: watch::channel(state.devices.clone()).0,
            state: Mutex::new(state),
        })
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
        Ok(())
    }

    pub(super) async fn authenticate(
        &self,
        service: &Service,
        auth: &Value,
    ) -> Result<watch::Receiver<BTreeSet<String>>> {
        let key = auth["key"].as_str().context("Missing credential")?;
        ensure!(
            key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid key"
        );
        let id = fingerprint(key);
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
            Some("devices") => Ok(json!({"devices":state.devices})),
            Some(action @ ("approve" | "revoke")) => {
                let id = params["id"].as_str().context("Missing device code")?;
                self.update(service, &mut state, id, action == "approve")
                    .await?;
                Ok(json!({"updated":true}))
            }
            _ => bail!("Invalid device operation"),
        }
    }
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
