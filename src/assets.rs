use std::{
    io::Cursor,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Binary, Nullable, Text},
};
use image::GenericImageView;
use serde::{Deserialize, Serialize};
use whatsapp_rust::{ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType};

use whatsapp_rust::wacore_binary::JidExt;

use crate::{
    model::{Message, now},
    service::Service,
    storage::Archive,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssetRequest {
    Sticker {
        hash: String,
    },
    Avatar {
        jid: String,
        #[serde(default)]
        common_group: Option<String>,
    },
    Profile {
        jid: String,
    },
    Thumbnail {
        chat: String,
        sender: String,
        id: String,
    },
    Image {
        chat: String,
        sender: String,
        id: String,
    },
    LinkPreview {
        chat: String,
        sender: String,
        id: String,
    },
    /// A business catalog product's picture, by the product's id.
    Product {
        chat: String,
        id: String,
    },
}

impl AssetRequest {
    pub fn key(&self) -> String {
        match self {
            Self::Sticker { hash } => format!("sticker-v2:{hash}"),
            Self::Avatar { jid, .. } => format!("avatar:{jid}"),
            Self::Profile { jid } => format!("profile:{jid}"),
            Self::Thumbnail { chat, sender, id } => format!("thumb:{chat}:{sender}:{id}"),
            Self::Image { chat, sender, id } => format!("image:{chat}:{sender}:{id}"),
            // v2: earlier versions cached "no image" for previews with an uploaded image.
            Self::LinkPreview { chat, sender, id } => format!("link-v2:{chat}:{sender}:{id}"),
            Self::Product { chat, id } => format!("product:{chat}:{id}"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asset {
    pub mime: String,
    pub data: String,
}

impl Asset {
    pub fn bytes(self) -> Result<Vec<u8>> {
        Ok(STANDARD.decode(self.data)?)
    }
}

#[derive(QueryableByName)]
pub(crate) struct CachedAsset {
    #[diesel(sql_type=Text)]
    pub(crate) mime: String,
    #[diesel(sql_type=Nullable<Binary>)]
    pub(crate) data: Option<Vec<u8>>,
    #[diesel(sql_type=BigInt)]
    pub(crate) expires_at: i64,
}

impl Archive {
    pub(crate) async fn cached_asset(&self, key: String) -> Result<Option<CachedAsset>> {
        let account = self.account as i64;
        Ok(self
            .sql()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT mime,data,expires_at FROM brazap_assets WHERE account=? AND key=?",
                )
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(key)
                .get_result(conn)
                .optional()
                .map_err(|e| whatsapp_rust::store::error::StoreError::Database(Box::new(e)))
            })
            .await?)
    }

    pub(crate) async fn cache_asset(
        &self,
        key: String,
        mime: String,
        data: Option<Vec<u8>>,
        ttl: i64,
    ) -> Result<()> {
        let account = self.account as i64;
        let time = now();
        // updated_at is the photo version desktops key avatars by, so it rises only with new content.
        self.sql().run(move |conn| {
            diesel::sql_query("INSERT INTO brazap_assets(account,key,mime,data,updated_at,expires_at) VALUES(?,?,?,?,?,?) ON CONFLICT(account,key) DO UPDATE SET mime=excluded.mime,data=excluded.data,updated_at=CASE WHEN brazap_assets.data IS excluded.data AND brazap_assets.mime=excluded.mime THEN brazap_assets.updated_at ELSE MAX(brazap_assets.updated_at+1,excluded.updated_at) END,expires_at=excluded.expires_at")
                .bind::<BigInt,_>(account).bind::<Text,_>(key).bind::<Text,_>(mime).bind::<Nullable<Binary>,_>(data)
                .bind::<BigInt,_>(time).bind::<BigInt,_>(time.saturating_add(ttl)).execute(conn)
                .map_err(|e|whatsapp_rust::store::error::StoreError::Database(Box::new(e)))?;
            Ok(())
        }).await?;
        Ok(())
    }

    pub async fn invalidate_avatar(&self, jid: String) -> Result<()> {
        let account = self.account as i64;
        let aliases = self.chat_aliases(&jid).await?;
        self.sql().run(move |conn| {
            for jid in aliases {
            diesel::sql_query("UPDATE brazap_assets SET expires_at=0,updated_at=updated_at+1 WHERE account=? AND key IN (?,?)")
                .bind::<BigInt,_>(account).bind::<Text,_>(format!("avatar:{jid}")).bind::<Text,_>(format!("profile:{jid}")).execute(conn)
                .map_err(|e|whatsapp_rust::store::error::StoreError::Database(Box::new(e)))?;
            } Ok(())
        }).await?;
        Ok(())
    }
}

impl Service {
    pub async fn asset(self: &Arc<Self>, request: AssetRequest) -> Result<Option<Asset>> {
        if let AssetRequest::Avatar { jid, .. } = &request {
            self.archive.allow_chat(jid).await?;
            // An expired photo shows at once and is replaced when its refresh ends. An
            // invalidated one (expires_at=0) is known to be old, so it waits below.
            if let Some(cache) = self.archive.cached_asset(request.key()).await?
                && cache.expires_at > 0
                && let Some(bytes) = cache.data
            {
                if cache.expires_at <= now() && self.connected().await.is_ok() {
                    let service = self.clone();
                    tokio::spawn(async move { service.refresh_avatar(request).await });
                }
                return Ok(Some(Asset {
                    mime: cache.mime,
                    data: STANDARD.encode(bytes),
                }));
            }
        }
        self.load_asset(request).await
    }

    /// Replaces an expired avatar and waits for it, once per photo at a time.
    /// Announces a replaced photo, and returns whether it found a first one instead.
    async fn refresh_avatar(self: &Arc<Self>, request: AssetRequest) -> bool {
        let key = request.key();
        if !self
            .avatar_refreshes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return false;
        }
        let result = async {
            let _permit = self.avatar_slots.acquire().await?;
            let previous = self.archive.cached_asset(key.clone()).await?;
            let current = self.load_asset(request).await?;
            // Desktops may hold the old photo under the version they know, so they need
            // the new version to ask again.
            let Some(previous) = previous.and_then(|c| c.data) else {
                return Ok(current.is_some());
            };
            if current.is_none_or(|asset| asset.data != STANDARD.encode(previous)) {
                self.avatars_changed();
            }
            anyhow::Ok(false)
        }
        .await;
        self.avatar_refreshes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        result.unwrap_or_else(|error| {
            log::debug!("Avatar refresh: {error:#}");
            false
        })
    }

    /// Announces refreshed avatars at most once every two seconds, as each
    /// announcement makes every desktop read a new snapshot.
    fn avatars_changed(self: &Arc<Self>) {
        if self.avatar_notice.swap(true, Ordering::AcqRel) {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            service.avatar_notice.store(false, Ordering::Release);
            service.changed();
        });
    }

    /// The kept bytes of a picture, after the same lock and view-once checks as any request.
    async fn stored_picture(&self, chat: &str, sender: &str, id: &str) -> Result<Option<Vec<u8>>> {
        let raw = self
            .archive
            .raw_message(chat.into(), sender.into(), id.into())
            .await?;
        ensure!(
            !whatsapp_rust::prelude::MessageExt::is_view_once(&raw),
            crate::content::VIEW_ONCE_LOCKED
        );
        // Checks the sender's lock too when the picture is a status.
        self.archive
            .media(chat.into(), sender.into(), id.into())
            .await
    }

    /// Reads a cached asset, or fetches and stores it when it is missing or expired.
    async fn load_asset(&self, request: AssetRequest) -> Result<Option<Asset>> {
        let key = request.key();
        let mut cached = self.archive.cached_asset(key.clone()).await?;
        // Most photos open from the bytes already kept. Only these local reads share one
        // identity lookup: a chat locked during a download must not be shown.
        let mut stored = None;
        if let AssetRequest::Image { chat, sender, id } = &request
            && cached.as_ref().is_none_or(|c| c.expires_at <= now())
        {
            stored = self
                .archive
                .with_identities(self.stored_picture(chat, sender, id))
                .await??;
            if let Some(bytes) = &stored
                && let Some(photo) = viewer_original(bytes)
            {
                return Ok(Some(Asset {
                    mime: "image/jpeg".into(),
                    data: STANDARD.encode(photo),
                }));
            }
        }
        if let AssetRequest::Sticker { hash } = &request {
            self.archive.allow_sticker(hash).await?;
        }
        if let AssetRequest::Thumbnail { chat, sender, .. }
        | AssetRequest::Image { chat, sender, .. }
        | AssetRequest::LinkPreview { chat, sender, .. } = &request
            && chat == crate::stories::CHAT
        {
            self.archive.allow_chat(sender).await?;
        }
        let jid = match &request {
            AssetRequest::Avatar { jid, .. } | AssetRequest::Profile { jid } => Some(jid.as_str()),
            AssetRequest::Thumbnail { chat, .. }
            | AssetRequest::Image { chat, .. }
            | AssetRequest::LinkPreview { chat, .. }
            | AssetRequest::Product { chat, .. } => Some(chat.as_str()),
            AssetRequest::Sticker { .. } => None,
        };
        if let Some(jid) = jid {
            self.archive.allow_chat(jid).await?;
        }
        let animated_sticker = match &request {
            AssetRequest::Thumbnail { chat, sender, id }
            | AssetRequest::Image { chat, sender, id } => {
                let raw = self
                    .archive
                    .raw_message(chat.clone(), sender.clone(), id.clone())
                    .await?;
                // Not even the embedded preview of view-once media is shown.
                ensure!(
                    !whatsapp_rust::prelude::MessageExt::is_view_once(&raw),
                    crate::content::VIEW_ONCE_LOCKED
                );
                let base = crate::content::media_message(&raw);
                if let Some(sticker) = base.sticker_message.as_option() {
                    sticker.is_animated == Some(true)
                        || self
                            .archive
                            .media(chat.clone(), sender.clone(), id.clone())
                            .await?
                            .as_deref()
                            .is_some_and(animated_webp)
                } else {
                    false
                }
            }
            _ => false,
        };
        if cached.as_ref().is_none_or(|c| c.data.is_none()) {
            if let AssetRequest::Avatar { jid, .. } | AssetRequest::Profile { jid } = &request {
                let prefix = if matches!(&request, AssetRequest::Profile { .. }) {
                    "profile"
                } else {
                    "avatar"
                };
                for alias in self.archive.chat_aliases(jid).await? {
                    if alias == *jid {
                        continue;
                    }
                    let candidate = self
                        .archive
                        .cached_asset(format!("{prefix}:{alias}"))
                        .await?;
                    if candidate.as_ref().is_some_and(|c| c.data.is_some()) {
                        cached = candidate;
                        break;
                    }
                }
            }
        }
        if let Some(cache) = &cached
            && cache.expires_at > now()
            && (!animated_sticker || cache.mime == "image/webp")
            && (cache.data.is_some() || !matches!(&request, AssetRequest::Thumbnail { .. }))
        {
            return Ok(cache.data.as_ref().map(|bytes| Asset {
                mime: cache.mime.clone(),
                data: STANDARD.encode(bytes),
            }));
        }
        // Set when the result can still improve, so it must not be cached.
        let mut retry = false;
        let data = match &request {
            AssetRequest::LinkPreview { chat, sender, id } => {
                use whatsapp_rust::prelude::MessageExt;
                let raw = self
                    .archive
                    .raw_message(chat.clone(), sender.clone(), id.clone())
                    .await?;
                let link = raw.get_base_message().extended_text_message.as_option();
                let embedded = link
                    .and_then(|m| m.jpeg_thumbnail.clone())
                    .filter(|b| !b.is_empty());
                // Current WhatsApp clients upload the page image separately and often send no
                // embedded JPEG at all, so the uploaded image is the only picture available.
                let uploaded = match link.and_then(LinkThumbnail::new) {
                    Some(thumbnail) => match self.link_thumbnail(&thumbnail).await {
                        Ok(bytes) => resize_preview(bytes, 480).await.ok(),
                        Err(LinkThumbnailError::Expired) => None,
                        Err(LinkThumbnailError::Unavailable) => {
                            // Offline or a passing failure: show what is embedded without
                            // caching it, so the full image can replace it later.
                            retry = true;
                            None
                        }
                    },
                    None => None,
                };
                match uploaded {
                    Some(bytes) => Some(bytes),
                    None => match embedded {
                        Some(bytes) => Some(resize_preview(bytes, 480).await?),
                        None if retry => return Ok(None),
                        None => None,
                    },
                }
            }
            AssetRequest::Product { chat, id } => {
                let Some(url) = self.product_image(chat, id).await? else {
                    return Ok(None);
                };
                let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                    let agent: ureq::Agent = ureq::Agent::config_builder()
                        .timeout_global(Some(Duration::from_secs(10)))
                        .build()
                        .into();
                    Ok(agent
                        .get(&url)
                        .call()?
                        .body_mut()
                        .with_config()
                        .limit(4 * 1024 * 1024)
                        .read_to_vec()?)
                })
                .await?;
                match bytes {
                    Ok(bytes) => Some(resize_preview(bytes, 240).await?),
                    Err(error) => {
                        // Offline or a passing failure: ask again next time the profile opens.
                        log::debug!("Catalog picture unavailable: {error:#}");
                        return Ok(None);
                    }
                }
            }
            AssetRequest::Sticker { hash } => {
                let bytes = self.sticker_bytes(hash.clone()).await?;
                Some(if animated_webp(&bytes) {
                    bytes
                } else {
                    resize(bytes, 120).await?
                })
            }
            AssetRequest::Avatar { jid, .. } | AssetRequest::Profile { jid } => {
                let Ok(client) = self.connected().await else {
                    return Ok(cached.and_then(|c| {
                        c.data.map(|bytes| Asset {
                            mime: c.mime,
                            data: STANDARD.encode(bytes),
                        })
                    }));
                };
                let jid = jid.parse::<whatsapp_rust::Jid>()?;
                let common_group = match &request {
                    AssetRequest::Avatar {
                        common_group: Some(group),
                        ..
                    } => Some(group.parse::<whatsapp_rust::Jid>()?),
                    _ => None,
                };
                let full = matches!(&request, AssetRequest::Profile { .. });
                let urls: Vec<String> = if jid.is_newsletter() {
                    // A channel publishes its picture in its metadata as a media path;
                    // profile-picture lookups do not answer for channels.
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        client.newsletter().get_metadata(&jid),
                    )
                    .await
                    {
                        Ok(Ok(channel)) => {
                            let path = if full {
                                channel.picture_url.or(channel.preview_url)
                            } else {
                                channel.preview_url.or(channel.picture_url)
                            };
                            path.map(|path| {
                                if path.starts_with("https://") {
                                    vec![path]
                                } else {
                                    ["mmg.whatsapp.net", "pps.whatsapp.net"]
                                        .iter()
                                        .map(|host| format!("https://{host}{path}"))
                                        .collect()
                                }
                            })
                            .unwrap_or_default()
                        }
                        result => {
                            log::debug!("Channel picture unavailable: {result:?}");
                            let previous = cached.and_then(|cache| cache.data);
                            self.archive
                                .cache_asset(key, "image/png".into(), previous.clone(), 300)
                                .await?;
                            return Ok(previous.map(|bytes| Asset {
                                mime: "image/png".into(),
                                data: STANDARD.encode(bytes),
                            }));
                        }
                    }
                } else {
                    // A community, and its announcement group (which phones show with
                    // the community's picture), answer on the community route.
                    let community = if jid.is_group() {
                        match self.archive.group_hierarchy(jid.to_string()).await? {
                            Some((kind, _)) if kind == "community" => Some(jid.clone()),
                            Some((kind, parent)) if kind == "announcement" => parent.parse().ok(),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let picture_type = if full {
                        ProfilePictureType::Full
                    } else {
                        ProfilePictureType::Preview
                    };
                    let request_for = |target| {
                        ProfilePictureRequest::new(target, picture_type)
                            .common_gid(common_group.as_ref())
                            .timeout(Some(Duration::from_secs(8)))
                    };
                    let mut found = None;
                    if let Some(parent) = &community {
                        let outcome = client
                            .pictures()
                            .lookup(request_for(ProfilePictureTarget::Community(parent)))
                            .await;
                        if matches!(outcome, Ok(whatsapp_rust::ProfilePictureLookup::Found(_))) {
                            found = Some(outcome);
                        }
                    }
                    let lookup = match found {
                        Some(outcome) => outcome,
                        None => {
                            client
                                .pictures()
                                .lookup(request_for(if jid.is_group() {
                                    ProfilePictureTarget::Group(&jid)
                                } else {
                                    ProfilePictureTarget::Contact(&jid)
                                }))
                                .await
                        }
                    };
                    let picture = match lookup {
                        // A new pairing starts without the privacy tokens that authorize
                        // contact photos; they return with history sync. Keep the stored
                        // photo and ask again soon instead of caching "no photo" for a day.
                        Ok(whatsapp_rust::ProfilePictureLookup::NotAuthorized) => {
                            let previous = cached.and_then(|cache| cache.data);
                            self.archive
                                .cache_asset(key, "image/png".into(), previous.clone(), 3600)
                                .await?;
                            return Ok(previous.map(|bytes| Asset {
                                mime: "image/png".into(),
                                data: STANDARD.encode(bytes),
                            }));
                        }
                        Ok(outcome) => outcome.into_found(),
                        Err(error) => {
                            log::debug!("Avatar lookup unavailable: {error}");
                            let previous = cached.and_then(|cache| cache.data);
                            self.archive
                                .cache_asset(key, "image/png".into(), previous.clone(), 300)
                                .await?;
                            return Ok(previous.map(|bytes| Asset {
                                mime: "image/png".into(),
                                data: STANDARD.encode(bytes),
                            }));
                        }
                    };
                    picture.map(|p| vec![p.url]).unwrap_or_default()
                };
                if !urls.is_empty() {
                    let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                        let agent: ureq::Agent = ureq::Agent::config_builder()
                            .timeout_global(Some(Duration::from_secs(10)))
                            .build()
                            .into();
                        let mut last = None;
                        for url in &urls {
                            match agent.get(url).call() {
                                Ok(mut response) => {
                                    return Ok(response
                                        .body_mut()
                                        .with_config()
                                        .limit(2 * 1024 * 1024)
                                        .read_to_vec()?);
                                }
                                Err(error) => last = Some(error),
                            }
                        }
                        Err(last
                            .map(anyhow::Error::from)
                            .unwrap_or_else(|| anyhow::anyhow!("No picture address")))
                    })
                    .await?;
                    let bytes = match bytes {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            log::debug!("Avatar download unavailable: {error}");
                            let previous = cached.and_then(|c| c.data);
                            self.archive
                                .cache_asset(key, "image/png".into(), previous.clone(), 300)
                                .await?;
                            return Ok(previous.map(|bytes| Asset {
                                mime: "image/png".into(),
                                data: STANDARD.encode(bytes),
                            }));
                        }
                    };
                    Some(resize(bytes, if full { 512 } else { 96 }).await?)
                } else {
                    None
                }
            }
            AssetRequest::Thumbnail { chat, sender, id } => {
                let proto = self
                    .archive
                    .raw_message(chat.clone(), sender.clone(), id.clone())
                    .await?;
                let base = crate::content::media_message(&proto);
                // An MP4 remains a video after download; its embedded JPEG is the poster.
                // Never feed the cached movie bytes into the image decoder.
                if let Some(video) = base.video_message.as_option() {
                    match video.jpeg_thumbnail.as_ref().filter(|b| !b.is_empty()) {
                        Some(bytes) => Some(resize_preview(bytes.clone(), 360).await?),
                        None => {
                            #[cfg(feature = "desktop")]
                            if let Some(bytes) = self
                                .archive
                                .media(chat.clone(), sender.clone(), id.clone())
                                .await?
                            {
                                crate::playback::poster(bytes).await?
                            } else {
                                return Ok(None);
                            }
                            #[cfg(not(feature = "desktop"))]
                            return Ok(None);
                        }
                    }
                } else if let Some(bytes) = self
                    .archive
                    .media(chat.clone(), sender.clone(), id.clone())
                    .await?
                {
                    Some(if animated_webp(&bytes) {
                        bytes
                    } else {
                        resize_preview(bytes, 360).await?
                    })
                } else {
                    let thumbnail = base
                        .image_message
                        .as_option()
                        .and_then(|m| m.jpeg_thumbnail.clone())
                        .or_else(|| {
                            base.video_message
                                .as_option()
                                .and_then(|m| m.jpeg_thumbnail.clone())
                        })
                        .or_else(|| {
                            base.sticker_message
                                .as_option()
                                .and_then(|m| m.png_thumbnail.clone())
                        });
                    let mut thumbnail = thumbnail.filter(|b| !b.is_empty());
                    if !animated_sticker && let Some(bytes) = thumbnail.take() {
                        Some(resize_preview(bytes, 360).await?)
                    } else if let Some(bytes) = self
                        .media_for_preview(chat, sender, id, proto.clone(), &base)
                        .await
                    {
                        Some(if animated_webp(&bytes) {
                            bytes
                        } else {
                            resize_preview(bytes, 360).await?
                        })
                    } else if let Some(bytes) = thumbnail {
                        retry = true;
                        Some(resize_preview(bytes, 360).await?)
                    } else {
                        return Ok(None);
                    }
                }
            }
            AssetRequest::Image { chat, sender, id } => {
                let bytes = if let Some(bytes) = stored {
                    bytes
                } else {
                    let proto = self
                        .archive
                        .raw_message(chat.clone(), sender.clone(), id.clone())
                        .await?;
                    let message = Message {
                        id: id.clone(),
                        chat: chat.clone(),
                        sender: sender.clone(),
                        from_me: sender == "self",
                        timestamp: 0,
                        text: String::new(),
                        kind: "image".into(),
                        file_name: None,
                        mime: None,
                        status: String::new(),
                        has_media: false,
                        ..Default::default()
                    };
                    self.download_media(&message, proto).await?
                };
                if animated_sticker && animated_webp(&bytes) {
                    Some(bytes)
                } else if let Some(photo) = viewer_original(&bytes) {
                    // The media archive already holds this photo; keep no second copy.
                    return Ok(Some(Asset {
                        mime: "image/jpeg".into(),
                        data: STANDARD.encode(photo),
                    }));
                } else {
                    Some(viewer_copy(bytes).await?)
                }
            }
        };
        let ttl = if matches!(
            request,
            AssetRequest::Avatar { .. }
                | AssetRequest::Profile { .. }
                | AssetRequest::Product { .. }
        ) {
            24 * 3600
        } else {
            365 * 24 * 3600
        };
        let mime = if data.as_deref().is_some_and(animated_webp) {
            "image/webp"
        } else if data
            .as_deref()
            .is_some_and(|b| b.starts_with(b"\xff\xd8\xff"))
        {
            "image/jpeg"
        } else {
            "image/png"
        };
        // Original animated bytes already live in the media/sticker archive.
        // Do not duplicate the entire animation in the thumbnail cache.
        if mime != "image/webp" && !retry {
            self.archive
                .cache_asset(key, mime.into(), data.clone(), ttl)
                .await?;
        }
        Ok(data.map(|bytes| Asset {
            mime: mime.into(),
            data: STANDARD.encode(bytes),
        }))
    }
}

