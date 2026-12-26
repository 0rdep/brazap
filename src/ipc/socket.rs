//! The reverse proxy terminates TLS. Only loopback can reach the upgrade
//! listener. Authentication must complete before any desktop RPC is read.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
use tokio_websockets::{ClientBuilder, Connector, Limits, Message, ServerBuilder, WebSocketStream};

const PATH: &str = "/v1/sync";
const CHUNK: usize = 64 * 1024;
fn limits() -> Limits {
    Limits::default().max_payload_len(Some(CHUNK))
}

async fn pump<S: AsyncRead + AsyncWrite + Unpin>(
    mut ws: WebSocketStream<S>,
    mut pipe: DuplexStream,
    outbound_chunk: usize,
) -> Result<()> {
    let mut buf = vec![0; outbound_chunk];
    loop {
        tokio::select! {
            msg=ws.next()=> {
                let Some(msg)=msg else {break};
                let msg=msg?;
                if msg.is_close(){break}
                if msg.is_binary(){pipe.write_all(msg.as_payload()).await?;}
            }
            count=pipe.read(&mut buf)=>{
                let count=count?;
                if count==0 {break}
                ws.send(Message::binary(buf[..count].to_vec())).await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn connect(
    host: &str,
    demo: bool,
    key: &str,
    invite: Option<&str>,
) -> Result<DuplexStream> {
    handshake(host, demo, key, invite, None, None).await
}

/// Composes a request once the link is ready to carry it.
pub(super) type Request<'a> = &'a mut (dyn FnMut() -> Vec<u8> + Send);

/// The link closed before the server accepted or refused this device.
#[derive(Debug)]
pub(super) struct NoVerdict;

impl std::fmt::Display for NoVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The connection closed during authorization")
    }
}
impl std::error::Error for NoVerdict {}

/// Send a request along with the credentials, saving a round trip. The server
/// reads it only after accepting them, and may refuse without reading it: the
/// close can then overtake the refusal, which is reported as `NoVerdict`.
#[cfg(feature = "desktop")]
pub(super) async fn connect_with(
    host: &str,
    demo: bool,
    key: &str,
    request: Request<'_>,
) -> Result<DuplexStream> {
    handshake(host, demo, key, None, None, Some(request)).await
}

pub(super) async fn handshake(
    host: &str,
    demo: bool,
    key: &str,
    invite: Option<&str>,
    mut on_code: Option<Box<dyn FnOnce(String) + Send>>,
    request: Option<Request<'_>>,
) -> Result<DuplexStream> {
    use tokio_rustls::rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, pem::PemObject},
    };
    ensure!(host.starts_with("wss://"), "TLS is required");
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = std::env::var_os("BRAZAP_SYNC_CA") {
        roots.add(CertificateDer::from_pem_file(path)?)?;
    }
    let tls = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = Connector::Rustls(tokio_rustls::TlsConnector::from(Arc::new(tls)));
    let (mut ws, _) = ClientBuilder::new()
        .uri(&format!("{host}{PATH}"))?
        .connector(&connector)
        .limits(limits())
        .connect()
        .await?;
    ws.send(Message::binary(serde_json::to_vec(
        &json!({"key":key,"invite":invite,"demo":demo,"protocol":BRIDGE_VERSION,"hostname":devices::local_name(),"request":on_code.is_some()}),
    )?))
    .await?;
    let request = request.map(|compose| compose());
    for part in request.as_deref().unwrap_or_default().chunks(CHUNK) {
        // A refusal may already be waiting to be read.
        if ws.send(Message::binary(part.to_vec())).await.is_err() {
            break;
        }
    }
    let msg = loop {
        let msg = match ws.next().await {
            Some(Ok(msg)) => msg,
            _ if request.is_some() => return Err(NoVerdict.into()),
            Some(Err(error)) => return Err(error.into()),
            None => bail!("Device not linked or invitation expired"),
        };
        if msg.is_ping() || msg.is_pong() {
            continue;
        }
        if let Some(callback) = on_code.take()
            && msg.is_binary()
            && let Ok(code) = serde_json::from_slice::<String>(msg.as_payload())
        {
            ensure!(
                code.len() == 10 && code.bytes().all(|c| c.is_ascii_hexdigit()),
                "Invalid challenge"
            );
            callback(code);
            continue;
        }
        break msg;
    };
    if msg.is_binary() && &msg.as_payload()[..] == b"denied" {
        return Err(devices::NotLinked.into());
    }
    ensure!(
        msg.is_binary() && &msg.as_payload()[..] == b"ok",
        "Unexpected authorization response"
    );
    let (local, pipe) = tokio::io::duplex(CHUNK);
    tokio::spawn(async move {
        let _ = pump(ws, pipe, CHUNK).await;
    });
    Ok(local)
}

