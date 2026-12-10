use crate::{
    model::Message,
    service::Service,
    storage::{Archive, db_error},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Binary, Nullable, Text},
};
use serde::{Deserialize, Serialize};
use whatsapp_rust::{
    prelude::wa,
    waproto::buffa::{Message as ProtoMessage, MessageField},
    waproto::whatsapp::__buffa::oneof::message::sticker_message::Audio,
};

pub(crate) mod sound_metadata;

pub(crate) const STATIC_STICKER_LIMIT: usize = 100 * 1024;
pub(crate) const ANIMATED_STICKER_LIMIT: usize = 500 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, QueryableByName)]
pub struct Sticker {
    #[serde(skip)]
    #[diesel(sql_type=Text)]
    chat: String,
    #[diesel(sql_type=Text)]
    pub hash: String,
    #[diesel(sql_type=Text)]
    pub label: String,
    #[diesel(sql_type=Text)]
    pub emojis: String,
    #[diesel(sql_type=BigInt)]
    pub favorite: i64,
    #[diesel(sql_type=BigInt)]
    pub recent_at: i64,
}
#[derive(QueryableByName)]
struct Stored {
    #[diesel(sql_type=Binary)]
    encoded: Vec<u8>,
    #[diesel(sql_type=Nullable<Binary>)]
    data: Option<Vec<u8>>,
    #[diesel(sql_type=BigInt)]
    from_me: i64,
    #[diesel(sql_type=Text)]
    chat: String,
    #[diesel(sql_type=Text)]
    sender: String,
    #[diesel(sql_type=Text)]
    id: String,
    #[diesel(sql_type=BigInt)]
    favorite: i64,
    #[diesel(sql_type=BigInt)]
    sync_generation: i64,
}
#[derive(QueryableByName)]
struct StickerHash {
    #[diesel(sql_type=Text)]
    hash: String,
}
#[derive(QueryableByName)]
struct RowKey {
    #[diesel(sql_type=BigInt)]
    cursor: i64,
}

#[derive(QueryableByName)]
struct Source {
    #[diesel(sql_type=Binary)]
    encoded: Vec<u8>,
    #[diesel(sql_type=Text)]
    payload: String,
}

pub(crate) fn index(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    message: &Message,
    encoded: &[u8],
) -> diesel::QueryResult<()> {
    if message.kind != "sticker" {
        return Ok(());
    }
    let Ok(proto) = wa::Message::decode_from_slice(encoded) else {
        return Ok(());
    };
    let base = crate::content::media_message(&proto);
    let Some(sticker) = base.sticker_message.as_option() else {
        return Ok(());
    };
    let Some(hash) = sticker
        .file_sha256
        .as_ref()
        .map(|hash| STANDARD.encode(hash))
    else {
        return Ok(());
    };
    let encoded = base.encode_to_vec();
    diesel::sql_query("INSERT INTO brazap_stickers(account,hash,encoded,label,emojis,recent_at,updated_at,from_me,chat,sender,id) VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(account,hash) DO UPDATE SET encoded=CASE WHEN excluded.updated_at>=brazap_stickers.updated_at THEN excluded.encoded ELSE brazap_stickers.encoded END, label=CASE WHEN excluded.label!='' THEN excluded.label ELSE brazap_stickers.label END,emojis=CASE WHEN excluded.emojis!='' THEN excluded.emojis ELSE brazap_stickers.emojis END,recent_at=MAX(brazap_stickers.recent_at,excluded.recent_at),updated_at=MAX(brazap_stickers.updated_at,excluded.updated_at),from_me=excluded.from_me,chat=excluded.chat,sender=excluded.sender,id=excluded.id")
        .bind::<BigInt,_>(account).bind::<Text,_>(hash).bind::<Binary,_>(&encoded)
        .bind::<Text,_>(sticker.accessibility_label.as_deref().unwrap_or("")).bind::<Text,_>(sticker.emojis.as_deref().unwrap_or(""))
        .bind::<BigInt,_>(if message.from_me {message.timestamp} else {0}).bind::<BigInt,_>(message.timestamp).bind::<BigInt,_>(i64::from(message.from_me))
        .bind::<Text,_>(&message.chat).bind::<Text,_>(&message.sender).bind::<Text,_>(&message.id).execute(conn)?;
    Ok(())
}