impl Service {
    /// The sender included no preview image, so one has to come from the media itself. Fetches
    /// it unless it is large; a preview is not worth a long download. `None` when unavailable.
    async fn media_for_preview(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
        proto: whatsapp_rust::prelude::wa::Message,
        base: &whatsapp_rust::prelude::wa::Message,
    ) -> Option<Vec<u8>> {
        let (kind, length) = if let Some(m) = base.image_message.as_option() {
            ("image", m.file_length)
        } else if base.sticker_message.is_set() {
            ("sticker", None)
        } else {
            return None;
        };
        let limit: u64 = 24 * 1024 * 1024;
        if length.is_some_and(|length| length > limit) {
            return None;
        }
        let message = Message {
            id: id.into(),
            chat: chat.into(),
            sender: sender.into(),
            from_me: sender == "self",
            kind: kind.into(),
            ..Default::default()
        };
        if self.media_retry_waits(&message).await {
            return None;
        }
        match self.download_media(&message, proto).await {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                log::debug!("Could not fetch media for its preview: {error:#}");
                None
            }
        }
    }
}

/// The page image a sender uploads beside a link preview (`thumbnail-link` media).
struct LinkThumbnail {
    path: String,
    key: Vec<u8>,
    sha256: Vec<u8>,
    enc_sha256: Vec<u8>,
}

