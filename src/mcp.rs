use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::service::Service;

/// OAuth scopes granted to a Streamable HTTP client. The desktop window and
/// the local IPC channel are not scoped (`Session::scopes` is `None`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scopes {
    pub read: bool,
    pub send: bool,
}

impl Scopes {
    /// Parse an OAuth `scope` value. Unknown scopes are rejected.
    pub fn parse(value: &str) -> Result<Self> {
        let mut scopes = Self::default();
        for scope in value.split_whitespace() {
            match scope {
                "brazap.read" => scopes.read = true,
                "brazap.send" => scopes.send = true,
                other => bail!("Unknown scope: {other}"),
            }
        }
        Ok(scopes)
    }

    pub fn to_scope(self) -> String {
        match (self.read, self.send) {
            (true, true) => "brazap.read brazap.send".into(),
            (false, true) => "brazap.send".into(),
            (true, false) => "brazap.read".into(),
            (false, false) => String::new(),
        }
    }

    fn allows(self, tool: &Value) -> bool {
        if tool["annotations"]["readOnlyHint"]
            .as_bool()
            .unwrap_or(false)
        {
            self.read
        } else {
            self.send
        }
    }
}

#[derive(Default)]
pub struct Session {
    negotiated: bool,
    initialized: bool,
    /// Streamable HTTP sessions never see the desktop-only `brazap/*` methods.
    pub(crate) http: bool,
    /// Scopes of the access token behind a Streamable HTTP session.
    pub(crate) scopes: Option<Scopes>,
}

impl Session {
    pub(crate) fn http(scopes: Scopes) -> Self {
        Self {
            http: true,
            scopes: Some(scopes),
            ..Self::default()
        }
    }

    pub(crate) fn stateless(scopes: Scopes) -> Self {
        Self {
            initialized: true,
            ..Self::http(scopes)
        }
    }
}

/// JSON-RPC server error returned while the MCP server is disabled.
pub const DISABLED_CODE: i32 = -32003;
pub const DISABLED_MESSAGE: &str = "Brazap's MCP server is disabled. Turn it on in Settings → MCP, or start the Brazap service with BRAZAP_MCP=1.";

pub(crate) const MODERN_PROTOCOL: &str = "2026-07-28";
/// Revisions that use the initialize handshake.
pub const SUPPORTED_PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub const LATEST_PROTOCOL: &str = "2025-11-25";

/// MCP protocol methods (initialize, tools/*, notifications/*, …), as opposed
/// to the internal `brazap/*` methods the desktop window uses over the same
/// authenticated loopback channel.
fn is_mcp_method(method: &str) -> bool {
    method != "ping" && !method.starts_with("brazap/")
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("{key} must be a string"))
}

