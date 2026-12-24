use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::{service::Service, storage::Archive};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub notifications: NotificationSettings,
    pub privacy: PrivacySettings,
    pub appearance: AppearanceSettings,
    pub storage: StorageSettings,
    pub mcp: McpSettings,
    pub transcription: TranscriptionSettings,
    pub calls: CallSettings,
    pub update_channel: crate::updates::UpdateChannel,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            notifications: Default::default(),
            privacy: Default::default(),
            appearance: Default::default(),
            storage: Default::default(),
            mcp: Default::default(),
            transcription: Default::default(),
            calls: Default::default(),
            update_channel: Default::default(),
        }
    }
}
/// A device picked for calls. The name identifies it while it is unplugged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceChoice {
    pub id: String,
    pub name: String,
}
/// Devices for calls on this computer. `None` follows the system default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microphone: Option<DeviceChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<DeviceChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<DeviceChoice>,
}
/// Voice messages are transcribed on this computer. The speech model downloads
/// the first time it is needed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscriptionSettings {
    pub enabled: bool,
    /// Keep the wire field for older desktops, ignoring retired model choices.
    #[serde(skip_deserializing)]
    pub model: String,
}
impl Default for TranscriptionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            model: crate::transcription::DEFAULT_MODEL.into(),
        }
    }
}
/// The local MCP server is opt-in. Settings saved before this option existed
/// have no `mcp` section and therefore keep it disabled.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
}
impl McpSettings {
    /// A `BRAZAP_MCP` override wins over the saved choice.
    pub fn effective(&self, override_value: Option<bool>) -> bool {
        override_value.unwrap_or(self.enabled)
    }
}
/// Retention choices in days; `0` keeps downloaded media forever.
pub const RETENTION_CHOICES: [u32; 7] = [1, 3, 7, 14, 30, 90, 0];
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageSettings {
    pub retention: RetentionSettings,
}
/// How long downloaded media stays on this device after it was last opened.
/// Messages and their raw data are never removed; removed media is downloaded
/// again when opened, while WhatsApp (or the phone) still has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionSettings {
    pub photos: u32,
    pub videos: u32,
    pub stickers: u32,
    pub audio: u32,
}
impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            photos: 30,
            videos: 7,
            stickers: 0,
            audio: 0,
        }
    }
}
impl RetentionSettings {
    /// Message kinds (as stored in `payload.kind`) with their retention in days.
    /// Documents are absent: they are never kept.
    pub fn by_kind(&self) -> [(&'static str, u32); 4] {
        [
            ("image", self.photos),
            ("video", self.videos),
            ("sticker", self.stickers),
            ("audio", self.audio),
        ]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTone {
    Silent,
    System,
    Chime,
    Pop,
    Bell,
    VoiceCall,
    VideoCall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundEvent {
    Message,
    Voice,
    Video,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    pub enabled: bool,
    pub sound: bool,
    pub preview: bool,
    // Keep the original key so previous desktop choices apply to direct chats.
    pub message_tone: NotificationTone,
    pub group_tone: NotificationTone,
    pub channel_tone: NotificationTone,
    pub voice_tone: NotificationTone,
    pub video_tone: NotificationTone,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    chat_tones: BTreeMap<String, BTreeMap<SoundEvent, NotificationTone>>,
}
impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            sound: true,
            preview: true,
            message_tone: NotificationTone::Chime,
            group_tone: NotificationTone::Pop,
            channel_tone: NotificationTone::Bell,
            voice_tone: NotificationTone::VoiceCall,
            video_tone: NotificationTone::VideoCall,
            chat_tones: BTreeMap::new(),
        }
    }
}

impl NotificationSettings {
    fn audible(&self, tone: NotificationTone) -> Option<NotificationTone> {
        (self.enabled && self.sound && tone != NotificationTone::Silent).then_some(tone)
    }

    // Chats, notices and calls use the same canonical address. Keep phone
    // numbers and group identifiers out of the saved preference keys.
    fn chat_key(chat: &str) -> String {
        blake3::hash(chat.as_bytes()).to_hex().to_string()
    }

    pub fn custom_tone(&self, chat: &str, event: SoundEvent) -> Option<NotificationTone> {
        if self.chat_tones.is_empty() {
            return None;
        }
        self.chat_tones
            .get(&Self::chat_key(chat))?
            .get(&event)
            .copied()
    }

    pub fn set_custom_tone(
        &mut self,
        chat: &str,
        event: SoundEvent,
        tone: Option<NotificationTone>,
    ) {
        let key = Self::chat_key(chat);
        if let Some(tone) = tone {
            self.chat_tones.entry(key).or_default().insert(event, tone);
        } else if let Some(tones) = self.chat_tones.get_mut(&key) {
            tones.remove(&event);
            if tones.is_empty() {
                self.chat_tones.remove(&key);
            }
        }
    }