impl LinkThumbnail {
    fn new(link: &whatsapp_rust::prelude::wa::message::ExtendedTextMessage) -> Option<Self> {
        let field = |value: &Option<Vec<u8>>| value.clone().filter(|b| b.len() == 32);
        Some(Self {
            path: link
                .thumbnail_direct_path
                .clone()
                .filter(|p| !p.is_empty())?,
            key: field(&link.media_key)?,
            sha256: field(&link.thumbnail_sha256)?,
            enc_sha256: field(&link.thumbnail_enc_sha256)?,
        })
    }
}

impl whatsapp_rust::download::Downloadable for LinkThumbnail {
    fn direct_path(&self) -> Option<&str> {
        Some(&self.path)
    }
    fn media_key(&self) -> Option<&[u8]> {
        Some(&self.key)
    }
    fn file_enc_sha256(&self) -> Option<&[u8]> {
        Some(&self.enc_sha256)
    }
    fn file_sha256(&self) -> Option<&[u8]> {
        Some(&self.sha256)
    }
    fn file_length(&self) -> Option<u64> {
        None
    }
    fn app_info(&self) -> whatsapp_rust::download::MediaType {
        whatsapp_rust::download::MediaType::LinkThumbnail
    }
}

enum LinkThumbnailError {
    /// WhatsApp no longer serves this upload; only the embedded image remains.
    Expired,
    /// Not connected, or the download failed for a reason that may pass.
    Unavailable,
}

