//! One authenticated, non-pooled control stream owns one 1:1 call. No media
//! packets, account credentials or reusable call capabilities enter sync.
use super::*;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use whatsapp_rust::{async_channel as queue, wacore::voip_control::*};

#[cfg(feature = "desktop")]
mod engine;
mod server;
pub(crate) use server::Backend;
#[cfg(feature = "desktop")]
pub(crate) mod desktop;

// Never derive Debug for this protocol. Only direct Opus PCM sessions are
// supported. Do not serialize library internals or group secrets.
#[derive(Serialize, Deserialize)]
struct Setup {
    call_id: String,
    generation: u64,
    incoming: bool,
    self_lid: String,
    peer_lid: String,
    call_key: Vec<u8>,
    ssrc: u32,
    relay_token: Vec<u8>,
    auth_token: Vec<u8>,
    relay_ip: String,
    relay_port: u16,
    integrity_key: Vec<u8>,
    warp_mi_tag_len: usize,
    enable_media: bool,
    enable_video: bool,
    enable_sframe: bool,
    initial_opus: Option<bool>,
}

#[derive(Serialize, Deserialize)]
enum Server {
    Granted(String, bool),
    Denied,
    Open(Box<Setup>),
    Answer(String, Option<bool>),
    Enable(bool),
    Disable(bool),
    StopCamera,
    Keyframe,
    RequestKeyframe(bool),
    Rotate(u8),
    Camera(bool),
    Failed,
    Ended,
    Pong,
}
#[derive(Serialize, Deserialize)]
enum Desktop {
    Start(String, bool),
    Answer(String, bool),
    Decline(String),
    Ready(bool),
    Dialed,
    Connected,
    End,
    Mute(bool),
    Camera(bool, bool),
    Ping,
}

// Cancellation-safe across select! branches, with an independent, small
// frame limit. Do not propagate deserialization diagnostics containing data.
#[derive(Default)]
struct Frame(Vec<u8>);
const LIMIT: usize = 32768;
impl Frame {
    async fn recv<T: DeserializeOwned>(
        &mut self,
        reader: &mut (impl AsyncBufRead + Unpin),
    ) -> Result<T> {
        let n = reader
            .take((LIMIT - self.0.len()) as u64)
            .read_until(b'\n', &mut self.0)
            .await?;
        ensure!(n != 0 && self.0.last() == Some(&b'\n'), "Call link closed");
        let value =
            serde_json::from_slice(&self.0).map_err(|_| anyhow::anyhow!("Invalid call control"))?;
        self.0.fill(0);
        self.0.clear();
        Ok(value)
    }
}
async fn send(out: &mut (impl AsyncWrite + Unpin), message: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    ensure!(bytes.len() < LIMIT, "Call control too large");
    bytes.push(b'\n');
    let result = tokio::time::timeout(Duration::from_secs(6), async {
        out.write_all(&bytes).await?;
        out.flush().await
    })
    .await;
    bytes.fill(0);
    Ok(result??)
}
