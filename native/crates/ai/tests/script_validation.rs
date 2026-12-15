#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::{
    AiError, ChatClient, ChatConfig, Consent, Endpoint, Journal, Prompt, ResponseMode, Unit,
};
use reader_script::{
    analysis::{AnalysisContext, AnalysisMode, Pov, PovType},
    identities::{IdentityMap, NARRATOR},
    prompt::{self, Schema},
    segmentation,
};
use serde_json::json;

#[test]
fn analysis_uses_script_schema_and_rejects_out_of_range_before_checkpoint() {
    let fake = support::Fake::start(|body| {
        assert_eq!(body["response_format"]["json_schema"]["strict"], false);
        let p: serde_json::Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        support::completion(
            json!({"segments":[{"first":1,"last":if p["chapter"]=="bad" {99}else{1},"type":"narration","speaker_id":"n"}],"temp_entities":[]}),
        )
    });
    let ep = Endpoint::parse(&fake.url).unwrap();
    let auth = Consent::confirmed(ep.clone(), "demo", "fr").unwrap();
    let mut cfg = ChatConfig::new(ep, "fake");
    cfg.mode = ResponseMode::JsonSchema;
    let client = ChatClient::new(cfg, None).unwrap();
    let folder = support::scratch();
    let journal = Journal::open(folder.path().join("journal.db")).unwrap();
    let text = "Il pleut.";
    let chunks = segmentation::plan(text, &[]).unwrap();
    let chunk = &chunks[0];
    let map = IdentityMap::new([]).unwrap();
    let pov = Pov {
        pov_type: PovType::ThirdPerson,
        pov_character_id: None,
    };
    let context = AnalysisContext {
        chunk,
        source: text,
        identities: &map,
        prior_temps: &Default::default(),
        chapter_pov: Some(&pov),
        mode: AnalysisMode::Metadata,
    };
    for chapter in ["good", "bad"] {
        let p = Prompt {
            kind: prompt::SCRIPT.into(),
            instruction: prompt::analysis_instruction() + prompt::COVERAGE_INSTRUCTION,
            payload: json!({"chapter":chapter,"system_roles":{"n":"Narrator"},"pov_type":"third_person","pov_character_id":null,"sentences":chunk.sentences}),
            schema: Schema::AnalysisFixedPov.json(),
        };
        let unit = Unit {
            book: "demo",
            language: "fr",
            run: "production",
            chapter: 1,
            name: chapter,
        };
        let result = client.complete_validated(&journal, unit, &auth, &p, None, |value| {
            let parsed = context
                .validate_wire(value)
                .map_err(|_| AiError::Invalid("invalid script coverage"))?;
            assert_eq!(parsed.segments[0].speaker_id, NARRATOR);
            Ok(())
        });
        let history = journal.history(unit).unwrap();
        if chapter == "good" {
            assert!(result.is_ok(), "{result:?}");
            assert_eq!(history[0].state, "done");
        } else {
            assert!(matches!(result, Err(AiError::Invalid(_))));
            assert_eq!(history[0].state, "invalid");
        }
    }
    let history = journal.run_history("demo", "fr", "production").unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].name, "bad");
    assert_eq!(fake.received.lock().unwrap().len(), 2);
}