impl Service {
    async fn link_thumbnail(
        &self,
        thumbnail: &LinkThumbnail,
    ) -> Result<Vec<u8>, LinkThumbnailError> {
        use whatsapp_rust::download::{ClientDownloadError, DownloadLimits};
        let client = self
            .connected()
            .await
            .map_err(|_| LinkThumbnailError::Unavailable)?;
        // Page images are small JPEGs; anything larger is not a preview.
        let limits = DownloadLimits::new(4 * 1024 * 1024, 4 * 1024 * 1024);
        client.download(thumbnail, limits).await.map_err(|error| {
            log::debug!("Link preview image unavailable: {error}");
            match error {
                ClientDownloadError::ReferenceRejected(_) => LinkThumbnailError::Expired,
                _ => LinkThumbnailError::Unavailable,
            }
        })
    }
}

pub(crate) fn animated_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 30
        && &bytes[..4] == b"RIFF"
        && &bytes[8..12] == b"WEBP"
        && &bytes[12..16] == b"VP8X"
        && bytes[20] & 2 != 0
}

/// How a JPEG file starts.
const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
/// The longest side of a picture sent to the viewer.
const VIEWER_SIDE: u32 = 1800;
/// Larger files, such as photos padded with metadata or an attached clip, are encoded again.
const VIEWER_ORIGINAL_LIMIT: usize = 4 * 1024 * 1024;

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits
}

