use super::{Command, State, chat_actions::Change, view::*};
use crate::{
    chat::ChatAction,
    config::Config,
    ipc::Remote,
    model::{Chat, Message, Phase},
};
use rune::{ClipboardContent, ClipboardImage, Color, El, Icon, Tx, col, el};
use serde_json::json;

pub(super) const PIN: Icon = Icon {
    name: "pinned-chat",
    view: 24.0,
    body: r#"<path d="m8 3 8 0-1 6 4 4v2H5v-2l4-4-1-6Zm4 12v7" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/>"#,
};
pub(super) const MUTE: Icon = Icon {
    name: "muted-chat",
    view: 24.0,
    body: r#"<path d="M8 6a5 5 0 0 1 9 3v5l2 3H7M10 21h4M3 3l18 18" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};

pub(super) enum Target {
    Chat(Chat),
    Profile { jid: String, name: String },
    Message(Message),
}
pub(super) struct Open {
    target: Target,
    point: [f32; 2],
}

impl State {
    pub(super) fn chat_menu(&mut self, chat: Chat, p: rune::PointerPress) {
        self.media_menu = None;
        self.context_menu = Some(Open {
            target: Target::Chat(chat),
            point: [p.x, p.y],
        });
    }
    pub(super) fn profile_menu(&mut self, jid: String, name: String, p: rune::PointerPress) {
        self.media_menu = None;
        self.context_menu = Some(Open {
            target: Target::Profile { jid, name },
            point: [p.x, p.y],
        });
    }
    pub(super) fn message_menu(&mut self, message: Message, p: rune::PointerPress) {
        self.media_menu = None;
        self.context_menu = Some(Open {
            target: Target::Message(message),
            point: [p.x, p.y],
        });
    }
    pub(super) fn close_expired_status_menu(&mut self) {
        let target = match &self.context_menu {
            Some(Open {
                target: Target::Message(m),
                ..
            }) => Some(m),
            _ => self.media_menu.as_ref().map(|(_, m)| m),
        };
        if target.is_some_and(|m| {
            m.chat == crate::stories::CHAT
                && !self
                    .snapshot
                    .statuses
                    .iter()
                    .any(|u| u.message.id == m.id && u.message.sender == m.sender)
        }) {
            self.close_context_menu();
        }
    }
    pub(super) fn close_context_menu(&mut self) {
        self.context_menu = None;
        self.media_menu = None;
    }
    fn copy_media(&mut self, message: Message) {
        self.close_context_menu();
        self.copy_generation = self.copy_generation.wrapping_add(1);
        let _ = self
            .tx
            .send(Command::CopyMedia(self.copy_generation, message));
    }
}

pub(super) fn item(
    name: &str,
    enabled: bool,
    danger: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let item = label(
        super::locale::tr(name),
        12.0,
        if danger {
            Color {
                r: 0.95,
                g: 0.25,
                b: 0.25,
                a: 1.0,
            }
        } else {
            INK
        },
    )
    .key(format!("context-{name}"))
    .w_full()
    .px(12.0)
    .py(10.0)
    .radius(8.0)
    .role("menuitem")
    .press_on_return()
    .press(Color::WHITE.alpha(0.09))
    .label(super::locale::tr(name))
    .hover(Color::WHITE.alpha(0.065))
    .on_press_tx(action);
    if enabled { item } else { item.dim(0.4).inert() }
}

fn chat_items(s: &State, c: &Chat) -> El {
    let enabled = s.can_manage_chat(&c.jid);
    let mut body = col()
        .min_w(super::locale::scale(222.0))
        .gap(2.0)
        .padding(6.0);
    for (action, active, yes, no) in [
        (ChatAction::Pin, c.pinned, "Pin chat", "Unpin chat"),
        (
            ChatAction::Mute,
            c.muted,
            "Mute notifications",
            "Unmute notifications",
        ),
        (
            ChatAction::Archive,
            c.archived,
            "Archive chat",
            "Unarchive chat",
        ),
    ] {
        let jid = c.jid.clone();
        body = body.child(item(
            if active { no } else { yes },
            enabled,
            false,
            move |s, _| s.manage_chat(&jid, Change::Setting(action, !active)),
        ));
    }
    let jid = c.jid.clone();
    let unread = c.unread > 0;
    body = body.child(item(
        if unread {
            "Mark as read"
        } else {
            "Mark as unread"
        },
        enabled,
        false,
        move |s, _| s.manage_chat(&jid, Change::Unread(!unread)),
    ));
    let chat = c.clone();
    body.child(el().w_full().h(1.0).my(4.0).fill(BORDER))
        .child(item("Delete chat…", enabled, true, move |s, _| {
            s.close_context_menu();
            s.delete_chat = Some(chat.clone());
        }))
}

fn profile_items(jid: &str, name: &str) -> El {
    let mut body = col()
        .min_w(super::locale::scale(222.0))
        .gap(2.0)
        .padding(6.0);
    let target = jid.to_owned();
    body = body.child(item("Copy image", true, false, move |s, _| {
        s.close_context_menu();
        s.copy_generation = s.copy_generation.wrapping_add(1);
        let _ =
            s.tx.send(Command::CopyProfile(s.copy_generation, target.clone()));
    }));
    let (target, name) = (jid.to_owned(), name.to_owned());
    body.child(item("Download image", true, false, move |s, tx| {
        s.close_context_menu();
        let (target, stem) = (target.clone(), name.clone());
        let file: String = stem
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let options = rune::FileDialogOptions {
            title: "Save profile picture".into(),
            file_name: Some(format!(
                "{}.png",
                if file.trim_matches('_').is_empty() {
                    "profile"
                } else {
                    &file
                }
            )),
            ..Default::default()
        };
        tx.save_file(options, move |s: &mut State, result, _| match result {
            Ok(Some(path)) => {
                let _ = s.tx.send(Command::SaveProfile(target.clone(), path));
            }
            Ok(None) => {}
            Err(error) => s.error = Some(error.to_string()),
        });
    }))
}

impl State {
    /// Adds a message's sticker to My stickers, or removes it.
    pub(super) fn favorite_sticker(&mut self, m: &Message, favorite: bool) {
        let Some(hash) = m.sticker_hash.clone() else {
            return;
        };
        // Shown at once; the next snapshot carries what WhatsApp accepted.
        self.snapshot
            .favorite_stickers
            .retain(|saved| *saved != hash);
        if favorite {
            self.snapshot.favorite_stickers.push(hash);
        }
        self.run_sticker_job(
            "favorite_sticker",
            json!({"chat":m.chat,"sender":m.sender,"id":m.id,"favorite":favorite}),
            if favorite {
                "Sticker added to My stickers"
            } else {
                "Sticker removed from My stickers"
            },
            None,
        );
    }

    /// Makes a sticker from a photo, video or GIF and adds it to My stickers.
    pub(super) fn create_sticker(&mut self, m: &Message, sound: bool) {
        self.run_sticker_job(
            "create_sticker",
            json!({"chat":m.chat,"sender":m.sender,"id":m.id,"sound":sound}),
            "Sticker added to My stickers",
            Some("Creating sticker…"),
        );
    }

    pub(super) fn remove_picker_sticker(&mut self, hash: String) {
        self.run_sticker_job(
            "remove_sticker",
            json!({"hash":hash}),
            "Sticker removed from My stickers",
            None,
        );
    }

    fn run_sticker_job(
        &mut self,
        tool: &'static str,
        args: serde_json::Value,
        done: &'static str,
        working: Option<&str>,
    ) {
        self.error = None;
        if self.tx.send(Command::Sticker(tool, args, done)).is_err() {
            self.error = Some("The local service stopped".into());
            return;
        }
        self.sticker_jobs += 1;
        if let Some(working) = working {
            self.notice = Some((working.into(), None));
        }
    }
}

fn message_items(s: &State, m: &Message) -> El {
    let mut body = col()
        .min_w(super::locale::scale(222.0))
        .gap(2.0)
        .padding(6.0);
    if !m.text.is_empty() {
        let text = m.text.clone();
        body = body.child(item("Copy text", true, false, move |s, tx| {
            s.close_context_menu();
            s.copy_generation = s.copy_generation.wrapping_add(1);
            tx.copy_rich(ClipboardContent::new(text.clone()));
        }));
    }
    if m.attachment() {
        let target = m.clone();
        body = body.child(item(
            match m.kind.as_str() {
                "image" => "Copy image",
                "sticker" => "Copy sticker",
                "video" if m.gif => "Copy GIF",
                "video" => "Copy video",
                "audio" => "Copy audio",
                _ => "Copy file",
            },
            true,
            false,
            move |s, _| s.copy_media(target.clone()),
        ));
        if m.kind == "audio"
            && let Some(transcript) = s.transcript(m)
            && transcript.status == "done"
            && !transcript.text.trim().is_empty()
        {
            let text = transcript.text.clone();
            body = body.child(item("Copy transcript", true, false, move |s, tx| {
                s.close_context_menu();
                s.copy_generation = s.copy_generation.wrapping_add(1);
                tx.copy(text.clone());
            }));
        }
        let target = m.clone();
        body = body.child(item("Download media", true, false, move |s, tx| {
            s.close_context_menu();
            save_file(s, tx, target.clone());
        }));
    }
    if m.kind == "sticker"
        && let Some(hash) = &m.sticker_hash
    {
        let saved = s.snapshot.favorite_stickers.contains(hash);
        let target = m.clone();
        body = body.child(item(
            if saved {
                "Remove from My stickers"
            } else {
                "Add to My stickers"
            },
            true,
            false,
            move |s, _| {
                s.close_context_menu();
                s.favorite_sticker(&target, !saved);
            },
        ));
    }
    if m.kind == "image" || m.video_attachment() {
        let target = m.clone();
        body = body.child(item(
            "Create sticker",
            s.sticker_jobs == 0,
            false,
            move |s, _| {
                s.close_context_menu();
                s.create_sticker(&target, false);
            },
        ));
    }
    // A video's sound can play with its sticker, as WhatsApp's stickers with sound do.
    if m.video_attachment() {
        let target = m.clone();
        body = body.child(item(
            "Create sticker with sound",
            s.sticker_jobs == 0,
            false,
            move |s, _| {
                s.close_context_menu();
                s.create_sticker(&target, true);
            },
        ));
    }
    if m.chat == crate::stories::CHAT {
        if !m.from_me && m.deleted_at.is_none() {
            let (sender, id) = (m.sender.clone(), m.id.clone());
            body = body.child(item("Reply to status", true, false, move |s, tx| {
                s.close_context_menu();
                if s.story.is_none() {
                    s.open_quoted_status(&sender, &id);
                }
                tx.focus("status-reply-input", true);
            }));
        }
        return body;
    }
    let reply = m.clone();
    body = body.child(item(
        "Reply to message",
        m.actionable(),
        false,
        move |s, tx| {
            s.close_context_menu();
            s.close_viewer();
            s.reply = Some(reply.clone());
            s.defer_composer_focus(tx);
        },
    ));
    // Only your own text messages and captions, within WhatsApp's edit window.
    if m.edit_blocker(crate::model::now()).is_none() && s.forwarding.is_none() {
        let target = m.clone();
        body = body.child(item(
            "Edit message",
            s.snapshot.connection.phase == Phase::Connected
                && s.recording.is_none()
                && s.attachments.is_none(),
            false,
            move |s, tx| {
                s.close_context_menu();
                s.close_viewer();
                s.begin_edit(target.clone(), tx);
            },
        ));
    }
    let selected = s.forwarding.as_ref().is_some_and(|flow| {
        flow.selected
            .iter()
            .any(|selected| selected.id == m.id && selected.sender == m.sender)
    });
    let select = m.clone();
    body = body.child(item(
        if selected {
            "Deselect message"
        } else {
            "Select message"
        },
        m.forwardable() && s.forwarding.as_ref().is_none_or(|flow| !flow.sending),
        false,
        move |s, _| {
            s.close_context_menu();
            s.close_viewer();
            if s.forwarding.is_some() {
                s.toggle_selected(&select);
            } else {
                s.begin_selection(select.clone());
            }
        },
    ));
    let forward = m.clone();
    body = body.child(item(
        "Forward message",
        m.forwardable(),
        false,
        move |s, _| {
            s.close_context_menu();
            s.close_viewer();
            s.begin_selection(forward.clone());
        },
    ));
    if m.forwardable() && s.forwarding.is_none() {
        let target = m.clone();
        body = body.child(item("Delete message…", true, true, move |s, _| {
            s.close_context_menu();
            s.close_viewer();
            s.begin_message_deletion(target.clone());
        }));
    }
    body
}

pub(super) fn menu(s: &State) -> Vec<El> {
    const POINTER_ANCHOR: &str = "context-menu-pointer";
    let (body, point, anchor) = if let Some(open) = &s.context_menu {
        (
            match &open.target {
                Target::Chat(c) => chat_items(s, c),
                Target::Profile { jid, name } => profile_items(jid, name),
                Target::Message(m) => message_items(s, m),
            },
            Some(open.point),
            POINTER_ANCHOR.to_owned(),
        )
    } else if let Some((key, m)) = &s.media_menu {
        (message_items(s, m), None, format!("options-{key}"))
    } else {
        return Vec::new();
    };
    let mut layer = vec![
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut State| s.close_context_menu()),
    ];
    let (surface, placement, gap) = if let Some([x, y]) = point {
        layer.push(el().key(POINTER_ANCHOR).absolute(x, y).w(1.0).h(1.0));
        (
            glass(body).radius(14.0),
            rune_kit::Placement::BottomStart,
            0.0,
        )
    } else {
        (
            rune_kit::popover::raised(kit(), body, 12.0),
            rune_kit::Placement::BottomEnd,
            6.0,
        )
    };
    layer.push(
        rune_kit::popover::anchored(kit(), surface, &anchor, placement, gap)
            .key("context-menu")
            .role("menu"),
    );
    layer
}

