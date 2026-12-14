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
    let mut ready = None;
    while targets.changed().await.is_ok() {
        loop {
            let Some(target) = targets.borrow_and_update().clone() else {
                break;
            };
            let channel = target.channel;
            if ready == Some(channel) {
                break;
            }
            ready = None;
            let config = config.clone();
            let send = emit.clone();
            let result = tokio::task::spawn_blocking(move || {
                let mut state = UpdateState::idle(channel);
                state.status = "checking".into();
                // A server version is only a hint. Download exclusively from
                // our release feed and verify against its checksum manifest.
                state.latest = target.latest;
                if !state.newer_than(env!("CARGO_PKG_VERSION")) {
                    state.latest = Some(target.current);
                }
                if !state.newer_than(env!("CARGO_PKG_VERSION")) {
                    state.latest = None;
                }
                send(state.clone());
                match check(&config, channel, true, |progress| {
                    state = progress;
                    send(state.clone());
                }) {
                    Ok(update) => update,
                    Err(error) => {
                        log::warn!("Desktop update check: {error:#}");
                        state.status = "error".into();
                        state
                    }
                }
            })
            .await;
            if let Ok(update) = result {
                if update.downloaded {
                    ready = Some(channel);
                }
                emit(update);
            }
            if ready.is_some() {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(300)) => {},
                changed = targets.changed() => if changed.is_err() { return; },
            }
        }
    }
}