/// A JPEG the viewer can show with its picture data as received, or `None` when it must be encoded
/// again. Reads only the header. Rune applies EXIF rotations and color profiles, which thumbnails
/// ignore, so rotated photos are left out and profiles are removed: a photo must not turn or change
/// color when it opens.
fn viewer_original(bytes: &[u8]) -> Option<Vec<u8>> {
    use image::{ImageDecoder, codecs::jpeg::JpegDecoder, metadata::Orientation};
    if bytes.len() > VIEWER_ORIGINAL_LIMIT || !bytes.starts_with(JPEG) {
        return None;
    }
    let photo = without_color_profile(bytes);
    let mut decoder = JpegDecoder::new(Cursor::new(&photo)).ok()?;
    let (width, height) = decoder.dimensions();
    let fits = (1..=VIEWER_SIDE).contains(&width) && (1..=VIEWER_SIDE).contains(&height);
    (fits
        && decoder.icc_profile().ok()?.is_none()
        && decoder.orientation().ok()? == Orientation::NoTransforms)
        .then_some(photo)
}

/// Copies a JPEG without the color profile segments of its header.
fn without_color_profile(jpeg: &[u8]) -> Vec<u8> {
    const START_OF_SCAN: u8 = 0xda;
    const APP2: u8 = 0xe2;
    let mut output = Vec::with_capacity(jpeg.len());
    let (start, mut rest) = jpeg.split_at(2);
    output.extend_from_slice(start);
    while let [0xff, marker, high, low, ..] = *rest
        && marker != START_OF_SCAN
        && let Some((segment, after)) =
            rest.split_at_checked(2 + usize::from(u16::from_be_bytes([high, low])))
    {
        if marker != APP2
            || !segment
                .get(4..)
                .is_some_and(|data| data.starts_with(b"ICC_PROFILE\0"))
        {
            output.extend_from_slice(segment);
        }
        rest = after;
    }
    output.extend_from_slice(rest);
    output
}

