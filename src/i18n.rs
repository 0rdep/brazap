//! Bundled interface catalogs shared by the desktop UI and the local MCP
//! approval page. This module deliberately has no Rune dependency so headless
//! services can render localized pages.

use std::{collections::HashMap, sync::OnceLock};

pub(crate) fn catalog(language: &str) -> &'static HashMap<String, String> {
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
    static PT: OnceLock<HashMap<String, String>> = OnceLock::new();
    static ES: OnceLock<HashMap<String, String>> = OnceLock::new();
    let (slot, source) = match language {
        "pt-BR" => (&PT, include_str!("../locales/pt-BR.json")),
        "es" => (&ES, include_str!("../locales/es.json")),
        _ => (&EN, include_str!("../locales/en.json")),
    };
    slot.get_or_init(|| serde_json::from_str(source).expect("Bundled locale catalog"))
}

/// Canonical language tag for a bundled catalog.
pub(crate) fn language(language: &str) -> &'static str {
    match language {
        "pt-BR" => "pt-BR",
        "es" => "es",
        _ => "en",
    }
}

pub(crate) fn tr(language: &str, value: &str) -> String {
    catalog(language)
        .get(value)
        .or_else(|| catalog("en").get(value))
        .cloned()
        .unwrap_or_else(|| value.to_owned())
}

pub(crate) fn has_key(key: &str) -> bool {
    catalog("en").contains_key(key)
}

pub(crate) fn format(language: &str, key: &str, values: &[(&str, String)]) -> String {
    let mut text = tr(language, key);
    for (key, value) in values {
        text = text.replace(&format!("{{{key}}}"), value);
    }
    text
}
