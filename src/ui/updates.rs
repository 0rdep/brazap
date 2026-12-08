use super::{Command, State, locale, view::*};
use rune::{El, Icon, LiveRegion, LoopSpec, el, icon, row};

const UPDATE: Icon = Icon {
    name: "install-update",
    view: 24.0,
    body: r#"<path d="M12 16V4m-4 4 4-4 4 4M5 15v5h14v-5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// The dock below the scrolling sidebar list, visible only for a newer release.
pub(super) fn footer(s: &State, reduced_motion: bool) -> Option<El> {
    let update = &s.snapshot.updates;
    let channel = s.snapshot.settings.update_channel;
    if update.channel != channel
        || (s.preferences.saving && s.preferences.value.update_channel != channel)
        || !update.newer_than(env!("CARGO_PKG_VERSION"))
    {
        return None;
    }
    let ready = update.ready_for(env!("CARGO_PKG_VERSION"));
    // Package-managed and read-only installs never download; they link to the release.
    let manual = update.manual && !ready;
    let downloading =
        !ready && !manual && (update.status == "downloading" || update.status == "checking");
    let action = if ready {
        "Update"
    } else if manual {
        "Download update"
    } else {
        "Retry update"
    };
    let status = locale::tr(if downloading {
        "Downloading update…"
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
        .help(if ready {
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
    if ready {
        button = button.on_press_tx(move |s: &mut State, tx| {
            match crate::updates::install(&s.config, channel) {
                Ok(()) => tx.quit(),
                Err(error) => {
                    log::warn!("Could not install update: {error:#}");
                    s.error = Some("Could not install the update. Try again.".into());
                }
            }
        });
    } else if manual {
        let url = update
            .release_url
            .clone()
            .unwrap_or_else(|| "https://github.com/0rdep/brazap/releases/latest".into());
        button = button.on_press_tx(move |s: &mut State, tx| {
            if let Err(error) = tx.open_url(&url) {
                s.error = Some(error.to_string());
            }
        });
    } else {
        button = button.on_press(|s: &mut State| {
            s.snapshot.updates.status = "downloading".into();
            let _ = s.tx.send(Command::Update);
        });
    }
    Some(footer.child(message).child(button))
}