fn decode(bytes: Vec<u8>) -> Result<image::DynamicImage> {
    ensure!(
        bytes.len() <= 64 * 1024 * 1024,
        "Image is too large to preview"
    );
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(image_limits());
    reader.decode().context("Unsupported image format")
}

/// A picture for the viewer, never enlarged. Photos stay JPEG; anything else keeps every pixel.
async fn viewer_copy(bytes: Vec<u8>) -> Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        procwatch::alloc::tag_thread("image transforms");
        let photo = bytes.starts_with(JPEG);
        let mut image = decode(bytes)?;
        if image.width().max(image.height()) > VIEWER_SIDE {
            image = image.thumbnail(VIEWER_SIDE, VIEWER_SIDE);
        }
        let mut output = Cursor::new(Vec::new());
        if photo {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 90)
                .encode_image(&image.into_rgb8())?;
        } else {
            image.write_to(&mut output, image::ImageFormat::Png)?;
        }
        Ok(output.into_inner())
    })
    .await?
}

async fn resize(bytes: Vec<u8>, side: u32) -> Result<Vec<u8>> {
    resize_as(bytes, side, false).await
}

/// Like `resize`, but as JPEG when nothing is transparent: photos are far smaller than as PNG.
async fn resize_preview(bytes: Vec<u8>, side: u32) -> Result<Vec<u8>> {
    resize_as(bytes, side, true).await
}