async fn session(stream: TcpStream, service: Arc<Service>, remote: Remote) -> Result<()> {
    let (mut ws, auth) = tokio::time::timeout(Duration::from_secs(8), async {
        let (req, mut ws) = ServerBuilder::new().limits(limits()).accept(stream).await?;
        ensure!(
            req.uri().path() == PATH && !req.headers().contains_key("origin"),
            "Invalid request"
        );
        let msg = ws.next().await.context("No credentials")??;
        ensure!(
            msg.is_binary() && msg.as_payload().len() < 512,
            "Invalid handshake"
        );
        let auth: Value = serde_json::from_slice(msg.as_payload())?;
        ensure!(
            auth["protocol"] == BRIDGE_VERSION && auth["demo"] == service.config.demo,
            "Incompatible server"
        );
        Ok::<_, anyhow::Error>((ws, auth))
    })
    .await??;
    if auth["request"] == true
        && auth["invite"].is_null()
        && let Ok((code, mut reply)) = service.devices.request(&service, &auth).await
    {
        // This socket is not an IPC channel until an owner explicitly approves it.
        let decision = tokio::time::timeout(devices::REQUEST_TTL, async {
            ws.send(Message::binary(serde_json::to_vec(&code)?)).await?;
            let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
            loop {
                tokio::select! {
                    result = &mut reply => return Ok::<bool, anyhow::Error>(result.unwrap_or(false)),
                    message = ws.next() => {
                        if !message.is_some_and(|m|m.is_ok_and(|m|m.is_pong() || m.is_ping())){
                            return Ok(false);
                        }
                    },
                    _ = heartbeat.tick() => ws.send(Message::ping(Vec::new())).await?,
                }
            }
        }).await;
        service.devices.withdraw(&service, &code).await;
        if !matches!(decision, Ok(Ok(true))) {
            ws.send(Message::binary(&b"denied"[..])).await?;
            return Ok(());
        }
    }
    let Ok(mut trusted) = service.devices.authenticate(&service, &auth).await else {
        ws.send(Message::binary(&b"denied"[..])).await?;
        return Ok(());
    };
    let id = devices::device_id(&auth);
    ws.send(Message::binary(&b"ok"[..])).await?;
    let (local, pipe) = tokio::io::duplex(CHUNK);
    let (input, output) = tokio::io::split(local);
    let bridge = bridge::serve(&service.config, remote, input, output);
    tokio::select! {
        // The client sees progress only when an entire WebSocket message arrives.
        // At 24 kbit/s a 64 KiB reply exceeds the 18 s idle limit.
        result = pump(ws, pipe, CHUNK / 2) => result,
        result=bridge=>result,
        _=trusted.wait_for(|ids| !ids.contains(&id))=>Ok(()),
    }
}

pub async fn listen(service: Arc<Service>, remote: Remote, port: u16) -> Result<()> {
    ensure!(
        service.config.server && port != 0,
        "Use --server with a nonzero sync port"
    );
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let slots = Arc::new(tokio::sync::Semaphore::new(64));
    tokio::spawn(async move {
        loop {
            let Ok(permit) = slots.clone().acquire_owned().await else {
                break;
            };
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let service = service.clone();
            let remote = remote.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = session(stream, service, remote).await;
            });
        }
    });
    Ok(())
}