impl Archive {
    pub(crate) async fn index_saved_stickers(&self) -> Result<()> {
        if self
            .preference("stickers_indexed_v1".into())
            .await?
            .is_some()
        {
            return Ok(());
        }
        let account = self.account as i64;
        self.sql().run(move |conn| {
            // Order only the row ids, then read the protobufs a page at a time,
            // so neither SQLite's sorter nor this Vec holds every sticker body.
            let keys: Vec<RowKey> = diesel::sql_query("SELECT rowid AS cursor FROM brazap_messages WHERE account=? AND json_extract(payload,'$.kind')='sticker' ORDER BY timestamp,rowid")
                .bind::<BigInt,_>(account).load(conn).map_err(db_error)?;
            conn.transaction::<_,diesel::result::Error,_>(|conn| {
                for page in keys.chunks(128) {
                    let ids = serde_json::to_string(&page.iter().map(|key| key.cursor).collect::<Vec<_>>())
                        .map_err(|e| diesel::result::Error::SerializationError(Box::new(e)))?;
                    let rows: Vec<Source> = diesel::sql_query("SELECT m.encoded,m.payload FROM json_each(?) j JOIN brazap_messages m ON m.rowid=j.value ORDER BY j.key")
                        .bind::<Text,_>(ids).load(conn)?;
                    for row in rows {
                        let message: Message = serde_json::from_str(&row.payload).map_err(|e|diesel::result::Error::DeserializationError(Box::new(e)))?;
                        index(conn,account,&message,&row.encoded)?;
                    }
                }
                Ok(())
            }).map_err(db_error)
        }).await?;
        self.set_preference("stickers_indexed_v1".into(), "1".into())
            .await
    }

    pub(crate) async fn favorite_sticker(
        &self,
        event: &whatsapp_rust::types::events::FavoriteStickerUpdate,
    ) -> Result<()> {
        let action = &event.action;
        let has_media = i64::from(
            action.media_key.as_ref().is_some_and(|key| !key.is_empty())
                && (action.direct_path.is_some() || action.url.is_some()),
        );
        let mut sticker = wa::message::StickerMessage::default();
        sticker.file_sha256 = Some(STANDARD.decode(&event.filehash)?);
        sticker.file_enc_sha256 = action.file_enc_sha256.clone();
        sticker.media_key = action.media_key.clone();
        sticker.direct_path = action.direct_path.clone();
        sticker.url = action.url.clone();
        sticker.mimetype = action.mimetype.clone();
        sticker.file_length = action.file_length;
        sticker.width = action.width;
        sticker.height = action.height;
        let audio = action.audio.as_option().and_then(sticker_audio_descriptor);
        let has_audio = i64::from(audio.is_some());
        sticker.audio = audio.map(|audio| Audio::AudioMessage(Box::new(audio)));
        let mut proto = wa::Message::default();
        proto.sticker_message = MessageField::some(sticker);
        let (account, hash, encoded, favorite, at) = (
            self.account as i64,
            event.filehash.clone(),
            proto.encode_to_vec(),
            i64::from(action.is_favorite == Some(true)),
            event.timestamp.timestamp(),
        );
        self.sql().run(move |conn| {
            conn.transaction::<_, diesel::result::Error, _>(|conn| {
                let applied = diesel::sql_query("INSERT INTO brazap_stickers(account,hash,encoded,favorite,updated_at) VALUES(?,?,?,?,?)
                ON CONFLICT(account,hash) DO UPDATE SET favorite=excluded.favorite,
                encoded=CASE WHEN ?=1 AND (brazap_stickers.data IS NULL OR ?=1) THEN excluded.encoded ELSE brazap_stickers.encoded END,
                updated_at=excluded.updated_at
                WHERE excluded.updated_at>=brazap_stickers.updated_at AND NOT EXISTS(
                    SELECT 1 FROM brazap_sticker_pending_sync p WHERE p.account=excluded.account AND p.hash=excluded.hash)")
                    .bind::<BigInt,_>(account).bind::<Text,_>(&hash).bind::<Binary,_>(encoded).bind::<BigInt,_>(favorite).bind::<BigInt,_>(at).bind::<BigInt,_>(has_media).bind::<BigInt,_>(has_audio).execute(conn)?;
                if favorite != 0 && applied != 0 {
                    diesel::sql_query("DELETE FROM brazap_hidden_stickers WHERE account=? AND hash=? AND removed_at<?")
                        .bind::<BigInt,_>(account).bind::<Text,_>(&hash).bind::<BigInt,_>(at).execute(conn)?;
                }
                Ok(())
            }).map_err(db_error)
        }).await?;
        Ok(())
    }

    async fn stored_sticker(&self, hash: String) -> Result<Stored> {
        let account = self.account as i64;
        Ok(self.sql().read(move|conn|diesel::sql_query("SELECT s.encoded,s.data,s.from_me,s.chat,s.sender,s.id,s.favorite,COALESCE(p.generation,0) AS sync_generation FROM brazap_stickers s LEFT JOIN brazap_sticker_pending_sync p USING(account,hash) WHERE s.account=? AND s.hash=?")
            .bind::<BigInt,_>(account).bind::<Text,_>(hash).get_result(conn).map_err(db_error)).await?)
    }

    async fn pending_sticker_hashes(&self) -> Result<Vec<StickerHash>> {
        let account = self.account as i64;
        Ok(self
            .sql()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT hash FROM brazap_sticker_pending_sync WHERE account=? ORDER BY rowid",
                )
                .bind::<BigInt, _>(account)
                .load(conn)
                .map_err(db_error)
            })
            .await?)
    }

    pub(crate) async fn clear_sticker_sync(&self) -> Result<()> {
        let account = self.account as i64;
        self.sql()
            .run(move |conn| {
                diesel::sql_query("DELETE FROM brazap_sticker_pending_sync WHERE account=?")
                    .bind::<BigInt, _>(account)
                    .execute(conn)
                    .map_err(db_error)
            })
            .await?;
        Ok(())
    }

    pub(crate) async fn allow_sticker(&self, hash: &str) -> Result<()> {
        #[derive(QueryableByName)]
        struct SourceChat {
            #[diesel(sql_type=Text)]
            chat: String,
        }
        let (account, hash) = (self.account as i64, hash.to_owned());
        let source: SourceChat = self
            .sql()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT CASE WHEN chat='status@broadcast' THEN sender ELSE chat END AS chat
                FROM brazap_stickers WHERE account=? AND hash=?",
                )
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(hash)
                .get_result(conn)
                .map_err(db_error)
            })
            .await?;
        self.allow_chat(&source.chat).await
    }
}

