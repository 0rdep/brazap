//! One ordered sync channel owns one baseline. A new connection always
//! starts with a full snapshot; interrupted frames discard both baselines.
//! The first one of a launch may leave out chats the desktop already saved.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;
#[cfg(feature = "desktop")]
use {flate2::read::ZlibDecoder, std::io::Read};

// Status updates wrap the message. Include its author since IDs can
// coincide across senders. The full row comparison below is authoritative.
fn row_key(row: &Value) -> Option<(&str, &str)> {
    if let Some(jid) = row["jid"].as_str() {
        return Some((jid, ""));
    }
    let message = row.get("message").filter(|m| m.is_object()).unwrap_or(row);
    Some((
        message["id"].as_str()?,
        message["sender"].as_str().unwrap_or(""),
    ))
}

/// Eight bytes identify a row. A desktop sends them for the chats it kept, and
/// the server answers with the position of each one that is still the same.
const ROW_HASH: usize = 8;

fn row_hash(row: &Value) -> [u8; ROW_HASH] {
    let mut hash = [0; ROW_HASH];
    let bytes = serde_json::to_vec(row).unwrap_or_default();
    hash.copy_from_slice(&blake3::hash(&bytes).as_bytes()[..ROW_HASH]);
    hash
}

#[cfg(feature = "desktop")]
pub(super) fn known(rows: &[Value]) -> String {
    STANDARD.encode(rows.iter().flat_map(row_hash).collect::<Vec<_>>())
}

// Keep unchanged top-level fields. For chat/message lists refer to rows by
// their old position, including moves (a new message bumps a chat to the top).
fn patch(old: &Value, new: &Value) -> Value {
    let mut fields = json!({});
    let mut lists = json!({});
    for (key, value) in new.as_object().expect("snapshot object") {
        if old.get(key) == Some(value) {
            continue;
        }
        if let (Some(before), Some(after)) = (old[key].as_array(), value.as_array())
            && before.first().is_some_and(Value::is_object)
            && after.iter().all(Value::is_object)
        {
            let mut indices = std::collections::HashMap::new();
            for (i, row) in before.iter().enumerate() {
                if let Some(id) = row_key(row) {
                    indices.insert(id, i);
                }
            }
            let rows = after
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let index = row_key(row)
                        .and_then(|id| indices.get(&id))
                        .copied()
                        .unwrap_or(i);
                    if before.get(index) == Some(row) {
                        json!(index)
                    } else {
                        row.clone()
                    }
                })
                .collect();
            lists[key] = Value::Array(rows);
        } else {
            fields[key] = value.clone();
        }
    }
    let remove: Vec<_> = old
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .filter(|k| new.get(*k).is_none())
        .collect();
    let mut delta = json!({"remove":remove});
    delta["fields"] = fields;
    delta["lists"] = lists;
    delta
}

#[cfg(feature = "desktop")]
pub(super) fn apply(old: &mut Value, mut patch: Value) -> Result<()> {
    if old.is_null() {
        *old = json!({});
    }
    let fields = old.as_object_mut().context("Missing baseline")?;
    for key in patch["remove"].as_array().context("Invalid removals")? {
        fields.remove(key.as_str().context("Invalid field name")?);
    }
    fields.append(patch["fields"].as_object_mut().context("Invalid fields")?);
    for (key, rows) in patch["lists"].as_object_mut().context("Invalid lists")? {
        let before = fields
            .get(key)
            .and_then(Value::as_array)
            .context("Missing baseline list")?;
        for row in rows.as_array_mut().context("Invalid rows")? {
            if let Some(i) = row.as_u64() {
                *row = before
                    .get(usize::try_from(i)?)
                    .context("Invalid row index")?
                    .clone();
            }
        }
        fields.insert(key.clone(), rows.take());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Baseline {
    snapshot: Value,
    refreshed: Option<std::time::Instant>,
    chat: Value,
}

impl Baseline {
    /// Rebuild the part of a desktop's saved list that still matches. Hidden,
    /// deleted and changed chats, or those of another account, match nothing.
    pub(super) fn resume(&mut self, known: &Value, result: &Value) {
        let Some(known) = known.as_str().and_then(|known| STANDARD.decode(known).ok()) else {
            return;
        };
        let (hashes, rest) = known.as_chunks::<ROW_HASH>();
        let chats = result["snapshot"]["chats"].as_array();
        if !self.snapshot.is_null() || !rest.is_empty() || hashes.len() > 100_000 {
            return;
        }
        let positions: std::collections::HashMap<_, _> = hashes
            .iter()
            .enumerate()
            .map(|(i, hash)| (*hash, i))
            .collect();
        let mut rows = vec![json!({}); hashes.len()];
        for chat in chats.into_iter().flatten() {
            if let Some(i) = positions.get(&row_hash(chat)) {
                rows[*i] = chat.clone();
            }
        }
        self.snapshot = json!({"chats":rows});
    }

    pub(super) fn prepare(&self, params: &mut Value) {
        params["since"] = Value::Null;
        if self.chat == params["chat"]
            && params["force"] != true
            && self.refreshed.is_some_and(|at| at.elapsed().as_secs() < 60)
        {
            params["since"] = self.snapshot["revision"].clone();
        }
    }

    pub(super) async fn send(
        &mut self,
        output: &mut (impl AsyncWrite + Unpin),
        chat: Value,
        mut result: Value,
    ) -> Result<()> {
        let next = result["snapshot"].take();
        if next.is_null() {
            return send_result(output, &result, true).await;
        }
        result["snapshot"] = patch(&self.snapshot, &next);
        self.snapshot = next;
        self.chat = chat;
        self.refreshed = Some(std::time::Instant::now());
        send_result(output, &result, true).await
    }
}

/// `zlib` says the client inflates this reply. Desktops that predate the
/// request key only do so for sync.
pub(super) async fn send_result(
    output: &mut (impl AsyncWrite + Unpin),
    result: &Value,
    zlib: bool,
) -> Result<()> {
    let bytes = serde_json::to_vec(result)?;
    ensure!(
        bytes.len() as u64 <= crate::ipc::MAX_FRAME,
        "Bridge reply too large"
    );
    if !zlib || bytes.len() < 1024 {
        return write_message(output, &json!({"result":result})).await;
    }
    // Large replies would stall the other work on this thread.
    let compressed = tokio::task::spawn_blocking(move || {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&bytes)?;
        let compressed = encoder.finish()?;
        std::io::Result::Ok((compressed.len() < bytes.len()).then_some(compressed))
    })
    .await??;
    let Some(compressed) = compressed else {
        return write_message(output, &json!({"result":result})).await;
    };
    write_message(output, &json!({"zlib":compressed.len()})).await?;
    output.write_all(&compressed).await?;
    output.flush().await?;
    Ok(())
}

#[cfg(feature = "desktop")]
pub(super) async fn inflate(input: &mut (impl AsyncRead + Unpin), length: u64) -> Result<Value> {
    let limit = crate::ipc::MAX_FRAME;
    ensure!(length <= limit, "Oversized compressed reply");
    let mut compressed = vec![0; length as usize];
    input.read_exact(&mut compressed).await?;
    let mut bytes = Vec::new();
    ZlibDecoder::new(&compressed[..])
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Oversized reply");
    Ok(serde_json::from_slice(&bytes)?)
}
