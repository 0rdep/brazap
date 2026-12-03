//! A business contact's profile in its chat details: what it does, where, when it is open,
//! how to reach it, and the start of its catalog.
use super::{State, view::*};
use crate::model::{BusinessHours, BusinessProduct, BusinessProfile};
use rune::{Color, El, Icon, SurfaceFit, col, el, icon, row};
use rune_kit::glyphs;

const PLACE: Icon = Icon {
    name: "business-address",
    view: 24.0,
    body: r#"<path d="M12 21s-6.5-5.6-6.5-11a6.5 6.5 0 0 1 13 0c0 5.4-6.5 11-6.5 11Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><circle cx="12" cy="10" r="2.4" fill="none" stroke="currentColor" stroke-width="1.6"/>"#,
};
const MAIL: Icon = Icon {
    name: "business-email",
    view: 24.0,
    body: r#"<rect x="3" y="5" width="18" height="14" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="m4 7 8 6 8-6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
const GLOBE: Icon = Icon {
    name: "business-website",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M3.5 12h17M12 3.5c2.4 2.5 3.5 5.3 3.5 8.5s-1.1 6-3.5 8.5c-2.4-2.5-3.5-5.3-3.5-8.5s1.1-6 3.5-8.5Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};
const CATALOG: Icon = Icon {
    name: "business-catalog",
    view: 24.0,
    body: r#"<path d="M5 8h14l-1 12H6L5 8Zm4 0V6.5a3 3 0 0 1 6 0V8" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};

/// Monday first, as WhatsApp lists a business's week.
const WEEK: [(u8, &str); 7] = [
    (1, "Monday"),
    (2, "Tuesday"),
    (3, "Wednesday"),
    (4, "Thursday"),
    (5, "Friday"),
    (6, "Saturday"),
    (0, "Sunday"),
];

pub(super) fn product_key(chat: &str, id: &str) -> String {
    format!("product:{chat}:{id}")
}

fn info_row(glyph: &'static Icon, body: El) -> El {
    row()
        .w_full()
        .gap(12.0)
        .child(icon(glyph, 17.0).color(MINT))
        .child(body.grow(1.0).min_w(0.0))
}

fn link_row(glyph: &'static Icon, text: &str, url: String) -> El {
    info_row(
        glyph,
        label(text, 13.0, MINT)
            .truncate()
            .role("link")
            .label(text.to_owned())
            .help(url.clone())
            .on_press_tx(move |s: &mut State, tx| {
                if let Err(error) = tx.open_url(&url) {
                    s.error = Some(error.to_string());
                }
            }),
    )
}

fn clock_time(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}

fn day_hours(ranges: &[&BusinessHours]) -> String {
    let Some(first) = ranges.first() else {
        return super::locale::tr("Closed");
    };
    match first.mode.as_str() {
        "open_24h" => super::locale::tr("Open 24 hours"),
        "appointment_only" => super::locale::tr("By appointment only"),
        _ => {
            let times: Vec<String> = ranges
                .iter()
                .filter_map(|range| Some((range.open?, range.close?)))
                .map(|(open, close)| format!("{}–{}", clock_time(open), clock_time(close)))
                .collect();
            if times.is_empty() {
                super::locale::tr("Open")
            } else {
                times.join(", ")
            }
        }
    }
}

fn hours(profile: &BusinessProfile) -> El {
    use chrono::Datelike;
    let today = chrono::Local::now().weekday().num_days_from_sunday() as u8;
    let mut days = col().w_full().gap(5.0);
    for (day, name) in WEEK {
        let ranges: Vec<&BusinessHours> = profile.hours.iter().filter(|h| h.day == day).collect();
        let color = if day == today { INK } else { MUTED };
        days = days.child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    label(super::locale::tr(name), 12.0, color)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(label(day_hours(&ranges), 12.0, color)),
        );
    }
    if !profile.timezone.is_empty() {
        days = days.child(label(
            super::locale::format(
                "Hours in {timezone}",
                &[("timezone", profile.timezone.clone())],
            ),
            10.0,
            MUTED,
        ));
    }
    info_row(&CLOCK, days)
}

fn price(product: &BusinessProduct) -> Option<String> {
    let amount = product.price_1000?;
    let symbol = match product.currency.as_str() {
        "BRL" => "R$",
        "USD" => "US$",
        "EUR" => "€",
        "GBP" => "£",
        other => other,
    };
    let units = format!("{:.2}", amount as f64 / 1000.0);
    // Portuguese and Spanish write a decimal comma.
    let units = if super::locale::language() == "en" {
        units
    } else {
        units.replace('.', ",")
    };
    Some(format!("{symbol} {units}").trim().to_owned())
}

fn product(s: &State, chat: &str, product: &BusinessProduct) -> El {
    let key = product_key(chat, &product.id);
    let picture = match s.images.get(&key).filter(|image| image.error().is_none()) {
        Some(image) => el()
            .size(132.0, 132.0)
            .radius(12.0)
            .clip_rounded(12.0)
            .pixels_fit(image.pixels(), SurfaceFit::Fill),
        None => el()
            .size(132.0, 132.0)
            .center()
            .radius(12.0)
            .fill(Color::WHITE.alpha(0.04))
            .child(icon(&CATALOG, 28.0).color(MUTED)),
    };
    let mut card = col()
        .w(132.0)
        .gap(6.0)
        .child(picture)
        .child(label(&product.name, 12.0, INK).truncate());
    if let Some(price) = price(product) {
        card = card.child(label(price, 11.0, MINT));
    }
    if !product.url.is_empty() {
        let url = product.url.clone();
        card = card
            .role("link")
            .label(product.name.clone())
            .help(product.description.clone())
            .on_press_tx(move |s: &mut State, tx| {
                if let Err(error) = tx.open_url(&url) {
                    s.error = Some(error.to_string());
                }
            });
    } else if !product.description.is_empty() {
        card = card.help(product.description.clone());
    }
    card
}

pub(super) fn section(s: &State, chat: &str, profile: &BusinessProfile) -> El {
    let mut heading = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(icon(&BUSINESS, 18.0).color(MINT))
        .child(title(super::locale::tr("Business account"), 15.0));
    if !profile.categories.is_empty() {
        heading = heading.child(
            label(profile.categories.join(" · "), 12.0, MUTED)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    }
    let mut card = col()
        .w_full()
        .gap(14.0)
        .padding(16.0)
        .radius(14.0)
        .fill(Color::WHITE.alpha(0.035))
        .border(1.0, BORDER)
        .child(heading);
    if !profile.description.trim().is_empty() {
        card = card.child(label(profile.description.trim(), 13.0, INK).wrap());
    }
    if !profile.address.is_empty() {
        let copy = profile.address.clone();
        card = card.child(info_row(
            &PLACE,
            row()
                .gap(8.0)
                .child(
                    label(&profile.address, 13.0, INK)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(icon_button(&glyphs::COPY, "Copy address", move |_, tx| {
                    tx.copy_rich(rune::ClipboardContent::new(copy.clone()))
                })),
        ));
    }
    if !profile.hours.is_empty() {
        card = card.child(hours(profile));
    }
    if !profile.email.is_empty() {
        card = card.child(link_row(
            &MAIL,
            &profile.email,
            format!("mailto:{}", profile.email),
        ));
    }
    for website in &profile.websites {
        let url = if website.contains("://") {
            website.clone()
        } else {
            format!("https://{website}")
        };
        card = card.child(link_row(&GLOBE, website, url));
    }
    if !profile.products.is_empty() {
        let mut products = row().w_full().gap(12.0).flex_wrap();
        for item in &profile.products {
            products = products.child(product(s, chat, item));
        }
        card = card
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(icon(&CATALOG, 17.0).color(MINT))
                    .child(title(super::locale::tr("Catalog"), 14.0))
                    .child(el().grow(1.0))
                    .child(label(
                        format!(
                            "{}{}",
                            profile.products.len(),
                            if profile.more_products { "+" } else { "" }
                        ),
                        11.0,
                        MUTED,
                    )),
            )
            .child(products);
    }
    card
}