pub async fn call(service: &Arc<Service>, name: &str, args: Value) -> Result<Value> {
    if service.config.server
        && matches!(
            name,
            "start_call" | "answer_call" | "camera_call" | "mute_call" | "end_call"
        )
    {
        anyhow::bail!("Use the desktop call channel");
    }
    match name {
        "sticker_catalog" | "sync_stickers" => Ok(json!({
            "stickers": service.sticker_catalog(name == "sync_stickers").await?,
            "recent_emojis": service.archive.preference("recent_emojis".into()).await?.and_then(|value|serde_json::from_str::<Vec<String>>(&value).ok()).unwrap_or_default()
        })),
        "send_sticker" => Ok(
            json!({"message": service.send_sticker(text_arg(&args,"chat")?.into(),text_arg(&args,"hash")?.into(),args.get("message_id").and_then(Value::as_str).map(str::to_owned),args.get("reply_to").filter(|v|!v.is_null()).map(|v|serde_json::from_value(v.clone())).transpose()?).await?}),
        ),
        "remember_emoji" => {
            let emoji = text_arg(&args, "emoji")?;
            anyhow::ensure!(emoji.chars().count() <= 16, "Invalid emoji");
            let mut recent = service
                .archive
                .preference("recent_emojis".into())
                .await?
                .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
                .unwrap_or_default();
            recent.retain(|item| item != emoji);
            recent.insert(0, emoji.into());
            recent.truncate(32);
            service
                .archive
                .set_preference("recent_emojis".into(), serde_json::to_string(&recent)?)
                .await?;
            Ok(json!({"saved":true}))
        }
        "get_status" => {
            let connection = service.connection.read().await;
            Ok(json!({"phase":connection.phase,"notice":connection.notice}))
        }
        "get_privacy" => Ok(json!(service.whatsapp_privacy().await?)),
        "set_privacy" => {
            service
                .set_whatsapp_privacy(text_arg(&args, "category")?, text_arg(&args, "value")?)
                .await?;
            Ok(json!({"saved":true}))
        }
        "set_typing" => {
            let active = args["active"]
                .as_bool()
                .context("active must be a boolean")?;
            service.typing(text_arg(&args, "chat")?, active).await?;
            Ok(json!({}))
        }
        "list_chats" => {
            let given = |key: &str| args.get(key).filter(|v| !v.is_null());
            let query = given("query")
                .map(|_| text_arg(&args, "query"))
                .transpose()?;
            let kind = given("kind")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .context("Invalid kind")?;
            let limit = given("limit")
                .map(|v| {
                    v.as_u64()
                        .filter(|limit| *limit > 0)
                        .context("limit must be a positive integer")
                })
                .transpose()?;
            let mut chats = service.archive.matching_chats(query, kind).await?;
            let total = chats.len();
            if let Some(limit) = limit {
                chats.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
            }
            let mut result = json!({"chats":chats});
            if chats.len() < total {
                result["total"] = json!(total);
            }
            Ok(result)
        }
        "delete_chat" => service
            .delete_chat(text_arg(&args, "chat")?.into())
            .await
            .map(|_| json!({"deleted":true})),
        "mark_unread" => service
            .mark_chat_unread(text_arg(&args, "chat")?.into())
            .await
            .map(|_| json!({"updated":true})),
        "list_statuses" => Ok(json!({"statuses":service.archive.statuses().await?})),
        "reply_status" => Ok(
            json!({"message":service.reply_status(text_arg(&args,"sender")?.into(),text_arg(&args,"id")?.into(),text_arg(&args,"text")?.into(),args["message_id"].as_str().map(str::to_owned).unwrap_or_else(crate::outbox::new_id)).await?}),
        ),
        "next_audio" => Ok(
            json!({"message":service.archive.next_audio(text_arg(&args,"chat")?.into(),serde_json::from_value(args["cursor"].clone())?).await?}),
        ),
        "view_status" => service
            .view_status(
                text_arg(&args, "sender")?.into(),
                text_arg(&args, "id")?.into(),
            )
            .await
            .map(|_| json!({"viewed":true})),
        "get_current_call" => Ok(json!({"call": service.live_call().await})),
        "start_call" => service
            .start_call(
                text_arg(&args, "chat")?.into(),
                args["video"].as_bool().unwrap_or(false),
            )
            .await
            .map(|call| json!({"call":call})),
        "answer_call" => service
            .answer_call(
                text_arg(&args, "id")?.into(),
                args["video"].as_bool().unwrap_or(false),
            )
            .await
            .map(|_| json!({"ok":true})),
        "end_call" => service
            .end_call(&text_arg(&args, "id")?)
            .await
            .map(|_| json!({"ok":true})),
        "dismiss_call" => service
            .dismiss_call(&text_arg(&args, "id")?)
            .await
            .map(|_| json!({"ok":true})),
        "mute_call" => service
            .mute_call(
                &text_arg(&args, "id")?,
                args["muted"].as_bool().unwrap_or(true),
            )
            .await
            .map(|_| json!({"ok":true})),
        "camera_call" => service
            .camera_call(
                &text_arg(&args, "id")?,
                args["enabled"].as_bool().unwrap_or(false),
            )
            .await
            .map(|_| json!({"ok":true})),
        "simulate_incoming_call" => service
            .demo_incoming_call(
                text_arg(&args, "chat")?.into(),
                args["video"].as_bool().unwrap_or(false),
            )
            .await
            .map(|call| json!({"call":call})),
        "list_calls" => Ok(json!({"calls":service.archive.calls().await?})),
        "read_messages" => {
            let chat = text_arg(&args, "chat")?.to_owned();
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let before = args.get("before").and_then(Value::as_i64);
            let cursor = args
                .get("cursor")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .or_else(|| {
                    before.map(|timestamp| crate::model::MessageCursor {
                        timestamp,
                        id: String::new(),
                        sender: String::new(),
                    })
                });
            Ok(serde_json::to_value(
                service.archive.message_page(chat, limit, cursor).await?,
            )?)
        }
        "transcribe" => {
            let items: Vec<(String, String)> = serde_json::from_value(args["items"].clone())?;
            Ok(json!({"items": service
                .transcribe(
                    text_arg(&args, "chat")?.into(),
                    items,
                    args["visible"].as_bool().unwrap_or(false),
                    &serde_json::from_value::<Vec<(String, String)>>(args["retry"].clone())
                        .unwrap_or_default(),
                    args["redo"].as_bool().unwrap_or(false),
                )
                .await?}))
        }
        "speech_model" => {
            service
                .speech_model(text_arg(&args, "id")?, text_arg(&args, "action")?)
                .await?;
            Ok(json!({"ok": true}))
        }
        "transcribe_audio" => {
            let wait = args["wait_seconds"].as_u64().unwrap_or(120).min(600);
            Ok(json!({"transcript": service
                .transcript_of(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "sender")?.into(),
                    text_arg(&args, "id")?.into(),
                    std::time::Duration::from_secs(wait),
                    args["retranscribe"].as_bool().unwrap_or(false),
                )
                .await?}))
        }
        "prepare_media" => {
            service.prepare_media(
                text_arg(&args, "chat")?.into(),
                serde_json::from_value(args["items"].clone())?,
            );
            Ok(json!({"queued":true}))
        }
        "chat_action" => {
            let action =
                serde_json::from_value(args.get("action").cloned().unwrap_or(Value::Null))?;
            let enabled = args
                .get("enabled")
                .and_then(Value::as_bool)
                .context("enabled must be a boolean")?;
            service
                .chat_action(text_arg(&args, "chat")?.into(), action, enabled)
                .await?;
            Ok(json!({"updated":true}))
        }
        "chat_media" => Ok(serde_json::to_value(
            service
                .archive
                .media_page(
                    text_arg(&args, "chat")?.into(),
                    args.get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("media")
                        .into(),
                    args.get("cursor")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?,
                )
                .await?,
        )?),
        "search" => Ok(serde_json::to_value(
            service
                .archive
                .search(
                    text_arg(&args, "query")?.into(),
                    args.get("chat").and_then(Value::as_str).map(str::to_owned),
                    args.get("cursor")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?,
                    args.get("kind")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?,
                )
                .await?,
        )?),
        "message_window" => Ok(serde_json::to_value(
            service
                .archive
                .message_window(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "id")?.into(),
                    text_arg(&args, "sender")?.into(),
                )
                .await?,
        )?),
        "newer_messages" => Ok(serde_json::to_value(
            service
                .archive
                .newer_message_page(
                    text_arg(&args, "chat")?.into(),
                    args["limit"].as_u64().unwrap_or(100).clamp(1, 500) as usize,
                    serde_json::from_value(args["cursor"].clone())?,
                )
                .await?,
        )?),
        "older_messages" => Ok(serde_json::to_value(
            service
                .older_messages(
                    text_arg(&args, "chat")?.into(),
                    serde_json::from_value(args["cursor"].clone())?,
                )
                .await?,
        )?),
        "send_message" => Ok(json!({"message":service.send_text_mentioning(
            text_arg(&args,"chat")?.into(), text_arg(&args,"text")?.into(),
            args.get("reply_to").filter(|v|!v.is_null()).map(|v|serde_json::from_value(v.clone())).transpose()?,
            args.get("message_id").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(crate::outbox::new_id),
            args.get("timestamp").and_then(Value::as_i64),
            args.get("mentions").filter(|v|!v.is_null()).map(|v|serde_json::from_value(v.clone())).transpose()?.unwrap_or_default(),
            args.get("mention_everyone").and_then(Value::as_bool).unwrap_or(false),
        ).await?})),
        "business_profile" => Ok(json!({"business": service
            .business_profile(text_arg(&args, "chat")?.into())
            .await?})),
        "group_members" => Ok(serde_json::to_value(
            service
                .group_members(text_arg(&args, "chat")?.into())
                .await?,
        )?),
        "edit_message" => Ok(json!({"message":service
            .edit_message(
                text_arg(&args, "chat")?.into(),
                text_arg(&args, "id")?.into(),
                text_arg(&args, "text")?.into(),
            )
            .await?})),
        "press_message_button" => Ok(json!({"message":service
            .press_button(
                text_arg(&args, "chat")?.into(),
                serde_json::from_value(args["target"].clone())?,
                args["button"].as_u64().context("button must be a number")? as usize,
            )
            .await?})),
        "react_message" => {
            service
                .react(
                    text_arg(&args, "chat")?.into(),
                    serde_json::from_value(args["target"].clone())?,
                    text_arg(&args, "emoji")?.into(),
                )
                .await?;
            Ok(json!({"updated":true}))
        }
        "forward_messages" => Ok(serde_json::to_value(
            service
                .forward(
                    text_arg(&args, "source")?.into(),
                    text_arg(&args, "destination")?.into(),
                    serde_json::from_value(args["targets"].clone())?,
                )
                .await?,
        )?),
        "delete_messages" => {
            let scope: crate::message_actions::DeleteScope =
                serde_json::from_value(args["scope"].clone())
                    .context("scope must be 'me' or 'everyone'")?;
            Ok(serde_json::to_value(
                service
                    .delete_messages(
                        text_arg(&args, "chat")?.into(),
                        serde_json::from_value(args["targets"].clone())?,
                        scope,
                    )
                    .await?,
            )?)
        }
        "send_voice" => {
            // The desktop shows the message as soon as it is staged; MCP waits for the send.
            let early = args.get("early").and_then(Value::as_bool).unwrap_or(false);
            let identity = serde_json::from_value(args["identity"].clone())?;
            let upload: crate::model::VoiceUpload = serde_json::from_value(args)?;
            let message = if early {
                service
                    .send_early(move |service, staged| async move {
                        service
                            .send_voice_with(upload, identity, Some(staged))
                            .await
                    })
                    .await?
            } else {
                service.send_voice_with(upload, identity, None).await?
            };
            Ok(json!({"message":message}))
        }
        "send_attachment" => {
            let (chat, path, kind): (String, String, String) = (
                text_arg(&args, "chat")?.into(),
                text_arg(&args, "path")?.into(),
                text_arg(&args, "kind")?.into(),
            );
            let caption: String = args
                .get("caption")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into();
            let view_once = args
                .get("view_once")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mentions: Vec<String> = args
                .get("mentions")
                .filter(|v| !v.is_null())
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default();
            let everyone = args
                .get("mention_everyone")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reply = args
                .get("reply_to")
                .filter(|v| !v.is_null())
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?;
            // The album opened by `start_album` this photo or video belongs to.
            let album = args.get("album").and_then(Value::as_str).map(str::to_owned);
            let early = args.get("early").and_then(Value::as_bool).unwrap_or(false);
            let identity = serde_json::from_value(args["identity"].clone())?;
            let message = service
                .send_early(move |service, staged| async move {
                    service
                        .send_attachment_with(
                            chat,
                            path,
                            kind,
                            caption,
                            view_once,
                            mentions,
                            everyone,
                            reply,
                            album,
                            identity,
                            early.then_some(staged),
                        )
                        .await
                })
                .await?;
            Ok(json!({"message":message}))
        }
        "start_album" => {
            let count = |key: &str| -> Result<u32> {
                Ok(u32::try_from(
                    args.get(key).and_then(Value::as_u64).unwrap_or(0),
                )?)
            };
            let album = service
                .start_album_with(
                    text_arg(&args, "chat")?.into(),
                    count("images")?,
                    count("videos")?,
                    serde_json::from_value(args["identity"].clone())?,
                )
                .await?;
            Ok(json!({"album":album}))
        }
        "send_album" => {
            let items: Vec<crate::model::AlbumItem> = serde_json::from_value(
                args.get("items").cloned().context("items must be a list")?,
            )?;
            let messages = service
                .send_album(text_arg(&args, "chat")?.into(), items)
                .await?;
            Ok(json!({"messages":messages}))
        }
        "save_attachment" => {
            service
                .save_attachment(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "sender")?.into(),
                    text_arg(&args, "id")?.into(),
                    text_arg(&args, "path")?.into(),
                )
                .await?;
            Ok(json!({"saved":true}))
        }
        "save_sticker_sound" => {
            service
                .save_sticker_sound(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "sender")?.into(),
                    text_arg(&args, "id")?.into(),
                    text_arg(&args, "path")?.into(),
                )
                .await?;
            Ok(json!({"saved":true}))
        }
        "save_profile_image" => {
            let jid = text_arg(&args, "jid")?.to_owned();
            let path = text_arg(&args, "path")?;
            let image = service
                .asset(crate::assets::AssetRequest::Profile { jid })
                .await?
                .context("This profile has no picture")?;
            tokio::fs::write(path, image.bytes()?).await?;
            Ok(json!({"saved":true}))
        }
        "favorite_sticker" => {
            let sync_pending = service
                .set_sticker_favorite(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "sender")?.into(),
                    text_arg(&args, "id")?.into(),
                    args["favorite"].as_bool().unwrap_or(true),
                )
                .await?;
            Ok(json!({"updated":true,"sync_pending":sync_pending}))
        }
        "remove_sticker" => {
            let sync_pending = service
                .remove_sticker(text_arg(&args, "hash")?.into())
                .await?;
            Ok(json!({"removed":true,"sync_pending":sync_pending}))
        }
        #[cfg(feature = "media")]
        "create_sticker" => {
            let sync_pending = service
                .create_sticker(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "sender")?.into(),
                    text_arg(&args, "id")?.into(),
                    args.get("sound").and_then(Value::as_bool).unwrap_or(false),
                )
                .await?;
            Ok(json!({"created":true,"sync_pending":sync_pending}))
        }
        #[cfg(feature = "media")]
        "save_gif" => {
            service
                .save_gif(
                    text_arg(&args, "chat")?.into(),
                    text_arg(&args, "sender")?.into(),
                    text_arg(&args, "id")?.into(),
                    text_arg(&args, "path")?.into(),
                )
                .await?;
            Ok(json!({"saved":true}))
        }
        "pair_phone" => {
            service.pair_phone(text_arg(&args, "phone")?.into()).await?;
            Ok(json!({"requested":true}))
        }
        "reconnect" => {
            service.reconnect().await;
            Ok(json!({"requested":true}))
        }
        "mark_read" => {
            service
                .mark_chat_read(text_arg(&args, "chat")?.into())
                .await?;
            Ok(json!({"updated":true}))
        }
        "open_chat" => {
            let (chat, text) = service.open_address(text_arg(&args, "address")?).await?;
            Ok(json!({"chat":chat,"text":text}))
        }
        // Read-only and unlisted: what WhatsApp reports about each address of a chat.
        "diagnose_contact" => {
            service
                .diagnose_contact(text_arg(&args, "chat")?.into())
                .await
        }
        _ => bail!("Unknown tool: {name}"),
    }
}

