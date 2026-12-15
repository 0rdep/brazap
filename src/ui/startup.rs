use super::{State, locale, view::*};
use crate::model::Phase;
use rune::{Align, Easing, El, LoopSpec, col, el};
use serde_json::json;

/// build.rs prefixes each embedded RGBA image with its two little-endian dimensions.
pub(super) fn embedded_pixels(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let (dimensions, pixels) = bytes.split_at(8);
    let width = u32::from_le_bytes(dimensions[..4].try_into().unwrap());
    let height = u32::from_le_bytes(dimensions[4..].try_into().unwrap());
    (width, height, pixels.to_vec())
}

// A complete out-and-back curve: identical end positions make the loop seamless.
const FLOAT: Easing = Easing::Piecewise(&[
    [0.0, 0.0],
    [0.0625, 0.0381],
    [0.125, 0.1464],
    [0.1875, 0.3087],
    [0.25, 0.5],
    [0.3125, 0.6913],
    [0.375, 0.8536],
    [0.4375, 0.9619],
    [0.5, 1.0],
    [0.5625, 0.9619],
    [0.625, 0.8536],
    [0.6875, 0.6913],
    [0.75, 0.5],
    [0.8125, 0.3087],
    [0.875, 0.1464],
    [0.9375, 0.0381],
    [1.0, 0.0],
]);

pub(super) fn loading(s: &State) -> bool {
    !s.authenticated
        && !s.connection.open
        && s.sync_id.is_none()
        && ((s.startup_error.is_some() && s.qr.is_none())
            || s.snapshot.connection.initial_sync
            || (!s.phone_mode && s.qr.is_none()))
}

pub(super) fn sync_art(s: &mut State) -> bool {
    if !loading(s) || failure(s).is_some() {
        let changed = !s.startup_art.is_empty();
        s.startup_art.clear();
        return changed;
    }
    if !s.startup_art.is_empty() {
        return false;
    }
    let Some(cache) = &s.image_cache else {
        return false;
    };
    for bytes in [
        include_bytes!(concat!(env!("OUT_DIR"), "/startup-paper-plane.rgba")).as_slice(),
        include_bytes!(concat!(env!("OUT_DIR"), "/startup-envelope.rgba")).as_slice(),
        include_bytes!(concat!(env!("OUT_DIR"), "/startup-chat-bubble.rgba")).as_slice(),
        include_bytes!(concat!(env!("OUT_DIR"), "/startup-phone.rgba")).as_slice(),
        include_bytes!(concat!(env!("OUT_DIR"), "/startup-voice-note.rgba")).as_slice(),
        include_bytes!(concat!(env!("OUT_DIR"), "/startup-photo.rgba")).as_slice(),
    ] {
        let (width, height, pixels) = embedded_pixels(bytes);
        s.startup_art.push(cache.rgba(width, height, pixels));
    }
    !s.startup_art.is_empty()
}

pub(super) fn failure(s: &State) -> Option<&str> {
    let connection = &s.snapshot.connection;
    s.startup_error.as_deref().or_else(|| {
        (connection.phase == Phase::Error)
            .then_some(connection.notice.as_deref())
            .flatten()
    })
}

fn recovery(s: &State, error: &str) -> El {
    let remote = error == super::SSH_LOAD_ERROR;
    let heading = locale::tr(if remote {
        "Server unavailable"
    } else {
        "Could not connect"
    });
    let detail = locale::tr(if remote {
        "Brazap will retry automatically. Check your network or wait for the server to restart."
    } else {
        error
    });
    let mut panel = col()
        .key("startup-error")
        .w(420.0)
        .padding(28.0)
        .gap(16.0)
        .center_y()
        .radius(22.0)
        .fill(PANEL)
        .border(1.0, BORDER)
        .child(
            logo(s, 64.0)
                .matched(BRAND_HERO)
                .motion(rune::tok::motion::REFLOW),
        )
        .child(
            title(heading.clone(), 22.0)
                .w_full()
                .align(Align::Center)
                .wrap()
                .role("alert")
                .live_region(rune::LiveRegion::Assertive)
                .label(format!("{heading}. {detail}")),
        );
    if remote && let Some(address) = s.config.connect.as_deref() {
        panel = panel.child(
            label(address.trim_start_matches("wss://"), 13.0, MINT)
                .w_full()
                .align(Align::Center)
                .wrap_anywhere(),
        );
    }
    panel = panel
        .child(
            label(detail, 14.0, MUTED)
                .w_full()
                .align(Align::Center)
                .wrap(),
        )
        .child(
            button("Try again", |s, _| {
                if s.startup_error.take().is_some() {
                    let _ = s.tx.send(super::Command::Refresh);
                } else {
                    s.tool("reconnect", json!({}));
                }
            })
            .w_full(),
        );
    if s.config.connect.is_some() {
        panel = panel.child(
            secondary("Connection mode", super::preferences::edit_connection)
                .w_full()
                .align(Align::Center),
        );
    }
    el().key("startup-recovery")
        .w_full()
        .h_full()
        .center()
        .child(panel)
}

pub(super) fn view(s: &State, reduced_motion: bool) -> El {
    if let Some(error) = failure(s) {
        return recovery(s, error);
    }
    let mut sky = el().key("startup-scene").size(600.0, 460.0);
    // Native presentation tracks share Rune's clock and stop under reduced
    // motion. They only exist during startup; the chat view has no idle loop.
    // Small independent flight paths keep layer allocations bounded. The
    // transparent artwork is loaded only during startup, at display scale.
    for (i, (art, x, y, size, period)) in [
        (0, 28.0, 30.0, 104.0, 5.6),
        (1, 276.0, -30.0, 72.0, 7.2),
        (2, 500.0, 60.0, 92.0, 8.4),
        (3, 10.0, 332.0, 76.0, 6.0),
        (4, 286.0, 408.0, 68.0, 7.8),
        (5, 500.0, 340.0, 92.0, 6.6),
    ]
    .into_iter()
    .enumerate()
    {
        let Some(image) = s.startup_art.get(art) else {
            continue;
        };
        let picture = el()
            .size(size, size)
            .opacity(0.38)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fit);
        let flight = el()
            .key(format!("loading-doodle-{i}"))
            .absolute(x, y)
            .size(size, size);
        sky = sky.child(if reduced_motion {
            flight.child(picture)
        } else {
            let (from, to) = if i % 2 == 0 {
                ([-0.45, 0.3], [0.45, -0.3])
            } else {
                ([0.35, -0.3], [-0.35, 0.3])
            };
            flight
                .looping(LoopSpec::slide(period, from, to).easing(FLOAT))
                .child(picture)
        });
    }
    let brand = col()
        .key("startup-brand")
        .center()
        .gap(16.0)
        .child(
            logo(s, 112.0)
                .key("startup-logo")
                .matched(BRAND_HERO)
                .motion(rune::tok::motion::REFLOW),
        )
        // The wordmark is branding, like the logo: loading the user's text-size
        // preference must not resize it just before the QR screen replaces it.
        .child(
            rune::text("brazap")
                .key("startup-wordmark")
                .font(rune::TextStyle::new(30.0, 620.0).family(rune::Family::Named("Inter")))
                .color(INK),
        );
    sky = sky.child(el().w_full().h_full().center().child(brand));
    el().key("loading-screen")
        .w_full()
        .h_full()
        .center()
        .child(sky)
}
