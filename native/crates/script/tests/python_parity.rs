use reader_script::Value;
use reader_script::prompt::{
    batch_instruction, combined_instruction, compact_json, digest_json, prepare_prompt,
    request_digest, target_locale,
};
use reader_script::segmentation::{Chunk, dialogue_ranges, numbered_sentences, plan};
use serde::Deserialize;
use serde_json::json;

#[test]
fn prompt_compaction_matches_python_byte_for_byte() {
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/prompt_wire.json")).unwrap();
    for (i, fixture) in fixtures.iter().enumerate() {
        let (instruction, payload) = prepare_prompt(
            fixture["kind"].as_str().unwrap(),
            fixture["instruction"].as_str().unwrap(),
            fixture["payload"].as_object().unwrap(),
        );
        assert_eq!(
            instruction,
            fixture["sent_instruction"].as_str().unwrap(),
            "case {i}"
        );
        assert_eq!(
            compact_json(&Value::Object(payload)).unwrap(),
            fixture["sent_json"].as_str().unwrap(),
            "case {i}"
        );
        assert_eq!(
            request_digest(&[
                fixture["kind"].clone(),
                fixture["instruction"].clone(),
                fixture["payload"].clone()
            ])
            .unwrap(),
            fixture["digest"].as_str().unwrap(),
            "case {i}"
        );
    }
}

#[test]
fn python_json_and_request_digest_match_for_nested_values() {
    let fixtures: Vec<Value> = serde_json::from_str(include_str!("fixtures/digest.json")).unwrap();
    for (i, fixture) in fixtures.iter().enumerate() {
        let args = fixture["values"].as_array().unwrap();
        assert_eq!(
            compact_json(&fixture["values"]).unwrap(),
            fixture["compact"].as_str().unwrap(),
            "case {i}"
        );
        assert_eq!(
            digest_json(args).unwrap(),
            fixture["sorted"].as_str().unwrap(),
            "case {i}"
        );
        assert_eq!(
            request_digest(args).unwrap(),
            fixture["digest"].as_str().unwrap(),
            "case {i}"
        );
    }
    assert_eq!(
        compact_json(&serde_json::from_str("1e400").unwrap())
            .unwrap_err()
            .code,
        "json"
    );
}

#[test]
fn localized_instructions_and_locale_match_python() {
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/instructions.json")).unwrap();
    for fixture in fixtures {
        let language = fixture["language"].as_str().unwrap();
        assert_eq!(
            batch_instruction(language).unwrap(),
            fixture["translation"].as_str().unwrap(),
            "{language}"
        );
        assert_eq!(
            combined_instruction(language, Some("ja")).unwrap(),
            fixture["combined"].as_str().unwrap(),
            "{language}"
        );
        assert_eq!(
            target_locale(language).unwrap(),
            fixture["target_locale"].as_str(),
            "{language}"
        );
    }
    assert!(target_locale("es_MX").is_err());
    assert!(target_locale("original").is_err());
}

#[derive(Deserialize)]
struct Segmentation {
    text: String,
    sentences: Vec<Value>,
    dialogue: Vec<(usize, usize)>,
    protected: Vec<(usize, usize)>,
    chunks: Vec<Chunk>,
}

#[test]
fn segmentation_matches_python_and_roundtrips_source() {
    let fixtures: Vec<Segmentation> =
        serde_json::from_str(include_str!("fixtures/segmentation.json")).unwrap();
    for fixture in fixtures {
        let sentences = numbered_sentences(&fixture.text);
        assert_eq!(
            sentences
                .iter()
                .map(|row| json!({"id": row.id, "text": row.text}))
                .collect::<Vec<_>>(),
            fixture.sentences,
            "{}",
            fixture.text
        );
        assert_eq!(
            sentences
                .iter()
                .map(|row| row.text.as_str())
                .collect::<String>(),
            fixture.text
        );
        assert_eq!(
            dialogue_ranges(&fixture.text),
            fixture.dialogue,
            "{}",
            fixture.text
        );
        assert_eq!(
            plan(&fixture.text, &fixture.protected).unwrap(),
            fixture.chunks,
            "{}",
            fixture.text
        );
    }
    assert!(plan("🪻🌸", &[(1, 3)]).is_err());
}
