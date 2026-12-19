use super::{State, group, section, setting_select, target, toggle_row};
use crate::{
    desktop_notifications,
    settings::{NotificationSettings, NotificationTone as Tone},
    ui::{audio::PLAY, calling::VIDEO, locale, sidebar, view::*},
};
use rune::{El, Icon, icon, row};

pub(super) const TONES: [(Tone, &str); 7] = [
    (Tone::Silent, "Silent"),
    (Tone::System, "System default"),
    (Tone::Chime, "Chime"),
    (Tone::Pop, "Pop"),
    (Tone::Bell, "Bell"),
    (Tone::VoiceCall, "Classic ring"),
    (Tone::VideoCall, "Ripple"),
];

fn preview(tone: Tone) {
    if tone == Tone::System {
        // The OS may have an app-specific sound. Let the OS play it with a
        // neutral notification, only when the user explicitly requests it.
        desktop_notifications::show(
            "Brazap".into(),
            locale::tr("Notification preview"),
            String::new(),
            Some(tone),
            None,
        );
    } else {
        desktop_notifications::preview_sound(tone);
    }
}

fn tone_row(
    s: &State,
    layer: &mut Vec<El>,
    name: &'static str,
    glyph: &'static Icon,
    current: Tone,
    change: fn(&mut NotificationSettings, Tone),
) -> El {
    let options = TONES.map(|(_, label)| rune_kit::SelectOption::new(label, locale::tr(label)));
    let selected = TONES
        .iter()
        .find(|(tone, _)| *tone == current)
        .map(|(_, label)| *label);
    let select = setting_select(s, name, options, move |p, id| {
        if let Some((tone, _)) = TONES.iter().find(|(_, label)| *label == id) {
            change(&mut p.notifications, *tone);
        }
    })
    .current(selected)
    .width(locale::scale(168.0))
    .menu_width(locale::scale(196.0))
    .build(kit(), layer);
    // Demo profiles never register a native notification identity.
    let unavailable = current == Tone::Silent || (current == Tone::System && s.config.demo);
    let play = icon_button(&PLAY, "Preview sound", move |_, _| preview(current))
        .key(format!("preview-{name}"))
        .disabled(unavailable)
        .opacity(if unavailable { 0.4 } else { 1.0 })
        .label(locale::format(
            "Preview {sound}",
            &[("sound", locale::tr(name))],
        ))
        .focus_ring(1.5, 1.0, MINT);
    target(
        s,
        name,
        row()
            .center_y()
            .flex_wrap()
            .gap(12.0)
            .child(
                row()
                    .grow(1.0)
                    .gap(10.0)
                    .center_y()
                    .child(icon(glyph, 18.0).color(MUTED).a11y_hidden())
                    .child(title(locale::tr(name), 13.0).wrap()),
            )
            .child(row().center_y().gap(8.0).child(select).child(play)),
    )
}

pub(super) fn view(s: &State, body: El, layer: &mut Vec<El>) -> El {
    let n = &s.preferences.value.notifications;
    body.child(section(
        "Notifications",
        "Choose which notifications appear on this device.",
    ))
    .child(group([
        toggle_row(
            s,
            "Desktop notifications",
            "Show notifications for new messages and incoming calls.",
            n.enabled,
            |p| p.notifications.enabled = !p.notifications.enabled,
        ),
        toggle_row(
            s,
            "Notification previews",
            "Show caller names, senders and message text.",
            n.preview,
            |p| p.notifications.preview = !p.notifications.preview,
        ),
        toggle_row(
            s,
            "Notification sound",
            "Play a sound when a notification arrives.",
            n.sound,
            |p| p.notifications.sound = !p.notifications.sound,
        ),
    ]))
    .child(group([
        tone_row(
            s,
            layer,
            "Direct message tone",
            &CHAT,
            n.message_tone,
            |n, tone| n.message_tone = tone,
        ),
        tone_row(
            s,
            layer,
            "Group message tone",
            &sidebar::GROUP_ICON,
            n.group_tone,
            |n, tone| n.group_tone = tone,
        ),
        tone_row(
            s,
            layer,
            "Channel tone",
            &sidebar::CHANNEL,
            n.channel_tone,
            |n, tone| n.channel_tone = tone,
        ),
        tone_row(
            s,
            layer,
            "Voice call ringtone",
            &PHONE,
            n.voice_tone,
            |n, tone| n.voice_tone = tone,
        ),
        tone_row(
            s,
            layer,
            "Video call ringtone",
            &VIDEO,
            n.video_tone,
            |n, tone| n.video_tone = tone,
        ),
    ]))
    .child(
        label(
            locale::tr(if !n.enabled {
                "Notifications are off. You can still preview sounds."
            } else if !n.sound {
                "Notification sounds are off. You can still preview them."
            } else {
                "Check your system notification settings and Do Not Disturb if alerts don’t appear."
            }),
            11.0,
            MUTED,
        )
        .wrap(),
    )
}