    pub fn category_tone(&self, chat: &str, event: SoundEvent) -> NotificationTone {
        use crate::model::ChatKind;
        match event {
            SoundEvent::Voice => self.voice_tone,
            SoundEvent::Video => self.video_tone,
            SoundEvent::Message => match ChatKind::of_jid(chat) {
                ChatKind::Groups => self.group_tone,
                ChatKind::Channels => self.channel_tone,
                _ => self.message_tone,
            },
        }
    }

    fn sound_for(&self, chat: &str, event: SoundEvent) -> Option<NotificationTone> {
        self.audible(
            self.custom_tone(chat, event)
                .unwrap_or_else(|| self.category_tone(chat, event)),
        )
    }

    pub fn message_sound(&self, chat: &str) -> Option<NotificationTone> {
        self.sound_for(chat, SoundEvent::Message)
    }

    pub fn call_sound(&self, chat: &str, video: bool) -> Option<NotificationTone> {
        self.sound_for(
            chat,
            if video {
                SoundEvent::Video
            } else {
                SoundEvent::Voice
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacySettings {
    pub retain_deleted: bool,
    pub send_read_receipts: bool,
    pub send_typing: bool,
    pub show_online: bool,
}
impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            retain_deleted: true,
            send_read_receipts: true,
            send_typing: true,
            show_online: true,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub font: String,
    pub font_size: u8,
    pub language: String,
    /// `None` keeps the profile's initial density (compact only for a demo with
    /// `BRAZAP_DEMO_DENSITY=compact`); Settings → Appearance saves a choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact: Option<bool>,
}
impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            font: "system".into(),
            font_size: 13,
            language: "en".into(),
            compact: None,
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (11..=19).contains(&self.appearance.font_size),
            "Font size must be between 11 and 19"
        );
        ensure!(
            ["system", "Inter", "Segoe UI", "Arial", "monospace"]
                .contains(&self.appearance.font.as_str()),
            "Unsupported font"
        );
        ensure!(
            ["en", "pt-BR", "es"].contains(&self.appearance.language.as_str()),
            "Unsupported language"
        );
        ensure!(
            crate::transcription::MODELS
                .iter()
                .any(|m| m.id == self.transcription.model),
            "Unsupported speech model"
        );
        for (_, days) in self.storage.retention.by_kind() {
            ensure!(
                RETENTION_CHOICES.contains(&days),
                "Unsupported media retention"
            );
        }
        Ok(())
    }
}

impl Archive {
    pub async fn app_settings(&self) -> Result<Settings> {
        self.preference("app_settings".into())
            .await?
            .map(|s| serde_json::from_str(&s).context("Read app settings"))
            .transpose()
            .map(|s| s.unwrap_or_default())
    }
}

impl Service {
    pub async fn settings_view(&self) -> Result<Value> {
        let revision = self.revision();
        let settings = self.settings.read().await.clone();
        let updates = self
            .updates
            .read()
            .await
            .clone()
            .for_desktop(self.config.server);
        Ok(
            json!({"settings": settings, "revision": revision, "storage": self.archive.storage_usage(&self.config).await?, "updates": updates, "mcp": self.mcp_status().await}),
        )
    }
    /// Whether MCP clients may use this service, checked on every request so
    /// toggling the setting applies without a restart.
    pub async fn mcp_enabled(&self) -> bool {
        self.settings.read().await.mcp.effective(self.config.mcp)
    }
    pub async fn mcp_status(&self) -> Value {
        json!({"enabled": self.mcp_enabled().await, "override": self.config.mcp, "address":format!("{}/mcp", self.config.mcp_base())})
    }
    pub async fn save_settings(&self, value: Settings) -> Result<u64> {
        self.change_settings(|current| {
            let mut value = value;
            if self.config.server {
                // Legacy desktops submit the entire object.
                DesktopSettings::from_settings(current).overlay(&mut value);
                value
                    .transcription
                    .model
                    .clone_from(&current.transcription.model);
            }
            Ok(value)
        })
        .await
        .map(|(revision, _)| revision)
    }
    pub(crate) async fn change_settings(
        &self,
        change: impl FnOnce(&Settings) -> Result<Settings>,
    ) -> Result<(u64, Settings)> {
        let mut settings = self.settings.write().await;
        let value = change(&settings)?;
        value.validate()?;
        self.archive
            .set_preference("app_settings".into(), serde_json::to_string(&value)?)
            .await?;
        if settings.update_channel != value.update_channel {
            *self.updates.write().await = self.initial_update_state(value.update_channel);
            self.update_channel_changed.notify_one();
        }
        if settings.transcription.enabled != value.transcription.enabled {
            self.transcription_toggled(value.transcription.enabled);
        }
        #[cfg(feature = "desktop")]
        if settings.calls != value.calls {
            self.use_call_devices(&value.calls).await;
        }
        *settings = value.clone();
        // Presence follows the window focus and this setting on the next desktop poll.
        self.changed();
        Ok((self.revision(), value))
    }
    pub async fn whatsapp_privacy(&self) -> Result<BTreeMap<String, String>> {
        if self.config.demo {
            return self
                .archive
                .preference("demo_privacy".into())
                .await?
                .map(|value| serde_json::from_str(&value).map_err(Into::into))
                .unwrap_or_else(|| {
                    Ok([
                        ("last", "contacts"),
                        ("online", "match_last_seen"),
                        ("profile", "contacts"),
                        ("groupadd", "contacts"),
                        ("readreceipts", "all"),
                    ]
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect())
                });
        }
        let response = self.connected().await?.fetch_privacy_settings().await?;
        Ok(response
            .settings
            .into_iter()
            .map(|s| (s.category.as_str().to_owned(), s.value.as_str().to_owned()))
            .collect())
    }
    pub async fn set_whatsapp_privacy(&self, category: &str, value: &str) -> Result<()> {
        use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
        let category: PrivacyCategory = category.into();
        let value: PrivacyValue = value.into();
        ensure!(
            !matches!(category, PrivacyCategory::Other(_))
                && !matches!(value, PrivacyValue::Other(_))
                && category.is_valid_value(&value),
            "Unsupported WhatsApp privacy setting"
        );
        ensure!(
            !matches!(value, PrivacyValue::ContactBlacklist),
            "Manage contact exclusions on your phone; existing lists are preserved"
        );
        if self.config.demo {
            let mut settings = self.whatsapp_privacy().await?;
            settings.insert(category.as_str().into(), value.as_str().into());
            self.archive
                .set_preference("demo_privacy".into(), serde_json::to_string(&settings)?)
                .await?;
            self.changed();
            return Ok(());
        }
        self.connected()
            .await?
            .set_privacy_setting(category, value)
            .await?;
        self.changed();
        Ok(())
    }
    pub async fn typing(&self, chat: &str, active: bool) -> Result<()> {
        if self.config.demo {
            return Ok(());
        }
        if !self.settings.read().await.privacy.send_typing {
            return Ok(());
        }
        self.archive.allow_chat(chat).await?;
        let client = self.connected().await?;
        let jid = chat.parse()?;
        if active {
            client.chatstate().send_composing(&jid).await?;
        } else {
            client.chatstate().send_paused(&jid).await?;
        }
        Ok(())
    }
    pub async fn request_logout(&self) -> Result<()> {
        if self.config.demo {
            self.stop_calls().await;
            *self.connection.write().await = crate::model::Connection::default();
            self.changed();
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            *self.connection.write().await = crate::demo::pairing();
            self.changed();
            return Ok(());
        }
        let _ = self.connected().await?;
        self.stop_calls().await;
        let (send, receive) = tokio::sync::oneshot::channel();
        {
            let mut pending = self.logout_request.lock().await;
            ensure!(
                !self
                    .logout_in_progress
                    .swap(true, std::sync::atomic::Ordering::AcqRel),
                "Logout is already in progress"
            );
            *pending = Some(send);
        }
        *self.connection.write().await = crate::model::Connection {
            phase: crate::model::Phase::LoggedOut,
            ..Default::default()
        };
        self.changed();
        self.restart.notify_one();
        receive
            .await
            .context("The connection stopped during logout")?
            .map_err(anyhow::Error::msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_defaults_distinguish_conversations_and_calls() {
        use NotificationTone::*;
        let n = NotificationSettings::default();
        assert_eq!(n.message_sound("123@s.whatsapp.net"), Some(Chime));
        assert_eq!(n.message_sound("456@lid"), Some(Chime));
        assert_eq!(n.message_sound("123@g.us"), Some(Pop));
        assert_eq!(n.message_sound("123@newsletter"), Some(Bell));
        assert_eq!(n.call_sound("123@lid", false), Some(VoiceCall));
        assert_eq!(n.call_sound("123@lid", true), Some(VideoCall));
    }

    #[test]
    fn notification_preferences_upgrade_and_round_trip_per_device() {
        use NotificationTone::*;
        let mut old = json!(DesktopSettings::default());
        old["notifications"] = json!({"message_tone":"bell", "voice_tone":"system",
            "video_tone":"pop", "preview":false});
        let mut desktop: DesktopSettings = serde_json::from_value(old).unwrap();
        let n = &mut desktop.notifications;
        assert!(!n.preview);
        assert_eq!(n.message_sound("123@lid"), Some(Bell));
        assert_eq!(n.message_sound("123@g.us"), Some(Pop));
        assert_eq!(n.call_sound("123@lid", false), Some(System));
        assert_eq!(n.call_sound("123@lid", true), Some(Pop));
        n.group_tone = Silent;
        n.channel_tone = Chime;
        n.video_tone = Silent;
        let restored: DesktopSettings = serde_json::from_value(json!(desktop)).unwrap();
        let mut local = Settings::default();
        restored.overlay(&mut local);
        #[cfg(feature = "desktop")]
        assert_eq!(Settings::default().changes(&local), json!({}));
        let n = &mut local.notifications;
        assert_eq!(n.message_sound("123@g.us"), None);
        assert_eq!(n.message_sound("123@newsletter"), Some(Chime));
        assert_eq!(n.call_sound("123@lid", true), None);
        assert_eq!(n.call_sound("123@lid", false), Some(System));
        n.sound = false;
        assert_eq!(n.message_sound("123@lid"), None);
        assert_eq!(n.call_sound("123@lid", false), None);
    }

    #[test]
    fn mcp_is_disabled_by_default() {
        assert!(!Settings::default().mcp.enabled);
        assert!(!Settings::default().mcp.effective(None));
    }

    #[test]
    fn settings_saved_before_mcp_option_keep_it_disabled() {
        let saved = r#"{"notifications":{"enabled":false},"appearance":{"language":"pt-BR"}}"#;
        let settings: Settings = serde_json::from_str(saved).unwrap();
        assert!(!settings.mcp.enabled);
        assert!(!settings.notifications.enabled);
        assert_eq!(settings.appearance.language, "pt-BR");
    }

    #[test]
    fn mcp_setting_round_trips_when_enabled() {
        let mut settings = Settings::default();
        settings.mcp.enabled = true;
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(restored.mcp.enabled);
        assert!(restored.mcp.effective(None));
    }

    #[test]
    fn mcp_environment_override_wins() {
        let enabled = McpSettings { enabled: true };
        let disabled = McpSettings::default();
        assert!(!enabled.effective(Some(false)));
        assert!(disabled.effective(Some(true)));
    }
}

/// Per-device preferences for a remote profile. The last channel is a cache
/// for installing a verified update offline, never a source of server settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DesktopSettings {
    appearance: AppearanceSettings,
    notifications: NotificationSettings,
    pub calls: CallSettings,
    pub channel: crate::updates::UpdateChannel,
}

impl DesktopSettings {
    pub(crate) fn load(config: &crate::config::Config) -> Result<Option<Self>> {
        match std::fs::read(config.data_dir.join("desktop-settings.json")) {
            Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn from_settings(settings: &Settings) -> Self {
        Self {
            appearance: settings.appearance.clone(),
            notifications: settings.notifications.clone(),
            calls: settings.calls.clone(),
            channel: settings.update_channel,
        }
    }

    pub(crate) fn overlay(&self, settings: &mut Settings) {
        settings.appearance.clone_from(&self.appearance);
        settings.notifications.clone_from(&self.notifications);
        settings.calls.clone_from(&self.calls);
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn save(&self, config: &crate::config::Config) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&config.data_dir)?;
        serde_json::to_writer(&mut file, self)?;
        file.persist(config.data_dir.join("desktop-settings.json"))?;
        Ok(())
    }
}

// Leaf-level updates keep independent changes from different desktops intact.
// The speech model is fixed. Only the opt-in switch is shared.
const SHARED: &[&str] = &[
    "/update_channel",
    "/mcp/enabled",
    "/privacy/retain_deleted",
    "/privacy/send_read_receipts",
    "/privacy/send_typing",
    "/privacy/show_online",
    "/transcription/enabled",
    "/storage/retention/photos",
    "/storage/retention/videos",
    "/storage/retention/stickers",
    "/storage/retention/audio",
];

impl Settings {
    #[cfg(feature = "desktop")]
    pub(crate) fn changes(&self, next: &Self) -> Value {
        let before = json!(self);
        let after = json!(next);
        let mut patch = json!({});
        for &path in SHARED {
            if before.pointer(path) != after.pointer(path) {
                patch[path] = after.pointer(path).cloned().unwrap_or_default();
            }
        }
        patch
    }

    pub(crate) fn patched(&self, patch: &Value) -> Result<Self> {
        let mut settings = json!(self);
        for (path, value) in patch.as_object().context("Expected shared preferences")? {
            ensure!(SHARED.contains(&path.as_str()), "Unknown shared preference");
            *settings.pointer_mut(path).context("Missing preference")? = value.clone();
        }
        Ok(serde_json::from_value(settings)?)
    }
}
