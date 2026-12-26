use std::{
    fs::{File, OpenOptions},
    io::ErrorKind,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::{config::Config, mcp, model::Snapshot, service::Service};

mod bridge;
pub mod devices;
mod socket;
pub use bridge::serve_stdio;
pub use socket::listen;
pub(crate) const BRIDGE_VERSION: u32 = 2;

/// The server answered with an error, as opposed to a transport failure
/// where a mutation may already have succeeded.
#[cfg(feature = "desktop")]
#[derive(Debug)]
pub(crate) struct RemoteRejection(String);

#[cfg(feature = "desktop")]
impl std::fmt::Display for RemoteRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
#[cfg(feature = "desktop")]
impl std::error::Error for RemoteRejection {}

const MAX_FRAME: u64 = 32 * 1024 * 1024;

fn lock_is_held(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::WouldBlock
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)))
}

const DESKTOP_LOCK: &str = "desktop.lock";

/// Keep the lease alive for the whole UI lifetime, independently of a headless service.
pub fn desktop_lease(config: &Config) -> Result<Option<File>> {
    profile_lease(config, DESKTOP_LOCK)
}

#[cfg(all(windows, feature = "desktop"))]
mod installer;

/// Only the interactive installer can request a replacement. A normal launch
/// activates the window instead. Never send a quit request over the sync link.
#[cfg(all(windows, feature = "desktop"))]
pub fn replace_desktop(config: &Config, language: &str) -> Result<Option<File>> {
    loop {
        if let Some(lease) = desktop_lease(config)? {
            return Ok(Some(lease));
        }
        if let Err(error) = installer::close_previous(&config.data_dir.join(DESKTOP_LOCK)) {
            log::warn!("Could not close the previous desktop: {error:#}");
        }
        // The lease is released after the worker has flushed the local session.
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(lease) = desktop_lease(config)? {
                return Ok(Some(lease));
            }
        }
        if !installer::retry(language) {
            return Ok(None);
        }
    }
}

/// Hold this while applying a staged update so an active headless service can
/// keep running. A stale instance.json is not evidence of a live service.
pub fn idle_service_lease(config: &Config) -> Result<Option<File>> {
    profile_lease(config, "service.lock")
}

fn profile_lease(config: &Config, name: &str) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(config.data_dir.join(name))?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(error) if lock_is_held(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A second launch can race the first window's service/desktop registration.
pub async fn activate_existing(config: &Config, chat: Option<&str>) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Ok(remote) = activation_remote(config)
                && let Ok(Ok(value)) = tokio::time::timeout(
                    Duration::from_secs(1), remote.request("brazap/activate", json!({"chat":chat})),
                ).await
                && value["accepted"].as_bool() == Some(true)
            {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }).await.context("Brazap is already running but its window is not responding yet. Try opening it again shortly.")
}

// A remote service is shared by several computers. A toast click or a second
// launch must wake only the desktop on this machine, even when the VPS is offline.
fn activation_remote(config: &Config) -> Result<Remote> {
    if config.connect.is_none() {
        return Remote::load(config);
    }
    let local: Local =
        serde_json::from_slice(&std::fs::read(config.data_dir.join("activation.json"))?)?;
    ensure!(
        local.address.ip().is_loopback(),
        "Non-local activation address"
    );
    Ok(Remote(Transport::Local(local)))
}

#[cfg(feature = "desktop")]
pub(crate) async fn serve_activation(
    config: &Config,
    activate: impl Fn(Option<String>),
) -> Result<()> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let local = Local {
        address: listener.local_addr()?,
        token: uuid::Uuid::new_v4().to_string(),
    };
    let mut file = tempfile::NamedTempFile::new_in(&config.data_dir)?;
    serde_json::to_writer(&mut file, &local)?;
    file.persist(config.data_dir.join("activation.json"))?;
    loop {
        let (stream, _) = listener.accept().await?;
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            let mut stream = BufReader::new(stream);
            let envelope = read_message(&mut (&mut stream).take(65536))
                .await?
                .context("Missing activation")?;
            let request = &envelope["message"];
            ensure!(
                envelope["token"].as_str() == Some(&local.token)
                    && request["method"] == "brazap/activate",
                "Invalid desktop activation"
            );
            let chat = request["params"]["chat"]
                .as_str()
                .map(crate::notifications::activation_target)
                .transpose()?;
            let response = json!({"result":{"accepted":true, "pid":std::process::id()}});
            write_message(stream.get_mut(), &response).await?;
            activate(chat);
            Ok::<(), anyhow::Error>(())
        })
        .await;
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Local {
    address: std::net::SocketAddr,
    token: String,
}