pub(crate) fn tools() -> Value {
    let cursor = json!({
        "type":"object",
        "properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},
        "required":["timestamp","id","sender"]
    });
    let definitions = [
        (
            "delete_chat",
            "Delete a chat and its local messages and sync the action to linked devices.",
            json!({"chat":{"type":"string"}}),
            vec!["chat"],
            false,
        ),
        (
            "open_chat",
            "Open a chat by phone number, WhatsApp link (wa.me, api.whatsapp.com/send, whatsapp://send) or JID, even without a saved contact. Numbers without a country code use the account's own country. Numbers are checked with WhatsApp first; returns the chat JID and any message text the link carries.",
            json!({"address":{"type":"string"}}),
            vec!["address"],
            false,
        ),
        (
            "mark_unread",
            "Mark a chat unread on linked devices.",
            json!({"chat":{"type":"string"}}),
            vec!["chat"],
            false,
        ),
        (
            "mark_read",
            "Mark a chat read on linked devices and send read receipts when enabled.",
            json!({"chat":{"type":"string"}}),
            vec!["chat"],
            false,
        ),
        (
            "chat_action",
            "Pin, mute or archive a chat. Set enabled to false to undo that action. These settings sync to linked devices.",
            json!({"chat":{"type":"string"},"action":{"type":"string","enum":["pin","mute","archive"]},"enabled":{"type":"boolean"}}),
            vec!["chat", "action", "enabled"],
            false,
        ),
        (
            "reply_status",
            "Reply privately to a status, quoting the original update in the author's chat.",
            json!({"sender":{"type":"string"},"id":{"type":"string"},"text":{"type":"string"},"message_id":{"type":"string"}}),
            vec!["sender", "id", "text"],
            false,
        ),
        (
            "list_statuses",
            "List up to 500 recent status updates from the last 24 hours (oldest first, with deleted_at when the sender deleted them) and their viewed state, excluding locked contacts.",
            json!({}),
            vec![],
            true,
        ),
        (
            "view_status",
            "Mark a status update viewed and send a read receipt when enabled.",
            json!({"sender":{"type":"string"},"id":{"type":"string"}}),
            vec!["sender", "id"],
            false,
        ),
        (
            "next_audio",
            "Find the next audio message in a conversation.",
            json!({"chat":{"type":"string"},"cursor":{"type":"object"}}),
            vec!["chat", "cursor"],
            true,
        ),
        (
            "get_status",
            "Check WhatsApp connection status.",
            json!({}),
            vec![],
            true,
        ),
        (
            "reconnect",
            "Request a WhatsApp reconnect using the existing linked session.",
            json!({}),
            vec![],
            false,
        ),
        (
            "get_privacy",
            "Read the account's WhatsApp privacy settings as category/value pairs.",
            json!({}),
            vec![],
            true,
        ),
        (
            "set_privacy",
            "Change an account-level WhatsApp privacy setting using a category from get_privacy. Contact exclusion lists are managed on the phone.",
            json!({"category":{"type":"string"},"value":{"type":"string","description":"WhatsApp privacy value, such as contacts, none, or all, where supported"}}),
            vec!["category", "value"],
            false,
        ),
        (
            "set_typing",
            "Show or stop showing a typing indicator in a chat. Respects Brazap's Send typing indicators setting.",
            json!({"chat":{"type":"string"},"active":{"type":"boolean"}}),
            vec!["chat", "active"],
            false,
        ),
        (
            "list_chats",
            "List locally stored WhatsApp chats: pinned chats first, then the rest, each most recent first. Without arguments this returns every chat, which can be very large: pass limit for the first ones, or query to find chats by name or phone number, ignoring case and accents. Pass kind to list one kind of conversation. When limit leaves chats out, total is the number of matches.",
            json!({"limit":{"type":"integer","minimum":1},"query":{"type":"string"},"kind":{"type":"string","enum":["chats","groups","communities","channels","lists"]}}),
            vec![],
            true,
        ),
        (
            "get_current_call",
            "Read the active voice or video call.",
            json!({}),
            vec![],
            true,
        ),
        (
            "start_call",
            "Start a real one-to-one WhatsApp call using this computer's microphone and optional camera.",
            json!({"chat":{"type":"string"},"video":{"type":"boolean"}}),
            vec!["chat"],
            false,
        ),
        (
            "answer_call",
            "Answer the currently ringing call. Video enables this computer's camera.",
            json!({"id":{"type":"string"},"video":{"type":"boolean"}}),
            vec!["id"],
            false,
        ),
        (
            "end_call",
            "Decline or hang up a WhatsApp call.",
            json!({"id":{"type":"string"}}),
            vec!["id"],
            false,
        ),
        (
            "dismiss_call",
            "Dismiss an ended call from the active-call view. This does not remove its history.",
            json!({"id":{"type":"string"}}),
            vec!["id"],
            false,
        ),
        (
            "mute_call",
            "Mute or unmute the call microphone.",
            json!({"id":{"type":"string"},"muted":{"type":"boolean"}}),
            vec!["id", "muted"],
            false,
        ),
        (
            "camera_call",
            "Enable or disable the camera during a connected call.",
            json!({"id":{"type":"string"},"enabled":{"type":"boolean"}}),
            vec!["id", "enabled"],
            false,
        ),
        (
            "list_calls",
            "List locally stored WhatsApp call history, most recent first.",
            json!({}),
            vec![],
            true,
        ),
        (
            "business_profile",
            "Read a WhatsApp Business contact's public profile: description, categories, address, opening hours (minutes past midnight, day 0 is Sunday, in its time zone), email, websites and the first products of its catalog. `business` is null when the contact is not a business.",
            json!({"chat":{"type":"string"}}),
            vec!["chat"],
            true,
        ),
        (
            "group_members",
            "List a group's members who can be tagged with @: their JID, name and phone number.",
            json!({"chat":{"type":"string"}}),
            vec!["chat"],
            true,
        ),
        (
            "search",
            "Search locally saved chat names, phone numbers, filenames, and message contents. Pass chat to search one conversation, or kind to search one kind of conversation; pass next as cursor to load older matches.",
            json!({"query":{"type":"string","minLength":1},"chat":{"type":"string"},"kind":{"type":"string","enum":["chats","groups","communities","channels","lists"]},"cursor":{"type":"object","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]}}),
            vec!["query"],
            true,
        ),
        (
            "transcribe_audio",
            "Transcribe a voice message on this computer with Parakeet v3 (automatic language detection) when transcription is enabled. Voice messages already transcribed also carry a transcript in read_messages. Waits up to wait_seconds (default 120) and returns status done, failed, queued or running, plus the model that produced the text. Pass retranscribe to replace a finished transcript with a fresh one from Parakeet v3.",
            json!({"chat":{"type":"string"},"sender":{"type":"string"},"id":{"type":"string"},"wait_seconds":{"type":"integer","minimum":0,"maximum":600},"retranscribe":{"type":"boolean","description":"Transcribe again even if a transcript exists"}}),
            vec!["chat", "sender", "id"],
            false,
        ),
        (
            "read_messages",
            "Read persisted messages chronologically. Pass the oldest message timestamp, id and sender as cursor to page without skipping same-second messages.",
            json!({"chat":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":500},"before":{"type":"integer","description":"Exclusive Unix timestamp; prefer cursor"},"cursor":cursor}),
            vec!["chat"],
            true,
        ),
        (
            "message_window",
            "Read a saved message and surrounding conversation, using its id and sender from search or read_messages.",
            json!({"chat":{"type":"string"},"id":{"type":"string"},"sender":{"type":"string"}}),
            vec!["chat", "id", "sender"],
            true,
        ),
        (
            "newer_messages",
            "Read saved messages after a message cursor, starting with those closest to the cursor.",
            json!({"chat":{"type":"string"},"cursor":cursor,"limit":{"type":"integer","minimum":1,"maximum":500}}),
            vec!["chat", "cursor"],
            true,
        ),
        (
            "older_messages",
            "Load older messages before the oldest saved cursor, requesting history from the linked phone when the archive has no older page.",
            json!({"chat":{"type":"string"},"cursor":cursor}),
            vec!["chat", "cursor"],
            false,
        ),
        (
            "chat_media",
            "Browse the photos and videos, documents, audio, or links saved in a chat. Pass the returned next cursor for another page.",
            json!({"chat":{"type":"string"},"kind":{"type":"string","enum":["media","files","audio","links"]},"cursor":cursor}),
            vec!["chat"],
            true,
        ),
        (
            "send_message",
            "Send a WhatsApp text message to the exact chat JID. Reuse message_id to retry a failed send without changing its identity. To tag group members, write @<number> for each (the part of their JID before @) and list their JIDs in mentions; group_members lists who can be tagged.",
            json!({"chat":{"type":"string"},"text":{"type":"string","minLength":1},"mentions":{"type":"array","items":{"type":"string"}},"mention_everyone":{"type":"boolean","description":"Tag everyone in the group; write @all in the text"},"message_id":{"type":"string","maxLength":80},"reply_to":{"type":"object","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]}}),
            vec!["chat", "text"],
            false,
        ),
        (
            "edit_message",
            "Edit the text of a message you sent, or the caption of your photo, video or document, within 15 minutes of sending it. Voice messages, stickers and other media cannot be edited. Returns the message with its new text and edited set.",
            json!({"chat":{"type":"string"},"id":{"type":"string","description":"The id of your own message, from read_messages or send_message"},"text":{"type":"string","minLength":1}}),
            vec!["chat", "id", "text"],
            false,
        ),
        (
            "react_message",
            "React to a saved message with an emoji, or an empty string to remove your reaction.",
            json!({"chat":{"type":"string"},"target":{"type":"object","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]},"emoji":{"type":"string"}}),
            vec!["chat", "target", "emoji"],
            false,
        ),
        (
            "press_message_button",
            "Press a quick-reply button of a business message (its button number, counting from 0, is its position in the message's actions). Sends the same response WhatsApp's apps send.",
            json!({"chat":{"type":"string"},"target":{"type":"object","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]},"button":{"type":"integer","minimum":0}}),
            vec!["chat", "target", "button"],
            false,
        ),
        (
            "forward_messages",
            "Forward selected saved messages to a person or group. Returns sent source identities and any partial failure; retry only unsent messages.",
            json!({"source":{"type":"string"},"destination":{"type":"string"},"targets":{"type":"array","minItems":1,"maxItems":50,"items":{"type":"object","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]}}}),
            vec!["source", "destination", "targets"],
            false,
        ),
        (
            "delete_messages",
            "Delete saved messages using timestamp, id and sender from read_messages. Scope 'me' removes them for you and your linked devices; 'everyone' permanently revokes eligible messages you sent. Returns deleted targets and any per-message failures.",
            json!({"chat":{"type":"string"},"targets":{"type":"array","minItems":1,"maxItems":50,"items":cursor},"scope":{"type":"string","enum":["me","everyone"]}}),
            vec!["chat", "targets", "scope"],
            false,
        ),
        (
            "send_voice",
            "Send a local Ogg Opus recording as a WhatsApp voice message. With view_once, the recipient can play it only once and Brazap keeps no copy of the audio.",
            json!({"chat":{"type":"string"},"path":{"type":"string"},"duration_seconds":{"type":"integer","minimum":1,"maximum":600},"waveform":{"type":"array","maxItems":64,"items":{"type":"integer","minimum":0,"maximum":255}},"reply_to":{"type":"object","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]},"view_once":{"type":"boolean","description":"Send as a view-once voice message"}}),
            vec!["chat", "path", "duration_seconds"],
            false,
        ),
        (
            "send_attachment",
            "Upload and send a local file as an image, video, audio file, WebP sticker, or document. Images, videos, and documents support captions and group mentions using the same syntax as send_message. Images and videos can be sent view once.",
            json!({"chat":{"type":"string"},"path":{"type":"string"},"kind":{"type":"string","enum":["image","video","audio","sticker","file"]},"caption":{"type":"string"},"mentions":{"type":"array","items":{"type":"string"}},"mention_everyone":{"type":"boolean"},"view_once":{"type":"boolean","description":"Send an image or video as view once; rejected for other kinds"},"reply_to":cursor}),
            vec!["chat", "path", "kind"],
            false,
        ),
        (
            "send_album",
            "Upload and send 2 to 100 local photos and videos together as one album, in order. WhatsApp has no caption for the album itself: each item may have its own caption, and an album caption is usually given on its first item. Returns the sent photos and videos.",
            json!({"chat":{"type":"string"},"items":{"type":"array","minItems":2,"maxItems":100,"items":{"type":"object","properties":{"path":{"type":"string"},"kind":{"type":"string","enum":["image","video"]},"caption":{"type":"string"},"mentions":{"type":"array","items":{"type":"string"}},"mention_everyone":{"type":"boolean"}},"required":["path","kind"]}}}),
            vec!["chat", "items"],
            false,
        ),
        (
            "sticker_catalog",
            "List your synced favorite and recent WhatsApp stickers.",
            json!({}),
            vec![],
            true,
        ),
        (
            "sync_stickers",
            "Attempt to sync favorite and recent stickers with WhatsApp and return the locally available sticker catalog.",
            json!({}),
            vec![],
            false,
        ),
        (
            "send_sticker",
            "Send a sticker from your WhatsApp sticker catalog.",
            json!({"chat":{"type":"string"},"hash":{"type":"string"},"reply_to":{"type":"object","description":"The message this answers, as read_messages returns it","properties":{"timestamp":{"type":"integer"},"id":{"type":"string"},"sender":{"type":"string"}},"required":["timestamp","id","sender"]}}),
            vec!["chat", "hash"],
            false,
        ),
        (
            "save_attachment",
            "Save a message attachment from SQLite or WhatsApp to a local path. View-once media cannot be saved; it opens only on the phone.",
            json!({"chat":{"type":"string"},"sender":{"type":"string"},"id":{"type":"string"},"path":{"type":"string"}}),
            vec!["chat", "sender", "id", "path"],
            false,
        ),
        (
            "save_sticker_sound",
            "Save the audio track of a sticker with sound to a path on the computer running Brazap.",
            json!({"chat":{"type":"string"},"sender":{"type":"string"},"id":{"type":"string"},"path":{"type":"string"}}),
            vec!["chat", "sender", "id", "path"],
            false,
        ),
        (
            "save_profile_image",
            "Save the profile picture shown for a chat or contact as PNG to a path on the computer running Brazap.",
            json!({"jid":{"type":"string"},"path":{"type":"string"}}),
            vec!["jid", "path"],
            false,
        ),
        (
            "favorite_sticker",
            "Add the sticker in a message to My stickers (favorite: true, the default) or remove it (favorite: false). The result reports sync_pending when the change is saved locally and still needs to sync to linked devices.",
            json!({"chat":{"type":"string"},"sender":{"type":"string"},"id":{"type":"string"},"favorite":{"type":"boolean"}}),
            vec!["chat", "sender", "id"],
            false,
        ),
        (
            "remove_sticker",
            "Remove a sticker from the Brazap picker by its catalog hash and unfavorite it on linked devices. Keeps the messages that contain it. The result reports sync_pending when the favorite change still needs to sync.",
            json!({"hash":{"type":"string"}}),
            vec!["hash"],
            false,
        ),
        #[cfg(feature = "media")]
        (
            "create_sticker",
            "Make a sticker from a photo, video, GIF, or video sent as a file, and add it to My stickers. Uses up to 10 seconds of video, optionally with sound. The result reports sync_pending when the sticker is saved locally and still needs to sync to linked devices.",
            json!({"chat":{"type":"string"},"sender":{"type":"string"},"id":{"type":"string"},"sound":{"type":"boolean"}}),
            vec!["chat", "sender", "id"],
            false,
        ),
        #[cfg(feature = "media")]
        (
            "save_gif",
            "Save the GIF or animated sticker in a message to a local path as a .gif file.",
            json!({"chat":{"type":"string"},"sender":{"type":"string"},"id":{"type":"string"},"path":{"type":"string"}}),
            vec!["chat", "sender", "id", "path"],
            false,
        ),
    ];
    Value::Array(definitions.into_iter().map(|(name,description,properties,required,read)|json!({
        "name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required},
        "annotations":{"readOnlyHint":read,"destructiveHint":matches!(name, "delete_chat" | "delete_messages"),"openWorldHint":!read}
    })).collect())
}

/// Tools visible to a session. Streamable HTTP clients only see what their
/// scopes allow; the desktop and IPC sessions see the full catalog.
pub(crate) fn tools_for_host(server: bool) -> Value {
    let mut all = tools();
    if server && let Some(list) = all.as_array_mut() {
        // An MCP action grant is not permission to read or overwrite VPS files.
        list.retain(|tool| {
            !matches!(
                tool["name"].as_str(),
                Some(
                    "send_attachment"
                        | "send_voice"
                        | "send_album"
                        | "save_attachment"
                        | "save_sticker_sound"
                        | "save_profile_image"
                        | "save_gif"
                        | "start_call"
                        | "answer_call"
                        | "end_call"
                        | "mute_call"
                        | "camera_call"
                )
            )
        });
    }
    all
}

fn tools_for(session: &Session, server: bool) -> Value {
    let all = tools_for_host(server);
    let Some(scopes) = session.scopes else {
        return all;
    };
    let Some(tools) = all.as_array() else {
        return all;
    };
    Value::Array(
        tools
            .iter()
            .filter(|tool| scopes.allows(tool))
            .cloned()
            .collect(),
    )
}

pub async fn handle(
    service: &Arc<Service>,
    request: Value,
    session: &mut Session,
) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let error = |code: i32, message: String| json!({"jsonrpc":"2.0","id":id.clone().unwrap_or(Value::Null),"error":{"code":code,"message":message}});
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_empty() {
        return Some(error(-32600, "Invalid JSON-RPC request".into()));
    }
    if (session.http || is_mcp_method(method)) && !service.mcp_enabled().await {
        session.negotiated = false;
        session.initialized = false;
        id.as_ref()?;
        return Some(error(DISABLED_CODE, DISABLED_MESSAGE.into()));
    }
    if session.http && method.starts_with("brazap/") {
        return Some(error(-32601, format!("Method not found: {method}")));
    }
    if method == "notifications/initialized" {
        session.initialized = session.negotiated;
        return None;
    }
    if method.starts_with("notifications/") {
        return None;
    }
    id.as_ref()?;
    let result: Result<Value> = match method {
        "initialize" => {
            session.negotiated = true;
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(LATEST_PROTOCOL);
            let protocol = if SUPPORTED_PROTOCOLS.contains(&requested) {
                requested
            } else {
                LATEST_PROTOCOL
            };
            Ok(
                json!({"protocolVersion":protocol,"serverInfo":{"name":"brazap","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{"listChanged":false}},"instructions":if service.config.demo {"Offline demo profile. All messages and actions are simulated locally in SQLite; no WhatsApp connection exists."} else {"Use exact chat JIDs from list_chats. Text and attachment sends deliver real WhatsApp messages."}}),
            )
        }
        "ping" => Ok(json!({})),
        "brazap/server" => Ok(
            json!({"server":service.config.server, "demo":service.config.demo,
            "protocol":crate::ipc::BRIDGE_VERSION, "channel": service.settings.read().await.update_channel}),
        ),
        "brazap/mcp/status" => Ok(service.mcp_status().await),
        "brazap/devices" => service.devices.manage(service, &params).await,
        "brazap/watch" if service.config.server => Ok(service.watch_revision(&params).await),
        "brazap/sync" if service.config.server => {
            let mut activation = service
                .poll_desktop(
                    params["pid"].as_u64().unwrap_or_default() as u32,
                    params["viewing"].as_str().map(str::to_owned),
                    params["focused"] == true,
                    params["session"].as_str(),
                    &params["notices"],
                )
                .await;
            if crate::mcp_http::pending_approval().await {
                activation["pending"] = json!(true);
            }
            let revision = service.revision();
            if params["since"].as_u64() == Some(revision) {
                Ok(json!({"activation":activation}))
            } else {
                service
                    .snapshot(params["chat"].as_str().map(str::to_owned))
                    .await
                    .map(|mut snapshot| {
                        // A concurrent commit must trigger the next refresh even
                        // if it lands between two queries of this snapshot.
                        snapshot.revision = revision;
                        json!({"snapshot":snapshot,"activation":activation})
                    })
            }
        }
        "brazap/mcp_clients" => crate::mcp_http::clients_snapshot().await,
        "brazap/mcp_decide" => {
            let id = text_arg(&params, "id");
            let allow = params.get("allow").and_then(Value::as_bool);
            match (id, allow) {
                (Ok(id), Some(allow)) => {
                    crate::mcp_http::decide(
                        id,
                        allow,
                        params
                            .get("write")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    )
                    .await
                }
                (Err(error), _) => Err(error),
                (_, None) => Err(anyhow::anyhow!("allow must be a boolean")),
            }
        }
        "brazap/mcp_revoke" => match text_arg(&params, "id") {
            Ok(id) => crate::mcp_http::revoke(id).await,
            Err(error) => Err(error),
        },
        "brazap/activate" => {
            service
                .activate_desktop(
                    params
                        .get("chat")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                )
                .await
        }
        "brazap/desktop" => {
            let mut activation = service
                .poll_desktop(
                    params["pid"].as_u64().unwrap_or(0) as u32,
                    params["chat"].as_str().map(str::to_owned),
                    params["focused"].as_bool().unwrap_or(false),
                    None,
                    &params["notices"],
                )
                .await;
            activation["revision"] = json!(service.revision());
            Ok(activation)
        }
        "brazap/settings" => {
            service
                .settings_view(params["usage"].as_bool().unwrap_or(true))
                .await
        }
        "brazap/settings/patch" if service.config.server => {
            match service
                .change_settings(|current| current.patched(&params))
                .await
            {
                Ok((revision, settings)) => {
                    crate::mcp_http::settings_changed().await;
                    Ok(json!({"saved": true, "revision":revision, "settings": settings}))
                }
                Err(error) => Err(error),
            }
        }
        "brazap/settings/save" => match serde_json::from_value(params) {
            Ok(settings) => match service.save_settings(settings).await {
                Ok(revision) => {
                    crate::mcp_http::settings_changed().await;
                    Ok(json!({"saved":true,"revision":revision}))
                }
                Err(error) => Err(error),
            },
            Err(e) => Err(e.into()),
        },
        "brazap/privacy" => service.whatsapp_privacy().await.map(|v| json!(v)),
        "brazap/privacy/set" => match (text_arg(&params, "category"), text_arg(&params, "value")) {
            (Ok(category), Ok(value)) => service
                .set_whatsapp_privacy(category, value)
                .await
                .map(|_| json!({"saved":true})),
            _ => Err(anyhow::anyhow!("Invalid privacy choice")),
        },
        "brazap/cache/clear" => service
            .archive
            .clear_derived_cache()
            .await
            .map(|_| json!({"cleared":true})),
        "brazap/updates/install" => match text_arg(&params, "version") {
            Ok(version) => service
                .install_server_update(version)
                .await
                .map(|_| json!({"restarting":true})),
            Err(error) => Err(error),
        },
        "brazap/updates" => service
            .check_updates(params["download"].as_bool().unwrap_or(false), false)
            .await
            .map(|v| json!(v.for_desktop(service.config.server))),
        "brazap/logout" => service
            .request_logout()
            .await
            .map(|_| json!({"logged_out":true})),
        "brazap/typing" => match text_arg(&params, "chat") {
            Ok(chat) => service
                .typing(chat, params["active"].as_bool().unwrap_or(false))
                .await
                .map(|_| json!({})),
            Err(e) => Err(e),
        },
        #[cfg(feature = "desktop")]
        "brazap/call/frame" => match text_arg(&params, "id") {
            Ok(id) => {
                let frame = service
                    .call_preview(
                        &id,
                        params["local"].as_bool().unwrap_or(false),
                        params["after"].as_u64().unwrap_or(0),
                    )
                    .await;
                match frame {
                    Some(frame) => tokio::task::spawn_blocking(move || {
                        crate::calling::EncodedFrame::encode(&frame)
                    })
                    .await
                    .map_err(anyhow::Error::from)
                    .flatten()
                    .map(|frame| json!({"frame":frame})),
                    None => Ok(json!({"frame":null})),
                }
            }
            Err(e) => Err(e),
        },
        #[cfg(feature = "desktop")]
        "brazap/call/status" => match text_arg(&params, "id") {
            Ok(id) => Ok(json!({"status":service.call_status(&id).await})),
            Err(e) => Err(e),
        },
        "brazap/diagnostics" => service.diagnostics().await,
        "brazap/snapshot" => service
            .snapshot(
                params
                    .get("chat")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            )
            .await
            .and_then(|v| Ok(serde_json::to_value(v)?)),
        "brazap/asset" => match serde_json::from_value(params) {
            Ok(request) => service
                .asset(request)
                .await
                .and_then(|asset| Ok(serde_json::to_value(asset)?)),
            Err(error) => Err(error.into()),
        },
        "brazap/delivery_status" => service.delivery_status(params).await,
        "brazap/deliver" => service.deliver(params).await,
        "brazap/call" => match text_arg(&params, "name") {
            Ok(name) => {
                call(
                    service,
                    name,
                    params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                )
                .await
            }
            Err(e) => Err(e),
        },
        "tools/list" if session.initialized => {
            Ok(json!({"tools":tools_for(session, service.config.server)}))
        }
        "tools/call" if session.initialized => {
            let name = match text_arg(&params, "name") {
                Ok(name) => name,
                Err(e) => return Some(error(-32602, e.to_string())),
            };
            let available = tools_for(session, service.config.server);
            if !available
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool["name"].as_str() == Some(name)))
            {
                let known = tools().as_array().is_some_and(|tools| {
                    tools.iter().any(|tool| tool["name"].as_str() == Some(name))
                });
                if known {
                    return Some(error(
                        -32001,
                        format!("This client does not have the scope required for {name}"),
                    ));
                }
                return Some(error(-32602, format!("Unknown tool: {name}")));
            }
            // The window can explicitly trigger a WhatsApp sync through
            // brazap/call. The public sticker_catalog tool only lists stickers.
            if session.http
                && name == "sticker_catalog"
                && params["arguments"].get("sync").is_some()
            {
                return Some(error(
                    -32602,
                    "sticker_catalog takes no sync argument".into(),
                ));
            }
            match call(
                service,
                name,
                params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            )
            .await
            {
                Ok(value) => Ok(
                    json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value,"isError":false}),
                ),
                Err(e) => {
                    Ok(json!({"content":[{"type":"text","text":format!("{e:#}")}],"isError":true}))
                }
            }
        }
        "tools/list" | "tools/call" => {
            return Some(error(-32002, "Initialize this MCP session first".into()));
        }
        _ => return Some(error(-32601, format!("Method not found: {method}"))),
    };
    Some(match result {
        Ok(result) => {
            let mut response = json!({"jsonrpc":"2.0","id":id});
            response["result"] = result;
            response
        }
        Err(e) => error(-32602, format!("{e:#}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// These tests commit several new SQLite profiles. Keep them in memory where
    /// possible: on a busy disk the syncs took the suite from 1 to 80 seconds.
    fn profile_dir() -> tempfile::TempDir {
        let memory = std::path::Path::new("/dev/shm");
        if cfg!(target_os = "linux") && memory.is_dir() {
            if let Ok(dir) = tempfile::tempdir_in(memory) {
                return dir;
            }
        }
        tempfile::tempdir().unwrap()
    }

    async fn demo_service(dir: &std::path::Path, mcp: Option<bool>) -> Arc<Service> {
        let config = Config {
            desktop_route: dir.join("desktop-mode.json"),
            mcp_port: crate::mcp_http::DEFAULT_PORT,
            mcp_origin: None,
            data_dir: dir.to_owned(),
            server: false,
            connect: None,
            demo: true,
            demo_density: false,
            mcp,
        };
        Service::open(&config).await.unwrap()
    }

    fn request(id: u64, method: &str, params: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    }

    async fn initialize(service: &Arc<Service>, session: &mut Session) -> Value {
        let response = handle(service, request(1, "initialize", json!({})), session)
            .await
            .unwrap();
        let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        assert!(handle(service, notification, session).await.is_none());
        response
    }

    fn disabled(response: &Value) -> bool {
        response["error"]["code"].as_i64() == Some(DISABLED_CODE as i64)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_is_disabled_by_default() {
        let dir = profile_dir();
        let service = demo_service(dir.path(), None).await;
        assert!(!service.mcp_enabled().await);
        let mut session = Session::default();

        assert!(disabled(&initialize(&service, &mut session).await));
        for (method, params) in [
            ("tools/list", json!({})),
            ("tools/call", json!({"name":"get_status","arguments":{}})),
            ("resources/list", json!({})),
        ] {
            let response = handle(&service, request(2, method, params), &mut session)
                .await
                .unwrap();
            assert!(disabled(&response), "{method} must be refused: {response}");
        }

        // The desktop window's internal methods keep working on the same channel.
        let mut desktop = Session::default();
        let settings = handle(
            &service,
            request(3, "brazap/settings", json!({})),
            &mut desktop,
        )
        .await
        .unwrap();
        assert_eq!(settings["result"]["mcp"]["enabled"], json!(false));
        let status = handle(
            &service,
            request(4, "brazap/mcp/status", json!({})),
            &mut desktop,
        )
        .await
        .unwrap();
        assert_eq!(status["result"]["enabled"], json!(false));
        assert_eq!(status["result"]["override"], Value::Null);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disabled_http_client_cannot_use_internal_methods() {
        let dir = profile_dir();
        let service = demo_service(dir.path(), None).await;
        let mut session = Session::http(Scopes::default());
        for method in ["ping", "brazap/snapshot", "brazap/call"] {
            let response = handle(&service, request(1, method, json!({})), &mut session)
                .await
                .unwrap();
            assert!(disabled(&response), "{method} must be refused: {response}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn enabling_mcp_exposes_tools_without_restart() {
        let dir = profile_dir();
        let service = demo_service(dir.path(), None).await;
        let mut settings = service.settings.read().await.clone();
        settings.mcp.enabled = true;
        service.save_settings(settings.clone()).await.unwrap();

        let mut session = Session::http(Scopes {
            read: true,
            send: true,
        });
        let response = initialize(&service, &mut session).await;
        assert!(
            response["result"]["capabilities"]["tools"].is_object(),
            "{response}"
        );
        let list = handle(&service, request(2, "tools/list", json!({})), &mut session)
            .await
            .unwrap();
        assert_eq!(list["result"]["tools"], tools());
        let call = handle(
            &service,
            request(3, "tools/call", json!({"name":"get_status","arguments":{}})),
            &mut session,
        )
        .await
        .unwrap();
        assert_eq!(call["result"]["isError"], json!(false), "{call}");

        // Turning it off applies to sessions that are already connected.
        settings.mcp.enabled = false;
        service.save_settings(settings).await.unwrap();
        let list = handle(&service, request(4, "tools/list", json!({})), &mut session)
            .await
            .unwrap();
        assert!(disabled(&list), "{list}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn saved_mcp_choice_persists_and_old_settings_stay_disabled() {
        let dir = profile_dir();
        let service = demo_service(dir.path(), None).await;
        // Settings saved by a version without the MCP option.
        service
            .archive
            .set_preference(
                "app_settings".into(),
                r#"{"appearance":{"language":"pt-BR"}}"#.into(),
            )
            .await
            .unwrap();
        drop(service);
        let service = demo_service(dir.path(), None).await;
        assert!(!service.mcp_enabled().await);
        assert_eq!(service.settings.read().await.appearance.language, "pt-BR");

        let mut settings = service.settings.read().await.clone();
        settings.mcp.enabled = true;
        service.save_settings(settings).await.unwrap();
        drop(service);
        let service = demo_service(dir.path(), None).await;
        assert!(service.mcp_enabled().await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn environment_override_wins_over_saved_setting() {
        let dir = profile_dir();
        let service = demo_service(dir.path(), Some(true)).await;
        assert!(!service.settings.read().await.mcp.enabled);
        let mut session = Session::default();
        let response = initialize(&service, &mut session).await;
        assert!(response.get("result").is_some(), "{response}");
        let mut settings = service.settings.read().await.clone();
        settings.mcp.enabled = true;
        service.save_settings(settings).await.unwrap();
        drop(service);

        let service = demo_service(dir.path(), Some(false)).await;
        assert!(!service.mcp_enabled().await);
        let mut session = Session::default();
        assert!(disabled(&initialize(&service, &mut session).await));
    }
}
