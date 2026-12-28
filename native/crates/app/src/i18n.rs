//! Interface locale only. Never derive the book edition or AI target from this choice.
use super::{
    Locale, model,
    setup_locale::{self, CODES},
};
use std::{collections::BTreeMap, sync::LazyLock};

type Catalog = BTreeMap<String, BTreeMap<String, String>>;
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../ui/studio-locales.json"))
        .expect("embedded Studio catalog")
});

pub fn code(index: i32) -> &'static str {
    CODES.get(index as usize).copied().unwrap_or("en")
}

pub fn supported(raw: &str) -> Option<&'static str> {
    CODES.iter().copied().find(|&c| c == raw)
}

pub fn text<'a>(code: &str, en: &'a str, vi: &'a str) -> &'a str {
    match code {
        "vi" => vi,
        "en" => en,
        _ => CATALOG
            .get(en)
            .and_then(|row| row.get(code))
            .filter(|s| !s.is_empty())
            .map_or(en, String::as_str),
    }
}

pub fn tray_labels(tray: &reader_tray::Tray, code: &str) {
    tray.set_menu_labels(
        text(code, "Show Studio", "Mở Studio"),
        text(code, "Quit", "Thoát"),
    );
    tray.status(&format!("Noveloud — {}", text(code, "Ready", "Sẵn sàng")));
}

pub fn bind(locale: Locale<'_>, code_name: &str) {
    locale.on_lookup(|i, key| text(code(i), &key, &key).into());
    locale.on_font(|i| setup_locale::font(code(i)).into());
    locale.on_abbreviation(|i| code(i).to_ascii_uppercase().into());
    locale.set_names(model(
        CODES
            .iter()
            .map(|c| setup_locale::text(c, "name").into())
            .collect(),
    ));
    let index = CODES.iter().position(|&c| c == code_name).unwrap_or(0);
    locale.invoke_choose(index as i32);
}

#[test]
fn studio_offers_local_history_without_legacy_copy_commands() {
    let ui = include_str!("../../../ui/production.slint");
    for command in [
        "review-library",
        "migrate-library",
        "check-python",
        "prepare-copy",
        "continue-copy",
        "apply-copy",
        "history",
    ] {
        assert!(!ui.contains(&format!("operation(\"{command}\")")));
    }
    for command in [
        "native-history",
        "native-productions",
        "open-migration",
        "startup-library",
    ] {
        assert!(ui.contains(&format!("operation(\"{command}\")")));
    }
}

#[test]
fn studio_catalog_covers_setup_languages_and_preserves_placeholders() {
    let tokens = |s: &str| {
        let mut names = s
            .split('{')
            .skip(1)
            .map(|part| {
                part.split_once('}')
                    .expect("unterminated placeholder")
                    .0
                    .to_owned()
            })
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    assert_eq!(text("fr", "Deselect all", "Bỏ chọn"), "Effacer");
    assert_eq!(text("fr", "Clear", "Trong trẻo"), "Clair");
    for (key, row) in CATALOG.iter() {
        for label in std::iter::once(key).chain(row.values()) {
            let normalized = label.to_lowercase().replace([' ', '-'], "");
            assert!(
                !normalized.contains("webapp") && !normalized.contains("studioweb"),
                "{key}"
            );
        }
        assert_eq!(row.len(), CODES.len() - 2, "{key}");
        for code in &CODES[2..] {
            let entry = &row[*code];
            assert!(!entry.trim().is_empty(), "{key} · {code}");
            assert_eq!(tokens(key), tokens(entry), "{key} · {code}");
            assert_eq!(
                key.starts_with(' '),
                entry.starts_with(' '),
                "{key} · {code}"
            );
            assert_eq!(key.ends_with(' '), entry.ends_with(' '), "{key} · {code}");
        }
    }
    for source in [
        include_str!("../../../ui/studio.slint"),
        include_str!("../../../ui/create-audio.slint"),
        include_str!("../../../ui/epub-chapters.slint"),
        include_str!("../../../ui/series.slint"),
        include_str!("../../../ui/series-library.slint"),
        include_str!("../../../ui/tasks.slint"),
        include_str!("../../../ui/audio-log.slint"),
        include_str!("../../../ui/tts.slint"),
        include_str!("../../../ui/ensemble.slint"),
        include_str!("../../../ui/voice-profiles.slint"),
        include_str!("../../../ui/connect.slint"),
        include_str!("../../../ui/preferences.slint"),
        include_str!("../../../ui/translate.slint"),
        include_str!("../../../ui/shelf.slint"),
        include_str!("../../../ui/production.slint"),
        include_str!("../../../ui/characters.slint"),
        include_str!("../../../ui/direction.slint"),
        include_str!("../../../ui/select.slint"),
        include_str!("../../../ui/language-picker.slint"),
        include_str!("../../../ui/model-setup.slint"),
    ] {
        for literal in source.split("Locale.t(").skip(1) {
            let Some(literal) = literal.trim_start().strip_prefix('"') else {
                continue;
            };
            let key = literal.split_once('"').unwrap().0;
            assert!(CATALOG.contains_key(key), "Missing translation for {key}");
        }
    }
    assert_eq!(text("unknown", "Default", "Mặc định"), "Default");
}
