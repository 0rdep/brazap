use std::ops::Range;

/// Byte ranges match Rune's shaped-text links and preserve Unicode around URLs.
pub(crate) fn detect(text: &str) -> Vec<(Range<usize>, String)> {
    let mut links = Vec::new();
    // Keep later hits (and exhausted searches) across URLs of other schemes.
    let mut prefixes = ["https://", "http://", "www."].map(|prefix| (prefix, text.find(prefix)));
    while let Some(start) = prefixes.iter().filter_map(|(_, next)| *next).min() {
        let end = text[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
            .map_or(text.len(), |n| start + n);
        let mut value = text[start..end].trim_end_matches(['.', ',', '!', '?', ';', ':']);
        for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
            if value.ends_with(close) {
                let excess = value
                    .matches(close)
                    .count()
                    .saturating_sub(value.matches(open).count());
                for _ in 0..excess {
                    let Some(trimmed) = value.strip_suffix(close) else {
                        break;
                    };
                    value = trimmed;
                }
            }
        }
        let url = if value.starts_with("www.") {
            format!("https://{value}")
        } else {
            value.to_owned()
        };
        let host = url
            .split("://")
            .nth(1)
            .unwrap_or("")
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if !host.is_empty() && host != "www." {
            links.push((start..start + value.len(), url));
        }
        for (prefix, next) in &mut prefixes {
            if next.is_some_and(|pos| pos < end) {
                *next = text[end..].find(*prefix).map(|pos| end + pos);
            }
        }
    }
    links
}
