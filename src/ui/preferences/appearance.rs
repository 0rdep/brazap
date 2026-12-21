use super::{MINUS, State, card, choices, section, target};
use crate::ui::{fonts, locale, view::*};
use rune::{El, col, el, row};
use rune_kit::headless::RadioItem;

fn density_preview(compact: bool, selected: bool) -> El {
    let color = if selected { MINT } else { MUTED };
    let mut list = col()
        .h(58.0)
        .w_full()
        .center()
        .gap(if compact { 4.0 } else { 8.0 })
        .a11y_hidden();
    // Use the same footprint for both samples so their relative density is visible.
    let size = if compact { 14.0 } else { 18.0 };
    for fraction in [0.64, 0.44, 0.78]
        .into_iter()
        .take(if compact { 3 } else { 2 })
    {
        list = list.child(
            row()
                .w_full()
                .max_w(144.0)
                .center_y()
                .gap(8.0)
                .child(
                    el().size(size, size)
                        .radius(size / 2.0)
                        .fill(color.alpha(0.35)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(3.0)
                        .child(
                            el().h(3.0)
                                .w_frac(fraction)
                                .radius(1.5)
                                .fill(color.alpha(0.8)),
                        )
                        .child(el().h(3.0).w_full().radius(1.5).fill(color.alpha(0.25))),
                ),
        );
    }
    list
}

pub(super) fn view(s: &State, body: El) -> El {
    let p = &s.preferences.value.appearance;
    let fonts = choices("Font")
        .selected_id(Some(&p.font))
        .items(
            [
                ("system", "System"),
                ("Inter", "Inter"),
                ("Segoe UI", "Segoe UI"),
                ("Arial", "Arial"),
                ("monospace", "Monospace"),
            ]
            .into_iter()
            .filter(|(id, _)| fonts::available(id))
            .map(|(id, name)| {
                RadioItem::new(id, locale::tr(name)).visual(
                    super::option(name, p.font == id)
                        .font(locale::style(13.0, 520.0).family(fonts::family(id))),
                )
            }),
        )
        .on_select(|s: &mut State, _, id| s.edit_preferences(|p| p.appearance.font = id.into()))
        .build();
    let size = p.font_size;
    let stepper = row()
        .center_y()
        .gap(12.0)
        .child(
            icon_button(&MINUS, "Decrease font size", |s, _| {
                s.edit_preferences(|p| {
                    p.appearance.font_size = p.appearance.font_size.saturating_sub(1).max(11)
                })
            })
            .disabled(size <= 11)
            .opacity(if size <= 11 { 0.4 } else { 1.0 }),
        )
        .child(
            label(format!("{size} px"), 14.0, INK)
                .role("status")
                .live_region(rune::LiveRegion::Polite),
        )
        .child(
            icon_button(&PLUS, "Increase font size", |s, _| {
                s.edit_preferences(|p| {
                    p.appearance.font_size = (p.appearance.font_size + 1).min(19)
                })
            })
            .disabled(size >= 19)
            .opacity(if size >= 19 { 0.4 } else { 1.0 }),
        );
    let typography = col()
        .gap(14.0)
        .child(title(locale::tr("Font"), 14.0))
        .child(fonts)
        .child(el().w_full().h(1.0).fill(BORDER))
        .child(target(
            s,
            "Font size",
            row()
                .center_y()
                .flex_wrap()
                .gap(10.0)
                .child(title(locale::tr("Font size"), 13.0).grow(1.0).wrap())
                .child(stepper),
        ));
    let dense = compact(s);
    let mut density = choices("Chat density").selected(usize::from(dense));
    for (compact, name) in [(false, "Normal"), (true, "Compact")] {
        let selected = dense == compact;
        let sample = col()
            .w(locale::scale(124.0))
            .grow(1.0)
            .items_center()
            .gap(8.0)
            .child(density_preview(compact, selected))
            .child(title(locale::tr(name), 13.0).color(if selected { MINT } else { INK }));
        density = density.item(
            RadioItem::new(name, locale::tr(name))
                .visual(super::option_surface(sample, selected).py(12.0)),
        );
    }
    let density = density
        .on_select(|s: &mut State, index, _| {
            s.edit_preferences(|p| p.appearance.compact = Some(index == 1));
        })
        .build();

    let languages = choices("Language")
        .selected_id(Some(&p.language))
        .items(
            [
                ("en", "English"),
                ("pt-BR", "Português (Brasil)"),
                ("es", "Español"),
            ]
            .into_iter()
            .map(|(id, name)| {
                RadioItem::new(id, locale::tr(name)).visual(super::option(name, p.language == id))
            }),
        )
        .on_select(|s: &mut State, _, id| s.edit_preferences(|p| p.appearance.language = id.into()))
        .build();
    body.child(section(
        "Appearance",
        "Choose the font, chat density and language for this device.",
    ))
    .child(target(s, "Font", card(typography)))
    .child(target(
        s,
        "Chat density",
        card(
            col()
                .gap(12.0)
                .child(title(locale::tr("Chat density"), 14.0).wrap())
                .child(density),
        ),
    ))
    .child(target(
        s,
        "Language",
        card(
            col()
                .gap(12.0)
                .child(title(locale::tr("Language"), 14.0))
                .child(languages),
        ),
    ))
}