pub(super) fn confirmation(s: &State) -> Option<El> {
    let chat = s.delete_chat.as_ref()?.clone();
    let heading = super::locale::format("Delete chat with {name}?", &[("name", chat.name.clone())]);
    let cancel = |s: &mut State| s.delete_chat = None;
    let explanation = super::locale::tr(
        "This removes the chat and its messages from Brazap and syncs the deletion to your linked devices. It does not delete messages for other participants.",
    );
    let card = col()
        .w_full()
        .max_w(super::locale::scale(460.0))
        .padding(24.0)
        .gap(18.0)
        .child(title(&heading, 19.0).wrap_anywhere())
        .child(label(explanation, 13.0, MUTED).wrap())
        .child(confirmation_actions(
            "Delete chat",
            false,
            cancel,
            move |s| {
                if s.attachments.is_some() || s.recording.is_some() {
                    s.error = Some(
                        "Finish or discard attachments and recordings before deleting a chat."
                            .into(),
                    );
                    return;
                }
                s.delete_chat = None;
                s.manage_chat(&chat.jid, Change::Delete);
            },
        ));
    Some(
        el().key("delete-chat-dialog")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(28.0)
            .center()
            .fill(Color::BLACK.alpha(0.68))
            .role("dialog")
            .label(heading)
            .modal(false, cancel)
            .child(dialog_card(card)),
    )
}

