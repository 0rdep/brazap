use crate::{i18n, settings::AppearanceSettings};
use rune::TextStyle;
thread_local! {static APPEARANCE:std::cell::RefCell<AppearanceSettings>=std::cell::RefCell::new(AppearanceSettings::default());}
pub(super) fn configure(value: &AppearanceSettings) {
    APPEARANCE.with(|s| *s.borrow_mut() = value.clone());
}
pub(super) fn style(size: f32, weight: f32) -> TextStyle {
    APPEARANCE.with(|s| {
        let a = s.borrow();
        let family = super::fonts::family(&a.font);
        TextStyle::new(size * a.font_size as f32 / 13.0, weight).family(family)
    })
}
/// Fixed rows and controls must grow with enlarged text instead of clipping
/// or letting the label paint over the next row.
pub(super) fn scale(points: f32) -> f32 {
    APPEARANCE.with(|settings| points * (settings.borrow().font_size as f32 / 13.0).max(1.0))
}
#[cfg(target_os = "windows")]
pub(crate) fn in_language(value: &str, language: &str) -> String {
    i18n::tr(language, value)
}

/// The interface language: "en", "pt-BR" or "es".
pub(super) fn language() -> String {
    APPEARANCE.with(|settings| settings.borrow().language.clone())
}

pub(super) fn has_key(key: &str) -> bool {
    i18n::has_key(key)
}

pub(super) fn tr(value: &str) -> String {
    APPEARANCE.with(|settings| i18n::tr(&settings.borrow().language, value))
}

pub(super) fn format(key: &str, values: &[(&str, String)]) -> String {
    APPEARANCE.with(|settings| i18n::format(&settings.borrow().language, key, values))
}

pub(super) fn kit_index() -> usize {
    APPEARANCE.with(|s| {
        let a = s.borrow();
        let font = match a.font.as_str() {
            "Inter" => 1,
            "Segoe UI" => 2,
            "Arial" => 3,
            "monospace" => 4,
            _ => 0,
        };
        font * 9 + (a.font_size.clamp(11, 19) - 11) as usize
    })
}
