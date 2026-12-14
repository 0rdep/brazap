use super::{Command, State, locale, view::*};
use rune::{El, Icon, LiveRegion, LoopSpec, Tx, icon, row};

const UPDATE: Icon = Icon {
    name: "install-update",
    view: 24.0,
    body: r#"<path d="M12 16V4m-4 4 4-4 4 4M5 15v5h14v-5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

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
        server_ready && !both && local.is_none_or(|u| u.manual || u.status == "error");
    let update = if server_only || (local.is_none() && server_new) {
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
    let downloading = s.updating_server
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
    let status = locale::tr(if s.updating_server {
        "Restarting server…"
    } else if downloading {
        "Downloading update…"
    } else if both {
        "Desktop and server"
    } else if server_only || local.is_none() {
        "Server update"
    } else {
        "Update available"
    });
    let compact = compact(s);
    let mut glyph = icon(&UPDATE, 14.0).color(MINT).a11y_hidden();
    if downloading && !reduced_motion {
        glyph = glyph.looping(LoopSpec::rotation(1.6));
    }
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
        return Some(footer.child(glyph).child(message));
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
        .help(if install_server {
            locale::tr(
                "The server will restart. Other devices will reconnect and offer the update.",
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
        .child(glyph)
        .child(
            label(locale::tr(action), 11.0, MINT)
                .shrink()
                .wrap()
                .a11y_hidden(),
        );
    if install_server {
        let version = server.latest.clone()?;
        button = button.on_press(move |s: &mut State| {
            if !s.updating_server {
                s.updating_server =
                    s.tx.send(Command::UpdateServer(version.clone(), both))
                        .is_ok();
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
    match crate::updates::install(&s.config, s.snapshot.settings.update_channel) {
        Ok(()) => tx.quit(),
        Err(error) => {
            log::warn!("Could not install update: {error:#}");
            s.error = Some("Could not install the update. Try again.".into());
        }
    }
}