/// The profile picture as PNG bytes: the cached 512-point copy the profile view shows.
async fn profile_png(remote: &Remote, jid: String) -> anyhow::Result<Vec<u8>> {
    use anyhow::Context;
    remote
        .asset(crate::assets::AssetRequest::Profile { jid })
        .await?
        .context("This profile has no picture")
}

pub(super) async fn copy_profile(remote: &Remote, jid: String) -> anyhow::Result<ClipboardContent> {
    use anyhow::Context;
    let png = profile_png(remote, jid).await?;
    let image = ClipboardImage::from_png(png).context("Image is too large for the clipboard")?;
    Ok(ClipboardContent::default().with_image(image))
}

pub(super) async fn save_profile(
    remote: &Remote,
    jid: String,
    path: std::path::PathBuf,
) -> anyhow::Result<()> {
    let png = profile_png(remote, jid).await?;
    tokio::fs::write(path, png).await?;
    Ok(())
}

/// A new file for the clipboard. Files must outlive the copy, so they go in the cache.
async fn clipboard_file(config: &Config, extension: &str) -> anyhow::Result<std::path::PathBuf> {
    let dir = config.cache_dir().join("clipboard");
    tokio::fs::create_dir_all(&dir).await?;
    Ok(dir.join(format!("{}.{extension}", uuid::Uuid::new_v4())))
}