impl Service {
    async fn sync_sticker_lists(&self) -> Result<()> {
        if self.config.demo {
            return Ok(());
        }
        let client = self.connected().await?;
        let report = client
            .resync_app_state(
                [whatsapp_rust::wacore::appstate::patch_decode::WAPatchName::RegularLow],
                whatsapp_rust::AppStateResyncMode::Snapshot,
            )
            .await?;
        ensure!(
            report.all_synced(),
            "WhatsApp could not finish syncing stickers"
        );
        Ok(())
    }

    pub async fn sticker_catalog(&self, sync: bool) -> Result<Vec<Sticker>> {
        self.archive.index_saved_stickers().await?;
        // Stickers already saved stay usable when WhatsApp cannot sync them right now (offline,
        // or an app-state collection whose snapshot no longer verifies).
        if sync {
            match self.sync_sticker_lists().await {
                Ok(()) => self.flush_sticker_sync().await,
                Err(error) => log::warn!("Stickers not synced with WhatsApp: {error:#}"),
            }
        }
        let account = self.archive.account as i64;
        let identities = self.archive.identities().await?;
        let stickers:Vec<Sticker>=self.archive.sql().read(move|conn|diesel::sql_query("SELECT CASE WHEN chat='status@broadcast' THEN sender ELSE chat END AS chat,hash,label,emojis,favorite,recent_at FROM brazap_stickers s WHERE account=?
            AND NOT EXISTS(SELECT 1 FROM brazap_hidden_stickers h WHERE h.account=s.account AND h.hash=s.hash)
            ORDER BY MAX(recent_at,updated_at) DESC LIMIT 2000")
            .bind::<BigInt,_>(account).load(conn).map_err(db_error)).await?;
        Ok(stickers
            .into_iter()
            .filter(|sticker| !identities.is_locked(&sticker.chat))
            .collect())
    }

    pub(crate) async fn sticker_bytes(&self, hash: String) -> Result<Vec<u8>> {
        let stored = self.archive.stored_sticker(hash.clone()).await?;
        self.archive.allow_chat(&stored.chat).await?;
        if stored.chat == crate::stories::CHAT {
            self.archive.allow_chat(&stored.sender).await?;
        }
        if let Some(data) = stored.data {
            return Ok(data);
        }
        // History/demo stickers may already be in the message media archive
        // before the catalog has its own cached copy. This also works offline.
        if !stored.chat.is_empty()
            && let Some(data) = self
                .archive
                .media(
                    stored.chat.clone(),
                    stored.sender.clone(),
                    stored.id.clone(),
                )
                .await?
        {
            return Ok(data);
        }
        let proto = wa::Message::decode_from_slice(&stored.encoded)?;
        let sticker = proto
            .sticker_message
            .as_option()
            .context("Sticker is unavailable")?;
        let client = self.connected().await?;
        let bytes = if !stored.chat.is_empty() {
            let message = Message {
                chat: stored.chat,
                sender: stored.sender,
                id: stored.id,
                kind: "sticker".into(),
                from_me: stored.from_me != 0,
                ..Default::default()
            };
            self.download_media(&message, proto).await?
        } else {
            client.download(sticker,whatsapp_rust::download::DownloadLimits::new(16*1024*1024,8*1024*1024)).await
                .context("This saved sticker is unavailable. Open it on your phone, then sync stickers again.")?
        };
        let (account, data) = (self.archive.account as i64, bytes.clone());
        self.archive
            .sql()
            .run(move |conn| {
                diesel::sql_query("UPDATE brazap_stickers SET data=? WHERE account=? AND hash=?")
                    .bind::<Binary, _>(data)
                    .bind::<BigInt, _>(account)
                    .bind::<Text, _>(hash)
                    .execute(conn)
                    .map_err(db_error)?;
                Ok(())
            })
            .await?;
        Ok(bytes)
    }

    /// Sends a sticker; `id`, when given, is the id the interface already shows it with, and
    /// `reply` the message it answers.
    pub async fn send_sticker(
        &self,
        chat: String,
        hash: String,
        id: Option<String>,
        reply: Option<crate::model::MessageCursor>,
    ) -> Result<Message> {
        self.archive.allow_chat(&chat).await?;
        let id = id.map(crate::outbox::checked_id).transpose()?;
        let mut bytes = self.sticker_bytes(hash.clone()).await?;
        let stored = self.archive.stored_sticker(hash.clone()).await?;
        let sound = self.archive.sticker_sound(hash).await?;
        let mut proto = wa::Message::decode_from_slice(&stored.encoded)?;
        // The saved sticker's context belongs to the message it came in; a reply gets its own.
        let sticker = proto
            .sticker_message
            .as_option_mut()
            .context("Sticker is unavailable")?;
        sticker.context_info = MessageField::default();
        // Recents use the sticker's send time in milliseconds, separate from its upload time.
        sticker.sticker_sent_ts = Some(chrono::Utc::now().timestamp_millis());
        // App-state favorites don't carry isAnimated; restore it when sending
        // the cached WebP, without treating Lottie files as still pictures.
        if bytes.get(8..12) == Some(b"WEBP") {
            sticker.is_animated = Some(crate::assets::animated_webp(&bytes));
        }
        if let Some((audio, _)) = &sound
            && sound_metadata::upgrade_legacy(&mut bytes, audio)?
        {
            use sha2::{Digest, Sha256};
            let limit = if crate::assets::animated_webp(&bytes) {
                ANIMATED_STICKER_LIMIT
            } else {
                STATIC_STICKER_LIMIT
            };
            ensure!(
                bytes.len() <= limit,
                "Recreate this sticker from the original video to keep its sound."
            );
            // These media credentials referred to the old bytes. The new send
            // gets a new hash and upload without editing anything in history.
            sticker.file_sha256 = Some(Sha256::digest(&bytes).to_vec());
            sticker.file_length = Some(bytes.len() as u64);
            sticker.url = None;
            sticker.direct_path = None;
            sticker.media_key = None;
            sticker.media_key_timestamp = None;
            sticker.file_enc_sha256 = None;
        }
        if let Some(target) = &reply {
            let quote = self.quote_context(&chat, target).await?;
            crate::content::quote_into(&mut proto, &quote);
        }
        if self.config.demo {
            return self.demo_send_as(chat, proto, Some(bytes), id, None).await;
        }
        let client = self.connected().await?;
        // The sticker shows as sending in the chat at once; its upload follows.
        let staged = self
            .stage_outgoing(
                &client,
                &chat.parse()?,
                &proto,
                Some(bytes.clone()),
                id,
                None,
            )
            .await?;
        match Self::upload_sticker(&client, bytes, proto, sound).await {
            Ok(proto) => self.send_staged(client, staged, proto).await,
            Err(error) => {
                self.fail_staged(&staged).await?;
                Err(error)
            }
        }
    }

    /// Uploads a sticker (and its sound, if it has one) and points its message at the upload.
    async fn upload_sticker(
        client: &whatsapp_rust::Client,
        bytes: Vec<u8>,
        mut proto: wa::Message,
        sound: Option<(Vec<u8>, u32)>,
    ) -> Result<wa::Message> {
        let sticker = proto
            .sticker_message
            .as_option_mut()
            .context("Sticker is unavailable")?;
        upload_sticker_image(client, sticker, bytes).await?;
        if let Some((audio, seconds)) = sound {
            sticker.audio = Some(upload_sticker_sound(client, audio, seconds).await?);
        }
        if sticker.audio.is_none() {
            return Ok(proto);
        }
        // This also applies to received stickers, whose audio is already
        // represented by a media reference even without a local sound row.
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(proto);
        let mut message = wa::Message::default();
        message.audio_sticker_message = MessageField::some(wrapper);
        Ok(message)
    }
}

async fn upload_sticker_sound(
    client: &whatsapp_rust::Client,
    bytes: Vec<u8>,
    seconds: u32,
) -> Result<Audio> {
    use whatsapp_rust::media;
    let uploaded = client
        .upload(
            bytes,
            whatsapp_rust::download::MediaType::Audio,
            Default::default(),
        )
        .await?;
    let descriptor = media::audio_message(
        uploaded,
        media::AudioOptions::default()
            .with_mimetype("audio/ogg; codecs=opus")
            .with_duration_seconds(seconds),
    )
    .audio_message
    .into_option()
    .context("Could not prepare the sticker's sound")?;
    Ok(Audio::AudioMessage(Box::new(descriptor)))
}

/// The fields shared by Message.AudioMessage and app-state StickerAudio.
fn sticker_audio_descriptor(
    source: &wa::message::AudioMessage,
) -> Option<wa::message::AudioMessage> {
    let mime = source.mimetype.as_deref()?;
    let has_location = [&source.direct_path, &source.url]
        .into_iter()
        .any(|value| value.as_ref().is_some_and(|text| !text.is_empty()));
    let valid_hashes = [
        &source.media_key,
        &source.file_sha256,
        &source.file_enc_sha256,
    ]
    .into_iter()
    .all(|value| value.as_ref().is_some_and(|bytes| bytes.len() == 32));
    if !has_location
        || !valid_hashes
        || source.file_length.unwrap_or_default() == 0
        || !matches!(
            mime.to_ascii_lowercase().as_str(),
            "audio/ogg; codecs=opus" | "audio/mp4" | "audio/m4a" | "audio/x-m4a"
        )
    {
        return None;
    }
    let mut audio = wa::message::AudioMessage::default();
    audio.url = source.url.clone();
    audio.mimetype = source.mimetype.clone();
    audio.file_sha256 = source.file_sha256.clone();
    audio.file_length = source.file_length;
    audio.seconds = source.seconds;
    audio.media_key = source.media_key.clone();
    audio.file_enc_sha256 = source.file_enc_sha256.clone();
    audio.direct_path = source.direct_path.clone();
    audio.media_key_timestamp = source.media_key_timestamp;
    audio.waveform = source.waveform.clone();
    Some(audio)
}

async fn upload_sticker_image(
    client: &whatsapp_rust::Client,
    sticker: &mut wa::message::StickerMessage,
    bytes: Vec<u8>,
) -> Result<()> {
    let uploaded = client
        .upload(
            bytes,
            whatsapp_rust::download::MediaType::Sticker,
            Default::default(),
        )
        .await?;
    sticker.url = Some(uploaded.url);
    sticker.direct_path = Some(uploaded.direct_path);
    sticker.media_key = Some(uploaded.media_key.to_vec());
    sticker.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
    sticker.file_sha256 = Some(uploaded.file_sha256.to_vec());
    sticker.file_length = Some(uploaded.file_length);
    sticker.media_key_timestamp = Some(uploaded.media_key_timestamp);
    Ok(())
}

impl crate::storage::Archive {
    /// The sound kept for a sticker in My stickers, and its length in seconds.
    pub(crate) async fn sticker_sound(&self, hash: String) -> Result<Option<(Vec<u8>, u32)>> {
        use diesel::sql_types::{BigInt, Binary, Text};
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = Binary)]
            audio: Vec<u8>,
            #[diesel(sql_type = BigInt)]
            seconds: i64,
        }
        let account = self.account as i64;
        let row: Option<Row> = self
            .sql()
            .read(move |conn| {
                use diesel::prelude::*;
                diesel::sql_query(
                    "SELECT audio,seconds FROM brazap_sticker_sounds WHERE account=? AND hash=?",
                )
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(hash)
                .get_result(conn)
                .optional()
                .map_err(crate::storage::db_error)
            })
            .await?;
        Ok(row.map(|row| (row.audio, row.seconds.max(0) as u32)))
    }
}

