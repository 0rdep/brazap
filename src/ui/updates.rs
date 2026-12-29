use super::{Command, State, locale, view::*};
use rune::{El, Icon, LiveRegion, LoopSpec, Tx, el, icon, row};
use std::time::{Duration, Instant};

const UPDATE: Icon = Icon {
    name: "install-update",
    view: 24.0,
    body: r#"<path d="M12 16V4m-4 4 4-4 4 4M5 15v5h14v-5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

const DOWNLOAD_ARROW: Icon = Icon {
    name: "update-download-arrow",
    view: 24.0,
    body: r#"<path d="M12 3v12m-5-5 5 5 5-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const TRAY: Icon = Icon {
    name: "update-download-tray",
    view: 24.0,
    body: r#"<path d="M3 16v3a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

fn progress_icon(reduced_motion: bool) -> El {
    let mut arrow = icon(&DOWNLOAD_ARROW, 18.0).color(MINT);
    if !reduced_motion {
        arrow = arrow.looping(LoopSpec::slide(1.15, [0.0, -0.10], [0.0, 0.10]).fps(24.0));
    }
    el().size(18.0, 18.0)
        .a11y_hidden()
        .child(icon(&TRAY, 18.0).color(MINT).absolute(0.0, 0.0))
        .child(arrow)
}

pub(super) struct Pending {
    instance: String,
    pub(super) version: String,
    channel: crate::updates::UpdateChannel,
    desktop: bool,
    deadline: Instant,
    refresh: Instant,
}

const UNCONFIRMED: &str =
    "Could not confirm the server update. Check the connection and try again.";

// Keep using the normal authenticated sync path. No extra socket or second
// install request is necessary even if the restart cut off the response.
pub(super) fn poll_server(s: &mut State, tx: &mut Tx) -> bool {
    let Some(pending) = &mut s.updating_server else {
        return false;
    };
    let now = Instant::now();
    if now >= pending.deadline {
        s.updating_server = None;
        s.error = Some(UNCONFIRMED.into());
        return true;
    }
    if now >= pending.refresh {
        let _ = s.tx.send(Command::Refresh);
        pending.refresh = now + Duration::from_secs(3);
    }
    tx.wake_after(pending.refresh.min(pending.deadline) - now);
    false
}

pub(super) fn confirm_server(
    s: &mut State,
    snapshot: &crate::model::Snapshot,
    tx: &mut Tx,
) -> bool {
    let Some(pending) = &s.updating_server else {
        return false;
    };
    if snapshot
        .server_instance
        .as_ref()
        .is_none_or(|id| id == &pending.instance)
    {
        return false;
    }
    let pending = s.updating_server.take().unwrap();
    if Instant::now() >= pending.deadline
        || snapshot.updates.current != pending.version
        || snapshot.settings.update_channel != pending.channel
        || snapshot.updates.channel != pending.channel
    {
        s.error = Some(UNCONFIRMED.into());
    } else if pending.desktop {
        install(s, tx, pending.channel, Some(&pending.version));
    }
    true
}

/// The dock below the scrolling sidebar list, visible only for a newer release.
pub(super) fn footer(s: &State, reduced_motion: bool) -> Option<El> {
    let server = &s.snapshot.updates;
    let channel = s.snapshot.settings.update_channel;
    if s.preferences.saving && s.preferences.value.update_channel != channel {
        return None;
    }
    let remote = s.config.connect.is_some();
    let local = if remote {
        s.desktop_update.as_ref()
    } else {
        Some(server)
    };
    let local = local.filter(|u| u.channel == channel && u.newer_than(env!("CARGO_PKG_VERSION")));
    let server_new = remote && server.channel == channel && server.newer_than(&server.current);
    let waiting_for_server = remote
        && server.channel == channel
        && ((server_new && matches!(server.status.as_str(), "downloading" | "restarting"))
            || (server.status == "checking"
                && local.is_some_and(|u| u.newer_than(&server.current))));
    let waiting_for_desktop = remote
        && s.desktop_update
            .as_ref()
            .is_none_or(|u| u.channel != channel || u.status == "checking")
        && !s.config.demo;
    let server_ready = server_new && server.server_ready == Some(true);
    let ready = local.is_some_and(|u| u.ready_for(env!("CARGO_PKG_VERSION")));
    let both = server_ready && ready && local.is_some_and(|u| u.latest == server.latest);
    let server_only =
        server_ready && !both && (ready || local.is_none_or(|u| u.manual || u.status == "error"));
    let update = if s.updating_server.is_some() || server_only || (local.is_none() && server_new) {
        server
    } else if remote && local.is_none() && server.server_ready.is_none() {
        // Older servers have no install method. Use the local release
        // metadata to offer their administrator a manual upgrade.
        s.desktop_update
            .as_ref()
            .filter(|u| u.channel == channel && u.newer_than(&server.current))?
    } else {
        local?
    };
    let install_server = both || server_only;
    let manual = !install_server
        && if local.is_none() {
            server.server_manual || server.server_ready.is_none()
        } else {
            update.manual && !ready
        };
    let downloading = s.updating_server.is_some()
        || s.installing_update
        || waiting_for_server
        || waiting_for_desktop
        || (!install_server
            && !ready
            && !manual
            && matches!(
                update.status.as_str(),
                "downloading" | "checking" | "restarting"
            ));
    let action = if both {
        "Update both"
    } else if server_only {
        "Update server"
    } else if ready {
        "Restart and update"
    } else if manual {
        "Download update"
    } else {
        "Retry update"
    };
    let status = locale::tr(if s.updating_server.is_some() {
        "Restarting server…"
    } else if s.installing_update {
        "Installing update…"
    } else if downloading {
        "Downloading update…"
    } else if both {
        "Desktop and server"
    } else if server_only && local.is_some_and(|u| u.manual) {
        "Updates only the server"
    } else if server_only || local.is_none() {
        "Server update"
    } else {
        "Update available"
    });
    let compact = compact(s);
    let footer = row()
        .key("sidebar-update-footer")
        .w_full()
        .px(if compact { 8.0 } else { 12.0 })
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(MINT.alpha(0.065))
        .border_sides([1.0, 0.0, 0.0, 0.0], MINT.alpha(0.18));
    let message = title(status.clone(), 11.0)
        .role("status")
        .label(status)
        .live_region(LiveRegion::Polite)
        .grow(1.0)
        .min_w(0.0)
        .wrap();
    if downloading {
        return Some(footer.child(progress_icon(reduced_motion)).child(message));
    }
    let mut button = row()
        .key("sidebar-update")
        .min_h(locale::scale(28.0))
        .max_w(s.sidebar.width() * 0.52)
        .px(6.0)
        .py(3.0)
        .gap(4.0)
        .center_y()
        .radius(7.0)
        .fill(MINT.alpha(0.12))
        .border(1.0, MINT.alpha(0.32))
        .hover(MINT.alpha(0.2))
        .focus_ring(1.5, 1.0, MINT)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .press_on_return()
        .label(locale::tr(action))
        .help(if both && crate::updates::asks_password() {
            locale::tr(
                "After the server restarts, your system will ask for your password to update this device’s app.",
            )
        } else if both {
            locale::tr(
                "Brazap will restart this device’s app after it reconnects to the updated server.",
            )
        } else if server_only && local.is_some_and(|u| u.manual) {
            locale::tr(
                "The server will restart. This device’s app must be updated separately.",
            )
        } else if install_server {
            locale::tr(
                "The server will restart. Other devices will reconnect and offer the update.",
            )
        } else if ready && crate::updates::asks_password() {
            locale::format(
                "Your system will ask for your password to install Brazap {version}.",
                &[("version", update.latest.clone().unwrap_or_default())],
            )
        } else if ready {
            locale::format(
                "Restart to install Brazap {version}.",
                &[("version", update.latest.clone().unwrap_or_default())],
            )
        } else if manual {
            locale::format(
                "Brazap {version} is available. Download it from the release page.",
                &[("version", update.latest.clone().unwrap_or_default())],
            )
        } else {
            locale::tr(action)
        })
        .child(icon(&UPDATE, 14.0).color(MINT).a11y_hidden())
        .child(
            label(locale::tr(action), 11.0, MINT)
                .shrink()
                .wrap()
                .a11y_hidden(),
        );
    if install_server {
        let version = server.latest.clone()?;
        let instance = s.snapshot.server_instance.clone()?;
        button = button.on_press_tx(move |s: &mut State, tx| {
            if s.updating_server.is_none()
                && s.tx.send(Command::UpdateServer(version.clone())).is_ok()
            {
                let now = Instant::now();
                if matches!(
                    s.error.as_deref(),
                    Some(
                        UNCONFIRMED
                            | super::SSH_LOAD_ERROR
                            | "Could not update the server. Try again."
                    )
                ) {
                    s.error = None;
                }
                s.updating_server = Some(Pending {
                    instance: instance.clone(),
                    version: version.clone(),
                    channel,
                    desktop: both,
                    deadline: now + Duration::from_secs(120),
                    refresh: now + Duration::from_secs(2),
                });
                tx.wake_after(Duration::from_secs(2));
            }
        });
    } else if ready {
        button = button.on_press_tx(restart);
    } else if manual {
        let url = format!(
            "https://github.com/0rdep/brazap/releases/tag/v{}",
            update.latest.as_deref()?
        );
        button = button.on_press_tx(move |s: &mut State, tx| {
            if let Err(error) = tx.open_url(&url) {
                s.error = Some(error.to_string());
            }
        });
    } else {
        button = button.on_press(|s: &mut State| {
            if let Some(local) = &mut s.desktop_update {
                local.status = "checking".into();
            } else {
                s.snapshot.updates.status = "downloading".into();
            }
            let _ = s.tx.send(Command::Update);
        });
    }
    Some(footer.child(message).child(button))
}

pub(super) fn restart(s: &mut State, tx: &mut Tx) {
    install(s, tx, s.snapshot.settings.update_channel, None);
}

fn install(
    s: &mut State,
    tx: &mut Tx,
    channel: crate::updates::UpdateChannel,
    expected: Option<&str>,
) {
    if !crate::updates::asks_password() {
        let result = crate::updates::install(&s.config, channel, expected, "");
        finish_install(s, tx, result);
        return;
    }
    if s.installing_update {
        return;
    }
    let Some(app) = s.wake.lock().ok().and_then(|wake| wake.app.clone()) else {
        return;
    };
    // The password prompt can stay open for minutes. Its own thread keeps the app usable,
    // and quitting meanwhile does not wait for it.
    let config = s.config.clone();
    let expected = expected.map(str::to_owned);
    let prompt = locale::tr("Enter your password to update Brazap.");
    let started = std::thread::Builder::new()
        .name("package update".into())
        .spawn(move || {
            let result = crate::updates::install(&config, channel, expected.as_deref(), &prompt);
            app.update_if(move |s, tx| {
                s.installing_update = false;
                finish_install(s, tx, result);
                true
            });
        });
    match started {
        Ok(_) => s.installing_update = true,
        Err(error) => finish_install(s, tx, Err(error.into())),
    }
}

fn finish_install(s: &mut State, tx: &mut Tx, result: anyhow::Result<crate::updates::Installing>) {
    use crate::updates::Installing;
    match result {
        Ok(Installing::Restarting) => tx.quit(),
        Ok(Installing::Dismissed) => {}
        Ok(Installing::Command(command)) => {
            tx.copy_rich(rune::ClipboardContent::new(command));
            s.error = Some(
                "Could not ask for your password. The install command was copied. Paste it into a terminal."
                    .into(),
            );
        }
        Err(error) => {
            log::warn!("Could not install update: {error:#}");
            s.error = Some("Could not install the update. Try again.".into());
        }
    }
}