async fn resize_as(bytes: Vec<u8>, side: u32, jpeg: bool) -> Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        procwatch::alloc::tag_thread("image transforms");
        let image = decode(bytes)?.thumbnail(side, side);
        let mut output = Cursor::new(Vec::new());
        // Many opaque images still carry an alpha channel, so look at the pixels.
        if jpeg && image.pixels().all(|(_, _, pixel)| pixel.0[3] == u8::MAX) {
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 85);
            image.to_rgb8().write_with_encoder(encoder)?;
        } else {
            image.write_to(&mut output, image::ImageFormat::Png)?;
        }
        Ok(output.into_inner())
    })
    .await?
}

#[derive(QueryableByName)]
struct AvatarTarget {
    #[diesel(sql_type=Text)]
    jid: String,
    #[diesel(sql_type=Nullable<Text>)]
    common_group: Option<String>,
}
impl Service {
    /// Gradually looks up avatars that are missing or invalidated, and people whose "no
    /// photo" entry expired. An expired photo waits for `asset` to show and refresh it.
    /// Decoded UI images stay lazy.
    pub(crate) async fn warm_avatars(self: std::sync::Arc<Self>) -> Result<()> {
        use std::sync::atomic::AtomicBool;
        struct Guard<'a>(&'a AtomicBool);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Relaxed);
            }
        }
        // The target query groups every archived group message by sender. Once a
        // pass has finished, later reconnects in this process skip it: rows on
        // screen still request their avatars as they show.
        static WARMED: AtomicBool = AtomicBool::new(false);
        if WARMED.load(Ordering::Relaxed) || self.avatar_warming.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        let _guard = Guard(&self.avatar_warming);
        let account = self.archive.account as i64;
        let targets = self
            .archive
            .sql()
            .read(move |conn| {
                diesel::sql_query(include_str!("../queries/avatar_targets.sql"))
                    .bind::<BigInt, _>(account)
                    .bind::<BigInt, _>(now())
                    .load::<AvatarTarget>(conn)
                    .map_err(crate::storage::db_error)
            })
            .await?;
        let mut found = false;
        for target in targets {
            if self.connected().await.is_err() {
                return Ok(());
            }
            found |= self
                .refresh_avatar(AssetRequest::Avatar {
                    jid: target.jid,
                    common_group: target.common_group,
                })
                .await;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        WARMED.store(true, Ordering::Relaxed);
        if found {
            self.avatars_changed();
        }
        Ok(())
    }
}