/// The sticker in an archived message, with the hash WhatsApp identifies it by.
fn message_sticker(proto: &wa::Message) -> Result<(String, wa::message::StickerMessage)> {
    let base = crate::content::media_message(proto);
    let sticker = base
        .sticker_message
        .as_option()
        .context("This message is not a sticker")?
        .clone();
    let hash = sticker
        .file_sha256
        .as_ref()
        .map(|hash| STANDARD.encode(hash))
        .context("This sticker cannot be saved")?;
    Ok((hash, sticker))
}

fn queue_favorite_sync(
    conn: &mut diesel::SqliteConnection,
    account: i64,
    hash: &str,
) -> diesel::QueryResult<usize> {
    diesel::sql_query("INSERT INTO brazap_sticker_pending_sync(account,hash) VALUES(?,?) ON CONFLICT(account,hash) DO UPDATE SET generation=generation+1")
        .bind::<BigInt,_>(account)
        .bind::<Text,_>(hash)
        .execute(conn)
}

impl Service {
    /// Removes the sticker from the picker, keeping the messages that use it.
    pub async fn remove_sticker(&self, hash: String) -> Result<bool> {
        self.archive.allow_sticker(&hash).await?;
        let session = self.connection.read().await;
        let sync = !self.config.demo
            && session.has_session
            && !self
                .logout_in_progress
                .load(std::sync::atomic::Ordering::Acquire);
        let (account, now) = (self.archive.account as i64, crate::model::now());
        let saved_hash = hash.clone();
        let pending = self.archive.sql().run(move |conn| {
            conn.transaction::<_, diesel::result::Error, _>(|conn| {
                diesel::sql_query("INSERT OR IGNORE INTO brazap_hidden_stickers(account,hash,removed_at) VALUES(?,?,?)")
                    .bind::<BigInt,_>(account).bind::<Text,_>(&saved_hash).bind::<BigInt,_>(now).execute(conn)?;
                let unfavorited = diesel::sql_query("UPDATE brazap_stickers SET favorite=0,updated_at=MAX(updated_at,?) WHERE account=? AND hash=? AND favorite!=0")
                    .bind::<BigInt,_>(now).bind::<BigInt,_>(account).bind::<Text,_>(&saved_hash).execute(conn)?;
                if sync && unfavorited != 0 {
                    queue_favorite_sync(conn, account, &saved_hash)?;
                }
                Ok(diesel::sql_query("SELECT hash FROM brazap_sticker_pending_sync WHERE account=? AND hash=?")
                    .bind::<BigInt,_>(account).bind::<Text,_>(&saved_hash)
                    .get_result::<StickerHash>(conn).optional()?.is_some())
            }).map_err(db_error)
        }).await?;
        drop(session);
        self.changed();
        Ok(pending && self.sync_is_pending(&hash).await)
    }