#[derive(Clone)]
pub struct Remote(Transport);

#[derive(Clone)]
enum Transport {
    Local(Local),
    #[cfg(feature = "desktop")]
    Network(Arc<bridge::Client>),
}

pub struct Instance {
    pub remote: Remote,
    pub owned: Option<Arc<Service>>,
}

impl Remote {
    #[cfg(feature = "desktop")]
    pub(crate) async fn call_channel(&self) -> Result<tokio::io::DuplexStream> {
        let Transport::Network(client) = &self.0 else {
            anyhow::bail!("Expected remote desktop")
        };
        tokio::time::timeout(Duration::from_secs(15), client.call_channel()).await?
    }
    pub fn load(config: &Config) -> Result<Self> {
        #[cfg(feature = "desktop")]
        if let Some(host) = &config.connect {
            return Ok(Self(Transport::Network(Arc::new(bridge::Client::new(
                host, config,
            )?))));
        }
        ensure!(
            config.connect.is_none(),
            "Remote clients require a desktop build"
        );
        let remote: Local = serde_json::from_slice(
            &std::fs::read(config.data_dir.join("instance.json")).context(
                "Open Brazap, or run `brazap --headless`, before connecting an MCP client",
            )?,
        )?;
        ensure!(
            remote.address.ip().is_loopback(),
            "Refusing a non-local service address"
        );
        Ok(Self(Transport::Local(remote)))
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.request_wait(method, params, Some(Duration::from_secs(120)))
            .await
    }

    pub(crate) async fn request_wait(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        match &self.0 {
            Transport::Local(local) => local.request(method, params, timeout).await,
            #[cfg(feature = "desktop")]
            Transport::Network(client) => client.request(method, params, timeout).await,
        }
    }
}

impl Local {
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let mut stream = BufReader::new(
            TcpStream::connect(self.address)
                .await
                .context("The local Brazap service is not running")?,
        );
        let message = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        write_message(
            stream.get_mut(),
            &json!({"token":self.token,"message":message}),
        )
        .await?;
        let mut response = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, read_message(&mut stream)).await?,
            None => read_message(&mut stream).await,
        }?
        .context("Brazap disconnected")?;
        if let Some(error) = response.get("error") {
            #[cfg(feature = "desktop")]
            return Err(RemoteRejection(
                error["message"].as_str().unwrap_or("Request failed").into(),
            )
            .into());
            #[cfg(not(feature = "desktop"))]
            bail!(
                "{}",
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Request failed")
            );
        }
        response
            .get_mut("result")
            .map(Value::take)
            .context("Missing result")
    }
}

#[cfg(feature = "desktop")]
#[derive(Debug)]
struct LostReply;

#[cfg(feature = "desktop")]
impl std::fmt::Display for LostReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Brazap connection closed")
    }
}

impl Remote {
    /// The list saved by this desktop, so its first sync transfers only the chats that changed.
    #[cfg(feature = "desktop")]
    pub(crate) fn resume(&self, saved: Option<String>) {
        if let Transport::Network(client) = &self.0 {
            client.resume(saved);
        }
    }

    pub async fn snapshot(&self, chat: Option<&str>) -> Result<Snapshot> {
        Ok(serde_json::from_value(
            self.request("brazap/snapshot", json!({"chat":chat}))
                .await?,
        )?)
    }

    pub async fn asset(&self, request: crate::assets::AssetRequest) -> Result<Option<Vec<u8>>> {
        let result = self
            .request("brazap/asset", serde_json::to_value(&request)?)
            .await;
        #[cfg(feature = "desktop")]
        let result = if let crate::assets::AssetRequest::Thumbnail { chat, sender, id } = request
            && result.as_ref().is_err_and(|error| error.is::<LostReply>())
        {
            let archived = crate::assets::AssetRequest::ArchivedThumbnail { chat, sender, id };
            self.request("brazap/asset", serde_json::to_value(archived)?)
                .await
        } else {
            result
        };
        let asset: Option<crate::assets::Asset> = serde_json::from_value(result?)?;
        asset.map(|a| a.bytes()).transpose()
    }

