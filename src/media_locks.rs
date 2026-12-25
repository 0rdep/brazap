//! Lets simultaneous requests for the same media share one download.

use crate::media_retry::Key;
use anyhow::{Error, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

/// Held during a download. Contains its error, outermost message first, once it fails.
type Attempt = tokio::sync::Mutex<Option<Vec<String>>>;

#[derive(Default)]
pub(crate) struct MediaLocks(Mutex<HashMap<Key, Weak<Attempt>>>);

impl MediaLocks {
    fn attempt(&self, key: &Key) -> Arc<Attempt> {
        let mut attempts = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(attempt) = attempts.get(key).and_then(Weak::upgrade) {
            return attempt;
        }
        attempts.retain(|_, attempt| attempt.strong_count() > 0);
        let attempt = Arc::default();
        attempts.insert(key.clone(), Arc::downgrade(&attempt));
        attempt
    }

    /// Runs `fetch` unless `stored` finds the media once any download in progress ends.
    /// If that download fails, whoever was waiting for it gets its error, because trying
    /// again in turn would add up their timeouts. If it is cancelled, the next one fetches.
    pub(crate) async fn run<T>(
        &self,
        key: Key,
        stored: impl Future<Output = Result<Option<T>>>,
        fetch: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let attempt = self.attempt(&key);
        let mut failure = attempt.lock().await;
        if let Some(media) = stored.await? {
            return Ok(media);
        }
        if let Some(messages) = &*failure {
            let mut messages = messages.iter().rev().cloned();
            let cause = Error::msg(messages.next().unwrap_or_default());
            return Err(messages.fold(cause, Error::context));
        }
        let result = fetch.await;
        if let Err(error) = &result {
            *failure = Some(error.chain().map(ToString::to_string).collect());
            // Later requests start a new attempt.
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        result
    }
}
