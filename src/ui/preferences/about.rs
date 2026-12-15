use super::{BORDER, INK, MINT, MUTED, State, card, label, logo, title};
use crate::{ui::locale, updates::UpdateChannel};
use rune::{Color, El, col, el, row, tok::motion};
use rune_kit::headless::RadioItem;

pub(super) fn view(s: &State, width: f32) -> El {
    let version = locale::format(
        "Version {version}",
        &[("version", env!("CARGO_PKG_VERSION").into())],
    );
    let identity = card(
        row().center_y().gap(16.0).child(logo(s, 58.0)).child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(
                    row()
                        .flex_wrap()
                        .center_y()
                        .gap(8.0)
                        .child(title("Brazap", 25.0))
                        .child(badge(version)),
                )
                .child(
                    label(
                        locale::tr(
                            "A native WhatsApp client with a local MCP server for your agents.",
                        ),
                        12.0,
                        MUTED,
                    )
                    .wrap(),
                ),
        ),
    );
    let channel = s.preferences.value.update_channel;
    let channels = [UpdateChannel::Main, UpdateChannel::Dev];
    let container = if width < locale::scale(480.0) {
        col()
    } else {
        row()
    };
    let options = super::choices("Update channel")
        .container(container.w_full().gap(8.0))
        .selected_opt(channels.iter().position(|c| *c == channel))
        .items(channels.map(|choice| channel_option(choice, channel)))
        .on_select(move |s: &mut State, index, _| {
            s.edit_preferences(|settings| settings.update_channel = channels[index])
        })
        .build();
    let updates = card(
        col()
            .gap(12.0)
            .child(title(locale::tr("Update channel"), 17.0).wrap())
            .children(s.config.connect.is_some().then(|| label(locale::format(
                "Server {version} shares the update channel, privacy, storage, speech model and MCP. Appearance, notifications and the transcribe again button stay on this device.",
                &[("version",s.snapshot.updates.current.clone())]
            ), 11.0, MUTED).wrap()))
            .child(options)
            .child(
                label(update_status(s, channel), 11.0, MUTED)
                    .wrap()
                    .role("status")
                    .live_region(rune::LiveRegion::Polite),
            ),
    );
    let mut links = row().flex_wrap().gap(8.0);
    for (name, url) in [
        ("Source code", "https://github.com/0rdep/brazap"),
        ("Rune", "https://github.com/anomalyco/rune"),
        ("whatsapp-rust", "https://github.com/oxidezap/whatsapp-rust"),
        ("Twemoji · CC BY 4.0", "https://github.com/jdecked/twemoji"),
        ("Unicode · CLDR", "https://www.unicode.org/license.txt"),
    ] {
        links = links.child(link(name, url));
    }
    col()
        .key("about-page")
        .w_full()
        .gap(14.0)
        .child(identity)
        .child(super::target(s, "Update channel", updates))
        .child(super::target(
            s,
            "Project and credits",
            card(
                col()
                    .gap(10.0)
                    .child(title(locale::tr("Project and credits"), 15.0).wrap())
                    .child(links)
                    .child(
                        label(
                            locale::tr(
                                "MIT · Independent project; not affiliated with WhatsApp or Meta.",
                            ),
                            11.0,
                            MUTED,
                        )
                        .wrap(),
                    ),
            ),
        ))
}

fn badge(text: String) -> El {
    label(text, 10.0, MUTED)
        .px(7.0)
        .py(4.0)
        .radius(6.0)
        .fill(Color::WHITE.alpha(0.055))
        .border(1.0, BORDER)
}

fn channel_option(channel: UpdateChannel, current: UpdateChannel) -> RadioItem {
    let (id, name, description) = match channel {
        UpdateChannel::Main => ("main", "Stable", "Stable releases only."),
        UpdateChannel::Dev => ("dev", "Testing", "Preview builds may be less stable."),
    };
    let selected = channel == current;
    let dot = el()
        .size(16.0, 16.0)
        .center()
        .radius(8.0)
        .border(1.0, if selected { MINT } else { MUTED })
        .child(el().size(7.0, 7.0).radius(4.0).fill(if selected {
            MINT
        } else {
            Color::TRANSPARENT
        }));
    let content = row()
        .key(format!("update-channel-{id}"))
        .w_full()
        .shrink()
        .grow(1.0)
        .gap(10.0)
        .center_y()
        .child(dot)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(
                    row()
                        .flex_wrap()
                        .center_y()
                        .gap(8.0)
                        .child(title(locale::tr(name), 13.0))
                        .child(badge(id.into())),
                )
                .child(label(locale::tr(description), 12.0, MUTED).wrap()),
        );
    RadioItem::new(id, locale::tr(name))
        .description(locale::tr(description))
        .visual(super::option_surface(content, selected).py(12.0))
}

fn update_status(s: &State, channel: UpdateChannel) -> String {
    let update = s.desktop_update.as_ref().unwrap_or(&s.snapshot.updates);
    if update.channel != channel {
        return locale::tr("Checking for updates…");
    }
    if update.newer_than(env!("CARGO_PKG_VERSION")) {
        return locale::format(
            "Version {version} is available in the sidebar.",
            &[("version", update.latest.clone().unwrap_or_default())],
        );
    }
    locale::tr(match (update.status.as_str(), channel) {
        ("unpublished", UpdateChannel::Dev) => "No test builds have been published yet.",
        ("checking", _) => "Checking for updates…",
        ("error", _) => "Could not check for updates.",
        ("up_to_date", _) => "No newer version on this channel.",
        _ => "Switching channels only offers newer versions.",
    })
}

fn link(name: &str, url: &'static str) -> El {
    label(locale::tr(name), 11.0, INK)
        .px(10.0)
        .py(6.0)
        .radius(7.0)
        .border(1.0, BORDER)
        .hover(MINT.alpha(0.09))
        .motion(motion::SNAPPY)
        .cursor(rune::Cursor::Pointer)
        .role("link")
        .label(locale::tr(name))
        .focusable(true)
        .focus_ring(1.0, -1.0, MINT)
        .on_press_tx(move |s: &mut State, tx| {
            if let Err(error) = tx.open_url(url) {
                s.preferences.error = Some(error.to_string());
            }
        })
}
