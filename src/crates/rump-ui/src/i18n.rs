use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::prefs::Language;

const EN_CATALOG: &str = include_str!("../assets/locales/en.json");
const RU_CATALOG: &str = include_str!("../assets/locales/ru.json");

static EN: OnceLock<Catalog> = OnceLock::new();
static RU: OnceLock<Catalog> = OnceLock::new();

#[derive(Default, Deserialize)]
struct Catalog {
    name: String,
    translations: HashMap<String, String>,
    search: HashMap<String, String>,
}

fn catalog(language: Language) -> &'static Catalog {
    match language {
        Language::English => EN.get_or_init(|| parse_catalog("en", EN_CATALOG)),
        Language::Russian => RU.get_or_init(|| parse_catalog("ru", RU_CATALOG)),
    }
}

fn parse_catalog(language: &str, raw: &str) -> Catalog {
    serde_json::from_str(raw).unwrap_or_else(|err| {
        tracing::error!(language, error = %err, "failed to parse language resource");
        Catalog::default()
    })
}

/// Native display name of an interface language.
pub fn language_label(language: Language) -> &'static str {
    let name = catalog(language).name.as_str();
    if name.is_empty() { "English" } else { name }
}

/// Looks up a UI translation by its English source string.
pub fn tr<'a>(language: Language, english: &'a str) -> &'a str {
    catalog(language)
        .translations
        .get(english)
        .map_or(english, String::as_str)
}

/// Looks up localized settings-search keywords for a resource key.
pub fn search_terms(language: Language, key: &str) -> &'static str {
    catalog(language).search.get(key).map_or("", String::as_str)
}

/// Translates a `{}`-placeholder template and substitutes arguments in order.
pub fn tr_fmt(language: Language, english: &str, args: &[&str]) -> String {
    let mut text = tr(language, english).to_string();
    for arg in args {
        text = text.replacen("{}", arg, 1);
    }
    text
}

pub fn tr_named(language: Language, english: &str, name: &str, value: &str) -> String {
    tr(language, english).replace(name, value)
}

/// Translates static and formatted user-facing messages emitted by the headless core.
pub fn tr_message(language: Language, english: &str) -> String {
    if language == Language::English {
        return english.to_string();
    }
    let direct = tr(language, english);
    if direct != english {
        return direct.to_string();
    }
    if let Some(rest) = english.strip_prefix("Yandex Music login failed: ") {
        return tr_fmt(language, "Yandex Music login failed: {}", &[rest]);
    }
    if let Some(rest) = english
        .strip_prefix("Removed ")
        .and_then(|text| text.strip_suffix(" tracks from dislike playlist"))
    {
        return tr_fmt(language, "Removed {} tracks from dislike playlist", &[rest]);
    }
    if let Some(rest) = english.strip_prefix("Added ") {
        if let Some((count, tail)) = rest.split_once(" tracks to ") {
            if tail == "playlist" {
                return tr_fmt(language, "Added {} tracks to playlist", &[count]);
            }
            if let Some(title) = tail
                .strip_prefix('"')
                .and_then(|text| text.strip_suffix('"'))
            {
                return tr_fmt(language, "Added {} tracks to \"{}\"", &[count, title]);
            }
        }
        if let Some(title) = rest
            .strip_prefix("to \"")
            .and_then(|text| text.strip_suffix('"'))
        {
            return tr_fmt(language, "Added to \"{}\"", &[title]);
        }
    }
    english.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_translation_uses_native_labels() {
        assert_eq!(tr(Language::Russian, "Settings"), "Настройки");
        assert_eq!(tr(Language::English, "Settings"), "Settings");
        assert_eq!(
            tr_fmt(Language::Russian, "Queue ({})", &["3"]),
            "Очередь (3)"
        );
    }

    #[test]
    fn named_and_core_messages_are_localized() {
        assert_eq!(
            tr_named(
                Language::Russian,
                "Wave by the {artist_name}",
                "{artist_name}",
                "Radiohead"
            ),
            "Волна по исполнителю Radiohead"
        );
        assert_eq!(
            tr_message(Language::Russian, "Added 3 tracks to playlist"),
            "Добавлено 3 треков в плейлист"
        );
        assert_eq!(
            tr_message(Language::Russian, "Added 2 tracks to \"Road Trip\""),
            "Добавлено 2 треков в «Road Trip»"
        );
        assert_eq!(
            tr_message(Language::Russian, "Yandex Music connected"),
            "Яндекс Музыка подключена"
        );
        assert_eq!(
            tr_message(Language::English, "Added 3 tracks to playlist"),
            "Added 3 tracks to playlist"
        );
    }

    #[test]
    fn unknown_strings_fall_back_to_english() {
        assert_eq!(tr(Language::Russian, "Untranslated"), "Untranslated");
    }

    #[test]
    fn language_resources_are_valid_and_complete() {
        let en: Catalog = serde_json::from_str(EN_CATALOG).expect("English catalog parses");
        let ru: Catalog = serde_json::from_str(RU_CATALOG).expect("Russian catalog parses");
        assert_eq!(en.name, "English");
        assert_eq!(ru.name, "Русский");
        assert!(!ru.translations.is_empty());
        for key in ru.translations.keys() {
            assert!(
                en.translations.contains_key(key),
                "missing English key: {key}"
            );
        }
        for (key, value) in &en.translations {
            assert_eq!(key, value, "English catalog must map keys to themselves");
        }
        for key in en.search.keys() {
            assert!(
                ru.search.contains_key(key),
                "missing Russian search key: {key}"
            );
        }
        for key in ru.search.keys() {
            assert!(
                en.search.contains_key(key),
                "missing English search key: {key}"
            );
        }
    }
}
