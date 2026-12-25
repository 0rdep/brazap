//! A connected desktop owns its installer, independent of the server OS.
use super::*;
use tokio::sync::watch;

#[derive(Clone, PartialEq)]
pub(crate) struct Target {
    channel: UpdateChannel,
    instance: Option<String>,
    current: String,
    latest: Option<String>,
}

impl Target {
    pub(crate) fn observe(
        tx: &watch::Sender<Option<Self>>,
        snapshot: &crate::model::Snapshot,
        reconnect: bool,
    ) {
        let next = Self {
            channel: snapshot.settings.update_channel,
            instance: snapshot.server_instance.clone(),
            current: snapshot.updates.current.clone(),
            latest: snapshot.updates.latest.clone(),
        };
        tx.send_if_modified(|target| {
            if !reconnect && target.as_ref() == Some(&next) {
                return false;
            }
            *target = Some(next);
            true
        });
    }
}

pub(crate) async fn follow(
    config: Config,
    mut targets: watch::Receiver<Option<Target>>,
    emit: impl Fn(UpdateState) + Send + Sync + 'static,
) {
    let emit = std::sync::Arc::new(emit);
    let cache = std::sync::Arc::new(Mutex::new(ReleaseCache::default()));
    let mut ready = None;
    let mut published = None;
    while targets.changed().await.is_ok() {
        let mut requested = true;
        loop {
            let target = {
                let target = targets.borrow_and_update();
                // The timer can win over a retry that arrived with it.
                requested |= target.has_changed();
                target.clone()
            };
            let Some(target) = target else {
                break;
            };
            let channel = target.channel;
            if ready == Some(channel) {
                break;
            }
            ready = None;
            let config = config.clone();
            let cache = cache.clone();
            let emit = emit.clone();
            let mut last = published.take();
            let result = tokio::task::spawn_blocking(move || {
                let mut send = |state: &UpdateState| {
                    if last.as_ref() != Some(state) {
                        last = Some(state.clone());
                        emit(state.clone());
                    }
                };
                let mut state = UpdateState::idle(channel);
                // A new server revision triggers a check. Only the desktop's
                // own published package can populate its update offer.
                if requested {
                    state.status = "checking".into();
                    send(&state);
                }
                let update = match check(&config, &cache, channel, true, |progress| {
                    state = progress;
                    send(&state);
                }) {
                    Ok(update) => update,
                    Err(error) => {
                        log::warn!("Desktop update check: {error:#}");
                        state.status = "error".into();
                        state
                    }
                };
                send(&update);
                (update.downloaded, last)
            })
            .await;
            if let Ok((downloaded, last)) = result {
                if downloaded {
                    ready = Some(channel);
                }
                published = last;
            }
            if ready.is_some() {
                break;
            }
            requested = tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(300)) => false,
                changed = targets.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    true
                }
            };
        }
    }
}
