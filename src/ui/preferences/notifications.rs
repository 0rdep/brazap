use super::{State, group, section, setting_select, target, toggle_row};
use crate::{
    desktop_notifications,
    model::ChatKind,
    settings::{NotificationSettings, NotificationTone as Tone, SoundEvent},
    ui::{audio::PLAY, calling::VIDEO, locale, sidebar, view::*},
};
use rune::{El, Icon, col, icon, row};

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

fn tone_label(tone: Tone) -> &'static str {
    TONES.iter().find(|(t, _)| *t == tone).unwrap().1
}

fn tone_row(
    s: &State,
    layer: &mut Vec<El>,
    name: &'static str,
    glyph: &'static Icon,
    current: Tone,
    change: fn(&mut NotificationSettings, Tone),
) -> El {
    target(
        s,
        name,
        sound_field(
            s,
            layer,
            name,
            glyph,
            Some(current),
            None,
            move |n, tone| {
                if let Some(tone) = tone {
                    change(n, tone);
                }
            },
        ),
    )
}

fn sound_field(
    s: &State,
    layer: &mut Vec<El>,
    name: &'static str,
    glyph: &'static Icon,
    selected: Option<Tone>,
    default: Option<Tone>,
    change: impl Fn(&mut NotificationSettings, Option<Tone>) + Clone + 'static,
) -> El {
    let inherited = default.map(|tone| {
        rune_kit::SelectOption::new(
            "inherit",
            locale::format(
                "Default · {tone}",
                &[("tone", locale::tr(tone_label(tone)))],
            ),
        )
    });
    let options = inherited
        .into_iter()
        .chain(TONES.map(|(_, label)| rune_kit::SelectOption::new(label, locale::tr(label))));
    let select = setting_select(s, name, options, move |p, id| {
        if id == "inherit" {
            change(&mut p.notifications, None);
        } else if let Some((tone, _)) = TONES.iter().find(|(_, label)| *label == id) {
            change(&mut p.notifications, Some(*tone));
        }
    })
    .current(Some(selected.map(tone_label).unwrap_or("inherit")))
    .width(locale::scale(if default.is_some() { 244.0 } else { 168.0 }))
    .menu_width(locale::scale(if default.is_some() { 260.0 } else { 196.0 }))
    .build(kit(), layer);
    let current = selected.or(default).unwrap_or(Tone::Silent);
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
        .child(row().center_y().gap(8.0).child(select).child(play))
}

pub(in crate::ui) fn chat_sounds(s: &State, chat: &str, layer: &mut Vec<El>) -> El {
    let n = &s.preferences.value.notifications;
    let mut body = col()
        .gap(10.0)
        .child(title(locale::tr("Sounds on this device"), 14.0));
    for (event, name, glyph) in [
        (SoundEvent::Message, "Messages", &CHAT),
        (SoundEvent::Voice, "Voice calls", &PHONE),
        (SoundEvent::Video, "Video calls", &VIDEO),
    ] {
        if event != SoundEvent::Message && ChatKind::of_jid(chat) != ChatKind::Chats {
            continue;
        }
        let jid = chat.to_owned();
        body = body.child(sound_field(
            s,
            layer,
            name,
            glyph,
            n.custom_tone(chat, event),
            Some(n.category_tone(chat, event)),
            move |n, tone| n.set_custom_tone(&jid, event, tone),
        ));
    }
    if let Some(error) = &s.preferences.error {
        body = body.child(label(locale::tr(error), 12.0, super::DANGER).wrap());
    }
    super::card(body)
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
