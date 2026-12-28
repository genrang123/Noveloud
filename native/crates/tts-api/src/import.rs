//! The file format deliberately excludes credentials, URLs and provider settings.
use crate::Voice;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    #[serde(alias = "voice_id", alias = "Voice ID")]
    id: String,
    #[serde(alias = "voice_name", alias = "Name")]
    name: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    gender: String,
    #[serde(default)]
    age: String,
    #[serde(default)]
    tone: String,
}
#[derive(Default)]
pub struct Import {
    pub voices: Vec<Voice>,
    pub duplicates: usize,
}
pub fn parse(bytes: &[u8], json: bool) -> Result<Import> {
    ensure!(bytes.len() <= 4 * 1024 * 1024, "Voice list exceeds 4 MiB");
    let bytes = bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes);
    let records: Vec<Record> = if json {
        serde_json::from_slice(bytes)
            .ok()
            .context("Invalid voice list JSON")?
    } else {
        let mut reader = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(bytes);
        reader
            .deserialize()
            .collect::<Result<_, _>>()
            .ok()
            .context("Invalid voice list CSV")?
    };
    ensure!(
        !records.is_empty() && records.len() <= 10000,
        "Expected 1–10000 voices"
    );
    let mut seen = HashSet::new();
    let mut result = Import::default();
    for r in records {
        let id = r.id.trim().to_owned();
        let name = r.name.trim().to_owned();
        ensure!(
            crate::store::valid_id(&id)
                && !name.is_empty()
                && name.len() <= 256
                && !name.chars().any(char::is_control),
            "Invalid voice ID or name"
        );
        if !seen.insert(id.clone()) {
            result.duplicates += 1;
            continue;
        }
        let mut languages = r.languages;
        languages.extend(
            r.language
                .split([',', ';', '|'])
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
        );
        ensure!(
            languages.iter().all(|s| !s.is_empty()
                && s.len() <= 40
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))),
            "Invalid voice language"
        );
        result.voices.push(Voice {
            id,
            name,
            languages,
            gender: r.gender,
            age: r.age,
            tone: r.tone,
            preview_url: None,
        });
    }
    Ok(result)
}
#[test]
fn import_is_metadata_only() {
    let d = parse(
        b"voice_id,name,language\r\n01,\"A,B\",vi-VN\r\n01,changed,en",
        false,
    )
    .unwrap();
    assert_eq!(d.duplicates, 1);
    assert_eq!(d.voices[0].name, "A,B");
    assert!(parse(br#"[{"id":"1","name":"A","api_key":"dummy"}]"#, true).is_err());
    assert!(parse(br#"[{"id":"../x","name":"A"}]"#, true).is_err());
    assert_eq!(
        parse(br#"[{"id":"1","name":"B","languages":["vi","en"]}]"#, true)
            .unwrap()
            .voices[0]
            .languages
            .len(),
        2
    );
}