    /// Updates My stickers locally and returns whether sync is pending.
    pub async fn set_sticker_favorite(
        &self,
        chat: String,
        sender: String,
        id: String,
        favorite: bool,
    ) -> Result<bool> {
        self.archive.allow_chat(&chat).await?;
        if chat == crate::stories::CHAT {
            self.archive.allow_chat(&sender).await?;
        }
        let proto = self
            .archive
            .raw_message(chat.clone(), sender.clone(), id.clone())
            .await?;
        let (hash, sticker) = message_sticker(&proto)?;
        let mut stored = wa::Message::default();
        stored.sticker_message = MessageField::some(sticker);
        self.store_favorite(
            &hash,
            stored.encode_to_vec(),
            None,
            None,
            favorite,
            (chat, sender, id),
        )
        .await?;
        self.changed();
        Ok(self.sync_is_pending(&hash).await)
    }

    async fn sync_is_pending(&self, hash: &str) -> bool {
        match self.sync_pending_favorite(hash).await {
            Ok(pending) => pending,
            Err(error) => {
                log::warn!("Sticker saved locally; WhatsApp sync is pending: {error:#}");
                true
            }
        }
    }

    pub(crate) async fn flush_sticker_sync(&self) {
        if !self.can_sync_stickers() {
            return;
        }
        match self.archive.pending_sticker_hashes().await {
            Ok(items) => {
                for item in items {
                    if !self.can_sync_stickers() {
                        break;
                    }
                    self.sync_is_pending(&item.hash).await;
                }
            }
            Err(error) => log::warn!("Could not load pending sticker changes: {error:#}"),
        }
    }

