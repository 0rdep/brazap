//! Consumed by the desktop worker even when Rune has no visible window.
use crate::{
    calling::LiveCall,
    config::Config,
    desktop_notifications, i18n,
    settings::{DesktopSettings, NotificationSettings, Settings},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

struct Ringing {
    id: String,
    chat: String,
    video: bool,
}

pub(super) struct Alerts {
    cursor: Option<u64>,
    bursts: HashMap<String, Instant>,
    ringing: Option<Ringing>,
    options: NotificationSettings,
    language: String,
    local: bool,
    demo: bool,
}

impl Alerts {
    pub(super) fn new(config: &Config) -> Self {
        let mut settings = Settings::default();
        let local = config.connect.is_none();
        if !local {
            match DesktopSettings::load(config) {
                Ok(Some(saved)) => saved.overlay(&mut settings),
                Ok(None) => {}
                Err(_) => settings.notifications.preview = false,
            }
        }
        Self {
            cursor: None,
            bursts: Default::default(),
            ringing: None,
            language: settings.appearance.language,
            options: settings.notifications,
            local,
            demo: config.demo,
        }
    }

    pub(super) fn configure(&mut self, options: NotificationSettings, language: String) {
        self.options = options;
        self.language = language;
        if !self.options.enabled {
            self.call(None);
        } else if let Some(call) = &self.ringing
            && self.options.call_sound(&call.chat, call.video).is_none()
        {
            desktop_notifications::stop_ringing(&call.id);
        }
    }

    pub(super) fn request(&self) -> Value {
        json!({"after":self.cursor,"enabled":self.options.enabled && !self.demo,
            "preview":self.options.preview,"language":self.language})
    }

    pub(super) fn messages(
        &mut self,
        activation: &Value,
        viewing: Option<&str>,
        settings: Option<&Settings>,
    ) {
        // Remote notifications use this computer's preferences even when
        // the shared service has a different language or sound setting.
        if self.local
            && let Some(settings) = settings
        {
            self.configure(
                settings.notifications.clone(),
                settings.appearance.language.clone(),
            );
        }
        let Some(cursor) = activation["notice_cursor"].as_u64() else {
            return;
        };
        self.cursor = Some(cursor);
        if self.demo || !self.options.enabled {
            return;
        }
        let Some(items) = activation["notices"].as_array() else {
            return;
        };
        self.bursts
            .retain(|_, at| at.elapsed() < Duration::from_secs(4));
        for item in items {
            let Some(chat) = item["chat"].as_str() else {
                continue;
            };
            if viewing == Some(chat) || self.bursts.contains_key(chat) {
                continue;
            }
            let (title, body) = match (item["title"].as_str(), item["body"].as_str()) {
                (Some(title), Some(body)) if self.options.preview => {
                    (title.to_owned(), body.to_owned())
                }
                _ => ("Brazap".into(), i18n::tr(&self.language, "New message")),
            };
            self.bursts.insert(chat.into(), Instant::now());
            desktop_notifications::show(
                title,
                body,
                chat.into(),
                self.options.message_sound(chat),
                None,
            );
        }
    }

    pub(super) fn call(&mut self, call: Option<&LiveCall>) {
        let incoming = call.filter(|call| !self.demo && self.options.enabled && call.ringing());
        if self.ringing.as_ref().map(|call| &call.id) == incoming.map(|call| &call.id) {
            return;
        }
        if let Some(call) = self.ringing.take() {
            desktop_notifications::dismiss_call(&call.id);
        }
        if let Some(call) = incoming {
            let label = if call.video {
                "Incoming video call"
            } else {
                "Incoming voice call"
            };
            self.ringing = Some(Ringing {
                id: call.id.clone(),
                chat: call.chat.clone(),
                video: call.video,
            });
            let title = if self.options.preview {
                call.name.clone()
            } else {
                "Brazap".into()
            };
            desktop_notifications::show(
                title,
                i18n::tr(&self.language, label),
                call.chat.clone(),
                self.options.call_sound(&call.chat, call.video),
                Some(call.id.clone()),
            );
        }
    }
}

impl Drop for Alerts {
    fn drop(&mut self) {
        self.call(None);
    }
}

pub(super) fn foreground(focused: bool, visible: bool) -> bool {
    #[cfg(windows)]
    let focused = focused && crate::windows_integration::is_foreground(std::process::id());
    focused && visible
}