pub(super) async fn prepare_copy(
    remote: &Remote,
    config: &Config,
    message: Message,
) -> anyhow::Result<ClipboardContent> {
    use anyhow::Context;
    // GIFs and animated stickers are copied as GIF files, which keep their animation when
    // pasted; a still image loses it.
    if message.kind == "video" && message.gif {
        let file = clipboard_file(config, "gif").await?;
        if let Err(error) = remote.call("save_gif",json!({"chat":message.chat,"sender":message.sender,"id":message.id,"path":file.to_string_lossy()})).await {
            let _ = tokio::fs::remove_file(&file).await;
            return Err(error);
        }
        return Ok(ClipboardContent::default().with_files([file]));
    }
    if matches!(message.kind.as_str(), "image" | "sticker") {
        let file = tempfile::Builder::new()
            .prefix("brazap-copy-")
            .tempfile()?
            .into_temp_path();
        remote.call("save_attachment",json!({"chat":message.chat,"sender":message.sender,"id":message.id,"path":file.to_string_lossy()})).await?;
        let bytes = tokio::fs::read(&file).await?;
        if message.kind == "sticker" && crate::media_convert::animated_webp(&bytes) {
            let gif =
                tokio::task::spawn_blocking(move || crate::media_convert::webp_to_gif(&bytes))
                    .await??;
            let file = clipboard_file(config, "gif").await?;
            tokio::fs::write(&file, gif).await?;
            return Ok(ClipboardContent::default().with_files([file]));
        }
        tokio::task::spawn_blocking(move || {
            let image = image::load_from_memory(&bytes)?;
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png)?;
            let image = ClipboardImage::from_png(png.into_inner())
                .context("Image is too large for the clipboard")?;
            Ok(ClipboardContent::default().with_image(image))
        })
        .await?
    } else {
        // Clipboard file references must remain valid after the player or app closes.
        // Originals remain in SQLite; these are disposable clipboard exports.
        let dir = config.cache_dir().join("clipboard");
        tokio::fs::create_dir_all(&dir).await?;
        let extension = message
            .file_name
            .as_deref()
            .and_then(|name| std::path::Path::new(name).extension())
            .and_then(|ext| ext.to_str())
            .filter(|ext| ext.len() <= 16 && ext.chars().all(|c| c.is_ascii_alphanumeric()))
            .or_else(|| {
                message
                    .mime
                    .as_deref()
                    .and_then(mime_guess::get_mime_extensions_str)
                    .and_then(|extensions| extensions.first().copied())
            })
            .unwrap_or(match message.kind.as_str() {
                "video" => "mp4",
                "audio" => "ogg",
                _ => "bin",
            });
        let file = dir.join(format!("{}.{extension}", uuid::Uuid::new_v4()));
        if let Err(error)=remote.call("save_attachment",json!({"chat":message.chat,"sender":message.sender,"id":message.id,"path":file.to_string_lossy()})).await {
            let _=tokio::fs::remove_file(&file).await;return Err(error);
        }
        Ok(ClipboardContent::default().with_files([file]))
    }
}