    fn can_sync_stickers(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        !self.config.demo
            && self.chat_locks_ready.load(Acquire)
            && !self.logout_in_progress.load(Acquire)
            && !self.stopping.load(Acquire)
    }

    async fn sync_pending_favorite(&self, hash: &str) -> Result<bool> {
        if self.config.demo {
            return Ok(false);
        }
        let _guard = self.sticker_sync_lock.lock().await;
        if !self.can_sync_stickers() {
            return Ok(true);
        }
        let stored = self.archive.stored_sticker(hash.into()).await?;
        let generation = stored.sync_generation;
        if generation == 0 {
            return Ok(false);
        }
        self.archive.allow_chat(&stored.chat).await?;
        if stored.chat == crate::stories::CHAT {
            self.archive.allow_chat(&stored.sender).await?;
        }
        let client = self.connected().await?;
        let mut proto = wa::Message::decode_from_slice(&stored.encoded)?;
        let sticker = proto
            .sticker_message
            .as_option_mut()
            .context("Sticker is unavailable")?;
        let favorite = stored.favorite != 0;
        let has_reference = sticker
            .media_key
            .as_ref()
            .is_some_and(|key| !key.is_empty())
            && (sticker.direct_path.is_some() || sticker.url.is_some());
        let mut uploaded = false;
        if favorite && !has_reference {
            let bytes = match stored.data {
                Some(data) => data,
                None => self.sticker_bytes(hash.into()).await?,
            };
            upload_sticker_image(&client, sticker, bytes).await?;
            uploaded = true;
        }
        if favorite
            && sticker.audio.is_none()
            && let Some((audio, seconds)) = self.archive.sticker_sound(hash.into()).await?
        {
            sticker.audio = Some(upload_sticker_sound(&client, audio, seconds).await?);
            uploaded = true;
        }
        if uploaded {
            // Keep the upload references if the subsequent app-state write fails.
            let (account, hash, encoded) = (
                self.archive.account as i64,
                hash.to_owned(),
                proto.encode_to_vec(),
            );
            let updated = self.archive.sql().run(move |conn| {
                diesel::sql_query("UPDATE brazap_stickers SET encoded=? WHERE account=? AND hash=?
                    AND EXISTS(SELECT 1 FROM brazap_sticker_pending_sync WHERE account=? AND hash=? AND generation=?)")
                    .bind::<Binary,_>(encoded).bind::<BigInt,_>(account).bind::<Text,_>(&hash)
                    .bind::<BigInt,_>(account).bind::<Text,_>(&hash).bind::<BigInt,_>(generation)
                    .execute(conn).map_err(db_error)
            }).await?;
            if updated == 0 {
                return Ok(true);
            }
        }
        self.archive.allow_sticker(hash).await?;
        let sticker = proto
            .sticker_message
            .as_option()
            .context("Sticker is unavailable")?;
        Self::sync_favorite(&client, hash, sticker, favorite).await?;
        let (account, hash) = (self.archive.account as i64, hash.to_owned());
        // A newer local change may have arrived while the request was in flight.
        let completed = self.archive.sql().run(move |conn| {
            diesel::sql_query("DELETE FROM brazap_sticker_pending_sync WHERE account=? AND hash=? AND generation=?")
                .bind::<BigInt,_>(account).bind::<Text,_>(hash).bind::<BigInt,_>(generation)
                .execute(conn).map_err(db_error)
        }).await?;
        Ok(completed == 0)
    }

    async fn sync_favorite(
        client: &whatsapp_rust::Client,
        hash: &str,
        sticker: &wa::message::StickerMessage,
        favorite: bool,
    ) -> Result<()> {
        let mut action = wa::sync_action_value::StickerAction::default();
        action.url = sticker.url.clone();
        action.file_enc_sha256 = sticker.file_enc_sha256.clone();
        action.media_key = sticker.media_key.clone();
        action.mimetype = sticker.mimetype.clone();
        action.height = sticker.height;
        action.width = sticker.width;
        action.direct_path = sticker.direct_path.clone();
        action.file_length = sticker.file_length;
        action.is_favorite = Some(favorite);
        if favorite
            && let Some(Audio::AudioMessage(audio)) = &sticker.audio
            && let Some(descriptor) = sticker_audio_descriptor(audio)
        {
            action.audio = MessageField::some(descriptor);
        }
        let mut value = wa::SyncActionValue::default();
        value.sticker_action = MessageField::some(action);
        value.timestamp = Some(crate::model::now() * 1000);
        client
            .send_app_state_action(&whatsapp_rust::schemas::FAVORITE_STICKER, &[hash], &value)
            .await?;
        Ok(())
    }

    async fn store_favorite(
        &self,
        hash: &str,
        encoded: Vec<u8>,
        data: Option<Vec<u8>>,
        audio: Option<(Vec<u8>, u32)>,
        favorite: bool,
        (chat, sender, id): (String, String, String),
    ) -> Result<()> {
        let account = self.archive.account as i64;
        let hash = hash.to_owned();
        let now = crate::model::now();
        let sync = !self.config.demo;
        // Hold the session open through this transaction so unlink cannot clear
        // the queue and have a late write put an old account's changes back in it.
        let session = self.connection.read().await;
        ensure!(
            !sync
                || (session.has_session
                    && !self
                        .logout_in_progress
                        .load(std::sync::atomic::Ordering::Acquire)),
            "Link WhatsApp before updating My stickers"
        );
        self.archive.sql().run(move |conn| {
            conn.transaction::<_, diesel::result::Error, _>(|conn| {
                diesel::sql_query("INSERT INTO brazap_stickers(account,hash,encoded,favorite,updated_at,chat,sender,id,data) VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(account,hash) DO UPDATE SET favorite=excluded.favorite,updated_at=MAX(brazap_stickers.updated_at,excluded.updated_at),data=COALESCE(excluded.data,brazap_stickers.data),chat=CASE WHEN brazap_stickers.chat='' THEN excluded.chat ELSE brazap_stickers.chat END,sender=CASE WHEN brazap_stickers.chat='' THEN excluded.sender ELSE brazap_stickers.sender END,id=CASE WHEN brazap_stickers.chat='' THEN excluded.id ELSE brazap_stickers.id END")
                    .bind::<BigInt,_>(account).bind::<Text,_>(&hash).bind::<Binary,_>(encoded).bind::<BigInt,_>(i64::from(favorite)).bind::<BigInt,_>(now)
                    .bind::<Text,_>(chat).bind::<Text,_>(sender).bind::<Text,_>(id).bind::<Nullable<Binary>,_>(data)
                    .execute(conn)?;
                if let Some((audio, seconds)) = audio {
                    diesel::sql_query("INSERT INTO brazap_sticker_sounds(account,hash,audio,seconds) VALUES(?,?,?,?) ON CONFLICT(account,hash) DO UPDATE SET audio=excluded.audio,seconds=excluded.seconds")
                        .bind::<BigInt,_>(account).bind::<Text,_>(&hash).bind::<Binary,_>(audio)
                        .bind::<BigInt,_>(i64::from(seconds)).execute(conn)?;
                }
                if favorite {
                    diesel::sql_query("DELETE FROM brazap_hidden_stickers WHERE account=? AND hash=?")
                        .bind::<BigInt,_>(account).bind::<Text,_>(&hash).execute(conn)?;
                }
                if sync {
                    queue_favorite_sync(conn, account, &hash)?;
                }
                Ok(())
            }).map_err(db_error)
        }).await?;
        drop(session);
        Ok(())
    }

    /// The hashes of the stickers in My stickers.
    pub async fn favorite_sticker_hashes(&self) -> Result<Vec<String>> {
        let account = self.archive.account as i64;
        let rows: Vec<StickerHash> = self
            .archive
            .sql()
            .read(move |conn| {
                diesel::sql_query("SELECT hash FROM brazap_stickers s WHERE account=? AND favorite=1
                    AND NOT EXISTS(SELECT 1 FROM brazap_hidden_stickers h WHERE h.account=s.account AND h.hash=s.hash)")
                    .bind::<BigInt, _>(account)
                    .load(conn)
                    .map_err(db_error)
            })
            .await?;
        Ok(rows.into_iter().map(|row| row.hash).collect())
    }

    /// The media envelope used by sticker creation and GIF export.
    #[cfg(feature = "desktop")]
    async fn sticker_source(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
    ) -> Result<(Message, wa::Message)> {
        self.archive.allow_chat(chat).await?;
        if chat == crate::stories::CHAT {
            self.archive.allow_chat(sender).await?;
        }
        let proto = self
            .archive
            .raw_message(chat.into(), sender.into(), id.into())
            .await?;
        let view = crate::storage::project_message(
            chat.into(),
            sender.into(),
            id.into(),
            false,
            0,
            &proto,
            String::new(),
            "{}".into(),
        )
        .view;
        Ok((view, proto))
    }

    /// Makes a sticker from a photo, video or GIF and adds it to My stickers. With
    /// `sound`, a video's sound plays with it, as WhatsApp's stickers with sound do.
    /// Returns whether sync to linked devices is pending.
    #[cfg(feature = "desktop")]
    pub async fn create_sticker(
        self: &std::sync::Arc<Self>,
        chat: String,
        sender: String,
        id: String,
        sound: bool,
    ) -> Result<bool> {
        use sha2::Digest;

        let (view, proto) = self.sticker_source(&chat, &sender, &id).await?;
        let video = view.video_attachment();
        anyhow::ensure!(
            !sound || video,
            "Only stickers made from a video can have sound"
        );
        let (webp, audio) = if video {
            let file = tempfile::Builder::new()
                .prefix("brazap-sticker-")
                .tempfile()?
                .into_temp_path();
            self.save_attachment(chat, sender, id, file.to_string_lossy().into_owned())
                .await?;
            crate::media_convert::video_file_sticker(file, sound).await?
        } else {
            anyhow::ensure!(
                view.kind == "image",
                "Stickers can be made from photos, videos and GIFs"
            );
            let bytes = self.download_media(&view, proto).await?;
            let webp =
                tokio::task::spawn_blocking(move || crate::media_convert::image_sticker(&bytes))
                    .await??;
            (webp, None)
        };
        let animated = crate::media_convert::animated_webp(&webp);
        let mut sticker = wa::message::StickerMessage::default();
        sticker.mimetype = Some("image/webp".into());
        sticker.width = Some(crate::media_convert::STICKER_SIDE);
        sticker.height = Some(crate::media_convert::STICKER_SIDE);
        sticker.is_animated = Some(animated);
        let digest = sha2::Sha256::digest(&webp);
        let hash = STANDARD.encode(digest);
        sticker.file_sha256 = Some(digest.to_vec());
        sticker.file_length = Some(webp.len() as u64);
        let mut stored = wa::Message::default();
        stored.sticker_message = MessageField::some(sticker);
        self.store_favorite(
            &hash,
            stored.encode_to_vec(),
            Some(webp),
            audio,
            true,
            Default::default(),
        )
        .await?;
        self.changed();
        if self.config.demo {
            return Ok(false);
        }
        // The saved sticker is already usable. The durable queue can retry
        // independently if sending the favorite update takes time or fails.
        let service = self.clone();
        tokio::spawn(async move { service.sync_is_pending(&hash).await });
        Ok(true)
    }

    /// Writes an animated sticker or a WhatsApp GIF to `path` as a GIF file.
    #[cfg(feature = "desktop")]
    pub async fn save_gif(
        &self,
        chat: String,
        sender: String,
        id: String,
        path: String,
    ) -> Result<()> {
        let (view, proto) = self.sticker_source(&chat, &sender, &id).await?;
        let bytes = self.download_media(&view, proto).await?;
        let gif = tokio::task::spawn_blocking(move || match view.kind.as_str() {
            "sticker" if crate::media_convert::animated_webp(&bytes) => {
                crate::media_convert::webp_to_gif(&bytes)
            }
            "video" => crate::media_convert::video_to_gif(&bytes),
            _ => anyhow::bail!("Only GIFs and animated stickers can be copied as GIFs"),
        })
        .await??;
        tokio::fs::write(path, gif).await?;
        Ok(())
    }
}
