//! When a message's media may be requested from the phone again.
//!
//! A failed request can hold a download slot for a minute, and chats ask for their photos
//! each time they open. Kept in memory only, and never applied to what the user asks for.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const LIMIT: usize = 1024;

/// Why the phone did not provide expired media again.
#[derive(Clone, Copy, Debug)]
pub(crate) enum RecoveryError {
    /// The phone no longer has it.
    NotFound,
    /// The phone answered with another failure.
    Failed,
    /// The request was refused or timed out.
    Unanswered,
    /// The request could not be made or was cut short, which says nothing about the media.
    Interrupted,
}

impl RecoveryError {
    fn wait(self) -> Option<Duration> {
        match self {
            Self::NotFound => Some(Duration::from_secs(6 * 60 * 60)),
            Self::Failed | Self::Unanswered => Some(Duration::from_secs(10 * 60)),
            Self::Interrupted => None,
        }
    }
}

impl std::fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotFound => {
                "WhatsApp could not restore this attachment. It may no longer be available on your phone."
            }
            Self::Failed => {
                "WhatsApp could not restore this attachment. Try again with your phone online."
            }
            Self::Unanswered | Self::Interrupted => {
                "Could not renew this attachment's download link. Keep WhatsApp online on your phone and try again."
            }
        })
    }
}

impl std::error::Error for RecoveryError {}

/// The chat and sender a message is stored under, and its ID.
pub(crate) type Key = (String, String, String);

#[derive(Default)]
pub(crate) struct MediaRetry(Mutex<HashMap<Key, Instant>>);

impl MediaRetry {
    fn entries(&self) -> MutexGuard<'_, HashMap<Key, Instant>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether any entry has this message ID, to avoid looking up the stored source.
    pub(crate) fn tracks(&self, id: &str) -> bool {
        self.entries().keys().any(|key| key.2 == id)
    }

    pub(crate) fn waits(&self, key: &Key, now: Instant) -> bool {
        self.entries().get(key).is_some_and(|until| *until > now)
    }

    pub(crate) fn failed(&self, key: Key, error: RecoveryError, now: Instant) {
        let Some(wait) = error.wait() else { return };
        let mut entries = self.entries();
        entries.retain(|_, until| *until > now);
        if entries.len() >= LIMIT
            && !entries.contains_key(&key)
            && let Some(first) = entries
                .iter()
                .min_by_key(|(_, until)| **until)
                .map(|(key, _)| key.clone())
        {
            entries.remove(&first);
        }
        entries.insert(key, now + wait);
    }

    pub(crate) fn recovered(&self, key: &Key) {
        self.entries().remove(key);
    }

    pub(crate) fn clear(&self) {
        self.entries().clear();
    }
}
