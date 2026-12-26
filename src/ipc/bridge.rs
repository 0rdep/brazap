//! Owner-only protocol over WSS or OpenSSH. The server's instance token stays
//! on the server. One request per channel at a time; file bodies follow the
//! JSON header as exactly `length` bytes, outside the JSON frame limit.
use super::{BRIDGE_VERSION, Remote, read_message, write_message};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
mod delta;

#[cfg(feature = "desktop")]
mod client;
#[cfg(feature = "desktop")]
pub(super) use client::Client;

#[derive(PartialEq)]
enum Transfer {
    Upload,
    Download,
    None,
}

fn transfer(method: &str, params: &Value) -> Result<Transfer> {
    if !matches!(method, "brazap/call" | "brazap/deliver") {
        return Ok(Transfer::None);
    }
    match params["name"].as_str() {
        Some("send_attachment" | "send_voice") => Ok(Transfer::Upload),
        Some("save_attachment" | "save_sticker_sound" | "save_gif" | "save_profile_image") => {
            Ok(Transfer::Download)
        }
        // Desktop albums already use start_album + individual uploads.
        Some("send_album") => anyhow::bail!("Use individual album uploads over SSH"),
        _ => Ok(Transfer::None),
    }
}

// Older desktops serialized OsStr directly, tagging bytes or UTF-16 units
// with the sender's platform. Decode independently of the server's OS.
#[derive(serde::Deserialize)]
enum LegacyFilename {
    Unix(Vec<u8>),
    Windows(Vec<u16>),
}

fn upload_name(value: Value) -> Result<String> {
    if let Value::String(name) = value {
        return Ok(name);
    }
    match serde_json::from_value(value).context("Invalid upload name")? {
        LegacyFilename::Unix(bytes) => Ok(String::from_utf8(bytes)?),
        LegacyFilename::Windows(units) => Ok(String::from_utf16(&units)?),
    }
}

async fn copy_exact(
    input: &mut (impl AsyncRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    length: u64,
) -> Result<()> {
    let copied = tokio::io::copy(&mut input.take(length), output).await?;
    ensure!(copied == length, "Incomplete Brazap transfer");
    output.flush().await?;
    Ok(())
}

/// Launched by sshd as the service user. No network listener, database or
/// WhatsApp client here. Refuse a normal desktop's local service.
pub async fn serve_stdio(config: &Config) -> Result<()> {
    ensure!(config.connect.is_none(), "Cannot chain SSH bridges");
    let remote = Remote::load(config)?;
    serve(config, remote, tokio::io::stdin(), tokio::io::stdout()).await
}

pub(super) async fn serve(
    config: &Config,
    remote: Remote,
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    let info = remote.request("brazap/server", json!({})).await?;
    ensure!(
        info["server"] == true && info["protocol"] == BRIDGE_VERSION && info["demo"] == config.demo,
        "Start a matching Brazap --server first"
    );
    let mut input = BufReader::new(input);
    write_message(&mut output, &info).await?;
    let mut baseline = delta::Baseline::default();
    let session = uuid::Uuid::new_v4().to_string();
    while let Some(header) = read_message(&mut input).await? {
        let method = header["method"].as_str().context("Missing method")?;
        // Upgrade just this authenticated channel. Neither direction may outlive
        // the other: device revocation/SSH EOF must release the call immediately.
        if method == "brazap/direct-call/1" {
            let local = match &remote.0 {
                super::Transport::Local(local) => local,
                #[cfg(feature = "desktop")]
                super::Transport::Network(_) => anyhow::bail!("Expected local server"),
            };
            let mut ipc = tokio::net::TcpStream::connect(local.address).await?;
            write_message(&mut ipc, &json!({"token":local.token,"direct_call":true})).await?;
            let (mut rx, mut tx) = ipc.split();
            tokio::select! {
                r=tokio::io::copy(&mut input,&mut tx)=>{r?;},
                r=tokio::io::copy(&mut rx,&mut output)=>{r?;},
            }
            return Ok(());
        }
        ensure!(
            method.starts_with("brazap/") || method == "ping",
            "Expected desktop RPC"
        );
        let mut params = header["params"].clone();
        let mut known = Value::Null;
        if method == "brazap/sync" {
            known = params["known"].take();
            baseline.prepare(&mut params);
            params["session"] = json!(session);
        }
        let direction = transfer(method, &params)?;
        // Keep the private directory alive until the service has opened the
        // upload or the download has been flushed. No client directory crosses SSH.
        let staging;
        let mut download = None;
        if direction != Transfer::None {
            staging = tempfile::Builder::new()
                .prefix("brazap-transfer-")
                .tempdir_in(&config.data_dir)?;
            let name = if direction == Transfer::Upload {
                upload_name(header["filename"].clone())?
            } else {
                "download".to_owned()
            };
            ensure!(
                Path::new(&name).file_name().and_then(|v| v.to_str()) == Some(name.as_str())
                    && !name.contains(['/', '\\', '\0']),
                "Invalid file name"
            );
            let path = staging.path().join(name);
            params["arguments"]["path"] = json!(path);
            if direction == Transfer::Upload {
                let length = header["length"].as_u64().context("Missing upload size")?;
                let mut file = tokio::fs::File::create_new(&path).await?;
                copy_exact(&mut input, &mut file, length).await?;
            } else {
                download = Some(path);
            }
        }
        let result = match remote.request_wait(method, params, None).await {
            Ok(result) => result,
            Err(error) => {
                // A restart invalidates the IPC address and token. A fresh
                // channel will discover the new owner; never replay a send.
                if remote.request("ping", json!({})).await.is_err() {
                    break;
                }
                write_message(&mut output, &json!({"error": format!("{error:#}")})).await?;
                continue;
            }
        };
        if let Some(path) = download {
            let mut file = tokio::fs::File::open(path).await?;
            let length = file.metadata().await?.len();
            write_message(&mut output, &json!({"result":result,"length":length})).await?;
            copy_exact(&mut file, &mut output, length).await?;
        } else if method == "brazap/sync" {
            baseline.resume(&known, &result);
            baseline
                .send(
                    &mut output,
                    header["params"]["chat"].clone(),
                    header["params"]["runs"] == true,
                    result,
                )
                .await?;
        } else {
            // Base64 images shrink little and take tens of milliseconds to encode.
            let zlib = header["zlib"] == true && method != "brazap/asset";
            delta::send_result(&mut output, &result, zlib).await?;
        }
    }
    Ok(())
}
