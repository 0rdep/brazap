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
) -> Result<()> {
    let mut buf = vec![0; CHUNK];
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
        &json!({"key":key,"invite":invite,"demo":demo,"protocol":BRIDGE_VERSION}),
    )?))
    .await?;
    let msg = ws
        .next()
        .await
        .context("Device not linked or invitation expired")??;
    if msg.is_binary() && &msg.as_payload()[..] == b"denied" {
        return Err(devices::NotLinked.into());
    }
    ensure!(
        msg.is_binary() && &msg.as_payload()[..] == b"ok",
        "Unexpected authorization response"
    );
    let (local, pipe) = tokio::io::duplex(CHUNK);
    tokio::spawn(async move {
        let _ = pump(ws, pipe).await;
    });
    Ok(local)
}

async fn session(stream: TcpStream, service: Arc<Service>, remote: Remote) -> Result<()> {
    let (ws, mut trusted, id) = tokio::time::timeout(Duration::from_secs(8), async {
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
        let Ok(trusted) = service.devices.authenticate(&service, &auth).await else {
            ws.send(Message::binary(&b"denied"[..])).await?;
            anyhow::bail!("Device not authorized")
        };
        ws.send(Message::binary(&b"ok"[..])).await?;
        Ok::<_, anyhow::Error>((ws, trusted, devices::device_id(&auth)))
    })
    .await??;
    let (local, pipe) = tokio::io::duplex(CHUNK);
    let (input, output) = tokio::io::split(local);
    let bridge = bridge::serve(&service.config, remote, input, output);
    tokio::select! {
        result=pump(ws,pipe)=>result,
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