    pub async fn call(&self, name: &str, args: Value) -> Result<Value> {
        self.request("brazap/call", json!({"name":name,"arguments":args}))
            .await
    }

    /// Wait for the service to open the upload source (or return the final
    /// result), even when preparation takes longer than the regular RPC timeout.
    #[cfg(feature = "desktop")]
    pub(crate) async fn call_upload(&self, name: &str, args: Value) -> Result<Value> {
        self.request_wait("brazap/call", json!({"name":name,"arguments":args}), None)
            .await
    }
}

pub async fn start_or_connect(config: Config) -> Result<Instance> {
    open_or_connect(config, None).await
}

/// The desktop can read SQLite as its window opens; WhatsApp and maintenance
/// start after the first frame. Existing services are already running.
pub(crate) async fn open_or_connect(
    config: Config,
    ready: Option<Arc<tokio::sync::Notify>>,
) -> Result<Instance> {
    // This branch must precede the service lease, even if the VPS is unreachable.
    if config.connect.is_some() {
        return Ok(Instance {
            remote: Remote::load(&config)?,
            owned: None,
        });
    }
    let lock_path = config.data_dir.join("service.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
            let service = Service::open(&config).await?;
            let remote = Local {
                address: listener.local_addr()?,
                token: uuid::Uuid::new_v4().to_string(),
            };
            let path = config.data_dir.join("instance.json");
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            use std::io::Write;
            options
                .open(path)?
                .write_all(&serde_json::to_vec(&remote)?)?;
            let http_service = service.clone();
            tokio::spawn(async move {
                if let Err(error) = crate::mcp_http::serve(http_service, config.data_dir).await {
                    log::error!("MCP HTTP server stopped: {error:#}");
                }
            });
            let background_service = service.clone();
            tokio::spawn(async move {
                if let Some(ready) = ready {
                    ready.notified().await;
                }
                background_service.run().await;
            });
            tokio::spawn(serve(listener, service.clone(), remote.token.clone(), file));
            Ok(Instance {
                remote: Remote(Transport::Local(remote)),
                owned: Some(service),
            })
        }
        Err(error) if lock_is_held(&error) => {
            ensure!(!config.server, "A service already owns this server profile");
            for _ in 0..50 {
                if let Ok(remote) = Remote::load(&config)
                    && remote.request("ping", json!({})).await.is_ok()
                {
                    return Ok(Instance {
                        remote,
                        owned: None,
                    });
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            bail!("Another Brazap instance owns this data directory but is not responding")
        }
        Err(error) => Err(error.into()),
    }
}

async fn serve(listener: TcpListener, service: Arc<Service>, token: String, _lock: File) {
    while let Ok((stream, _)) = listener.accept().await {
        let (service, token) = (service.clone(), token.clone());
        tokio::spawn(async move {
            if let Err(error) = connection(stream, service, token).await {
                log::debug!("Local client disconnected: {error}");
            }
        });
    }
}

async fn connection(stream: TcpStream, service: Arc<Service>, token: String) -> Result<()> {
    let mut stream = BufReader::new(stream);
    let mut session = mcp::Session::default();
    while let Some(envelope) = read_message(&mut stream).await? {
        ensure!(
            envelope.get("token").and_then(Value::as_str) == Some(token.as_str()),
            "Local client authentication failed"
        );
        ensure!(
            envelope.get("mcp").is_none(),
            "The stdio bridge was removed. Connect to the MCP HTTP endpoint instead."
        );
        if service.config.server && envelope["direct_call"] == true {
            return service.serve_direct_call(stream).await;
        }
        let request = envelope
            .get("message")
            .cloned()
            .context("Missing request")?;
        if let Some(response) = mcp::handle(&service, request, &mut session).await {
            write_message(stream.get_mut(), &response).await?;
        }
    }
    Ok(())
}

async fn read_message<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<Value>> {
    let mut line = String::new();
    let count = reader.take(MAX_FRAME + 1).read_line(&mut line).await?;
    if count == 0 {
        return Ok(None);
    }
    ensure!(
        count as u64 <= MAX_FRAME && line.ends_with('\n'),
        "Message exceeds the local protocol limit"
    );
    Ok(Some(serde_json::from_str(&line)?))
}

async fn write_message<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    value: &Value,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}
