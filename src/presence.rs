//! Online, last seen and typing for the private chat open on the desktop, shown under its
//! name. Like WhatsApp Web, Brazap subscribes only to the contact on screen, and switches
//! the subscription when another chat opens. The library renews it after a reconnect.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use whatsapp_rust::{prelude::Event, wacore::types::presence::ChatActivity};

use crate::{model::ChatPresence, service::Service};

/// WhatsApp clients repeat "typing" every few seconds while it lasts; a stale one has ended.
const ACTIVITY_TTL: Duration = Duration::from_secs(25);

#[derive(Default)]
pub(crate) struct Watch {
    /// The chat on screen and every address WhatsApp may report it by.
    chat: Option<(String, Vec<String>)>,
    /// The chat subscribed to, on which connection (by its start time).
    subscribed: Option<(String, u64)>,
    subscribing: bool,
    online: Option<bool>,
    last_seen: Option<i64>,
    activity: Option<(&'static str, Instant)>,
}

impl Watch {
    pub(crate) fn activity_timeout(&self) -> Duration {
        self.activity.map_or(ACTIVITY_TTL, |(_, at)| {
            ACTIVITY_TTL.saturating_sub(at.elapsed())
        })
    }

    pub(crate) fn expire_activity(&mut self) -> bool {
        if self.activity_timeout().is_zero() {
            self.activity = None;
            true
        } else {
            false
        }
    }
    pub(crate) fn received(&mut self, jid: &whatsapp_rust::Jid) {
        if self.matches(jid) {
            self.activity = None;
        }
    }
    fn matches(&self, jid: &whatsapp_rust::Jid) -> bool {
        let jid = jid.to_non_ad().to_string();
        self.chat
            .as_ref()
            .is_some_and(|(_, aliases)| aliases.contains(&jid))
    }

    pub(crate) fn view(&self, chat: &str) -> Option<ChatPresence> {
        let (watched, _) = self.chat.as_ref()?;
        if watched != chat {
            return None;
        }
        let activity = self
            .activity
            .filter(|(_, at)| at.elapsed() < ACTIVITY_TTL)
            .map_or("", |(activity, _)| activity);
        if self.online.is_none() && activity.is_empty() {
            return None;
        }
        Some(ChatPresence {
            chat: chat.to_owned(),
            // Someone typing is online, even before their presence arrives.
            online: self.online == Some(true) || !activity.is_empty(),
            last_seen: self.last_seen.filter(|_| self.online != Some(true)),
            activity: activity.into(),
        })
    }
}

impl Service {
    /// Follows the private chat open on the desktop, called on each desktop poll.
    pub(crate) async fn watch_presence(self: &Arc<Self>, chat: Option<String>) {
        if self.config.demo {
            return;
        }
        let current = {
            let watch = self.presence.lock().unwrap_or_else(|e| e.into_inner());
            watch.chat.clone()
        };
        // Called on every desktop poll: the chat still on screen needs no lookup.
        let chat = match chat {
            Some(chat) if chat.ends_with("@s.whatsapp.net") || chat.ends_with("@lid") => {
                match current {
                    Some((watched, aliases)) if watched == chat || aliases.contains(&chat) => {
                        Some(watched)
                    }
                    _ => self.archive.canonical_chat(&chat).await.ok(),
                }
            }
            _ => None,
        };
        let connection = self.connected_at.load(std::sync::atomic::Ordering::Acquire);
        let connected = self.connection.read().await.phase == crate::model::Phase::Connected;
        let switched = {
            let watch = self.presence.lock().unwrap_or_else(|e| e.into_inner());
            watch.chat.as_ref().map(|(chat, _)| chat) != chat.as_ref()
        };
        let aliases = match (&chat, switched) {
            (Some(chat), true) => Some(
                self.archive
                    .chat_aliases(chat)
                    .await
                    .unwrap_or_else(|_| vec![chat.clone()]),
            ),
            _ => None,
        };
        let previous = {
            let mut watch = self.presence.lock().unwrap_or_else(|e| e.into_inner());
            if switched {
                *watch = Watch {
                    subscribed: watch.subscribed.take(),
                    subscribing: watch.subscribing,
                    ..Watch::default()
                };
                watch.chat = chat.clone().zip(aliases);
            }
            let wanted = chat.clone().map(|chat| (chat, connection));
            if watch.subscribing || watch.subscribed == wanted || !connected {
                return;
            }
            // What was known came from an earlier connection; the new subscription resends it.
            if watch
                .subscribed
                .as_ref()
                .is_some_and(|(_, at)| *at != connection)
            {
                watch.online = None;
                watch.last_seen = None;
                watch.activity = None;
            }
            watch.subscribing = true;
            watch.subscribed.clone()
        };
        let service = self.clone();
        tokio::spawn(async move {
            // The subscription in place after each step, kept if a later one fails.
            let mut current = previous;
            let result = async {
                let client = service.connected().await?;
                if let Some((previous, _)) = current.clone()
                    && Some(&previous) != chat.as_ref()
                {
                    client.presence().unsubscribe(&previous.parse()?).await?;
                    current = None;
                }
                if let Some(chat) = &chat {
                    client
                        .presence()
                        .subscribe(chat.parse::<whatsapp_rust::Jid>()?)
                        .await?;
                    current = Some((chat.clone(), connection));
                }
                anyhow::Ok(())
            }
            .await;
            let mut watch = service.presence.lock().unwrap_or_else(|e| e.into_inner());
            watch.subscribing = false;
            watch.subscribed = current;
            if let Err(error) = result {
                // A passing failure: the next desktop poll tries again.
                log::debug!("Presence subscription not updated yet: {error:#}");
            }
        });
    }

    /// Records a presence or typing update when it concerns the chat on screen.
    /// Returns whether it did.
    pub(crate) fn note_presence(&self, event: &Event) -> bool {
        let mut watch = self.presence.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            Event::Presence(update) if watch.matches(&update.from) => {
                let online = matches!(
                    update.status,
                    whatsapp_rust::wacore::types::presence::PresenceStatus::Available
                );
                watch.online = Some(online);
                if let Some(seen) = update.last_seen {
                    watch.last_seen = Some(seen.timestamp());
                } else if !online {
                    // Going offline with no time given: they hide when they were last seen.
                    watch.last_seen = None;
                }
                if !online {
                    watch.activity = None;
                }
                true
            }
            Event::ChatPresence(update)
                if !update.source.is_group
                    && !update.source.is_from_me
                    && watch.matches(&update.source.sender) =>
            {
                watch.activity = match update.state {
                    ChatActivity::Typing => Some(("typing", Instant::now())),
                    ChatActivity::RecordingAudio => Some(("recording", Instant::now())),
                    _ => None,
                };
                true
            }
            _ => false,
        }
    }

    pub(crate) fn chat_presence(&self, chat: &str) -> Option<ChatPresence> {
        self.presence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .view(chat)
    }
}
