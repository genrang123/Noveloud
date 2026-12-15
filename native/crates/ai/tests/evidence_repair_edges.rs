#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::{
    AiError, ChatClient, ChatConfig, Consent, Endpoint, Journal, Prompt, RequestPolicy, Unit,
};
use reader_script::prompt::Schema;
use serde_json::{Value, json};
use support::{Fake, completion, scratch};

fn temp(id: &str, description: &str, sample: &str) -> Value {
    json!({"temp_id":id,"description":description,"sample_context":sample,"gender":"unknown","canonical_name":""})
}
fn exercise(
    texts: &[&str],
    candidate: Value,
    reply: Value,
    expected_fields: Value,
    succeeds: bool,
) {
    let fake = Fake::start(move |body| {
        let raw = body["messages"][1]["content"].as_str().unwrap();
        let payload: Value = serde_json::from_str(raw).unwrap();
        if payload.get("allowed_fields").is_none() {
            return completion(candidate.clone());
        }
        assert_eq!(payload["allowed_fields"], expected_fields);
        assert!(!raw.contains("PRIVATE_"), "{raw}");
        completion(reply.clone())
    });
    let ep = Endpoint::parse(&fake.url).unwrap();
    let consent = Consent::confirmed(ep.clone(), "synthetic", "vi").unwrap();
    let client = ChatClient::new(ChatConfig::new(ep, "fake"), None).unwrap();
    let input = Prompt {
        kind: "script".into(),
        instruction: "Synthetic only".into(),
        schema: Schema::AnalysisFixedPov.json(),
        payload: json!({"registry":[{"id":"c1","canonical_name":"Mai"}],"system_roles":{"n":"Narrator"},
            "sentences":texts.iter().enumerate().map(|(i,text)|json!({"id":i+1,"text":text})).collect::<Vec<_>>()}),
    };
    let dir = scratch();
    let journal = Journal::open(dir.path().join("journal.db")).unwrap();
    let unit = Unit {
        book: "synthetic",
        language: "vi",
        run: "edges",
        chapter: 1,
        name: "analysis",
    };
    assert!(matches!(
        client.complete_with_policy(
            &journal,
            unit,
            &consent,
            &input,
            RequestPolicy::Send { retry: None },
            |_| Err(AiError::Invalid("evidence"))
        ),
        Err(AiError::NeedsRepair(1))
    ));
    let result = client.complete_with_policy(
        &journal,
        unit,
        &consent,
        &input,
        RequestPolicy::Repair { attempt: 1 },
        |_| Ok(()),
    );
    if succeeds {
        let value = result.unwrap().value;
        assert_eq!(value["temp_entities"][0]["description"], "younger lady");
        assert_eq!(
            value["temp_entities"][1]["description"],
            "astonished student"
        );
        assert_eq!(
            value["temp_entities"][0]["sample_context"],
            "The younger lady appeared to be an office worker."
        );
        assert_eq!(
            value["temp_entities"][1]["sample_context"],
            "An astonished student spoke."
        );
        assert_eq!(
            value["temp_entities"][2],
            temp("TEMP_private", "PRIVATE_LABEL", "PRIVATE_LABEL waited.")
        );
    } else {
        assert!(matches!(result, Err(AiError::Invalid(_))));
        assert!(
            journal
                .history(unit)
                .unwrap()
                .iter()
                .all(|a| a.state == "invalid")
        );
    }
    assert_eq!(fake.received.lock().unwrap().len(), 2);
}

#[test]
fn multiple_paraphrased_temps_keep_their_original_quotes_and_omit_unaffected_samples() {
    let candidate = json!({"segments":[{"first":1,"last":4,"type":"narration","speaker_id":"n"}],
        "temp_entities":[temp("TEMP_worker","Young worker on a bus","The younger lady appeared to be an office worker."),
            temp("TEMP_student","Unidentified student who speaks","An astonished student spoke."),
            temp("TEMP_private","PRIVATE_LABEL","PRIVATE_LABEL waited.")]});
    let fields = json!({"/temp_entities/0/description":"Young worker on a bus","/temp_entities/1/description":"Unidentified student who speaks"});
    let reply = json!({"patches":[{"path":"/temp_entities/1/description","value":"astonished student"},
        {"path":"/temp_entities/0/description","value":"younger lady"}]});
    exercise(
        &[
            "The younger lady appeared ",
            "to be an office worker.",
            "An astonished student spoke.",
            "PRIVATE_LABEL waited.",
        ],
        candidate,
        reply,
        fields,
        true,
    );
}

#[test]
fn temp_sample_cannot_join_nonadjacent_excerpts() {
    let candidate = json!({"segments":[{"first":1,"last":3,"type":"narration","speaker_id":"n"}],
        "temp_entities":[temp("TEMP_mai","Mai","Invented source.")]});
    exercise(
        &["Mai waited.", "PRIVATE_OTHER", "Mai spoke."],
        candidate,
        json!({"patches":[{"path":"/temp_entities/0/sample_context","value":"Mai waited.Mai spoke."}]}),
        json!({"/temp_entities/0/sample_context":"Invented source."}),
        false,
    );
}

#[test]
fn claims_alias_identity_and_pause_levels_are_never_editable() {
    for (collection, quote_key, locked_key) in [
        ("facts", "quote", "claim"),
        ("facts", "quote", "kind"),
        ("facts", "quote", "provenance"),
        ("aliases", "quote", "alias"),
        ("aliases", "quote", "canonical_id"),
        ("pauses", "after_quote", "level"),
    ] {
        let mut candidate = json!({"segments":[{"first":1,"last":3,"type":"narration","speaker_id":"n"}],"temp_entities":[]});
        candidate[collection] = json!([match collection {
            "facts" =>
                json!({"sentence":1,"quote":"Invented source.","kind":"diễn biến","claim":"Mai waited.","provenance":"stated"}),
            "aliases" =>
                json!({"sentence":1,"quote":"Invented source.","alias":"Mai","canonical_id":"c1"}),
            _ => json!({"sentence":1,"after_quote":"Invented source.","level":"longer"}),
        }]);
        let mut fields = json!({});
        fields[format!("/{collection}/0/sentence")] = json!(1);
        fields[format!("/{collection}/0/{quote_key}")] = json!("Invented source.");
        let reply = json!({"patches":[{"path":format!("/{collection}/0/sentence"),"value":1},
            {"path":format!("/{collection}/0/{quote_key}"),"value":"Mai waited."},
            {"path":format!("/{collection}/0/{locked_key}"),"value":"changed"}]});
        exercise(
            &["Mai waited.", "Next.", "PRIVATE_OTHER"],
            candidate,
            reply,
            fields,
            false,
        );
    }
}

#[test]
fn different_corrections_cannot_exchange_their_evidence() {
    let candidate = json!({"segments":[{"first":1,"last":2,"type":"narration","speaker_id":"n"}],"temp_entities":[],
        "pauses":[{"sentence":1,"after_quote":"Alpha","level":"longer"},{"sentence":2,"after_quote":"Beta","level":"shorter"}]});
    let fields = json!({"/pauses/0/sentence":1,"/pauses/0/after_quote":"Alpha","/pauses/1/sentence":2,"/pauses/1/after_quote":"Beta"});
    let patches = json!({"patches":[{"path":"/pauses/0/sentence","value":2},{"path":"/pauses/0/after_quote","value":"Two."},
        {"path":"/pauses/1/sentence","value":1},{"path":"/pauses/1/after_quote","value":"One."}]});
    exercise(&["One.", "Two."], candidate, patches, fields, false);
}

#[test]
fn an_alias_quote_must_keep_its_unchanged_label() {
    let candidate = json!({"segments":[{"first":1,"last":3,"type":"narration","speaker_id":"n"}],"temp_entities":[],
        "aliases":[{"sentence":1,"quote":"Invented source.","alias":"Mai","canonical_id":"c1"}]});
    exercise(
        &["Mai waited.", "Next.", "PRIVATE_OTHER"],
        candidate,
        json!({"patches":[{"path":"/aliases/0/sentence","value":1},{"path":"/aliases/0/quote","value":"waited"}]}),
        json!({"/aliases/0/sentence":1,"/aliases/0/quote":"Invented source."}),
        false,
    );
}

#[test]
fn evidence_field_budget_is_enforced_before_an_offer() {
    let fake = Fake::start(|_| {
        let temps = (0..17)
            .map(|i| {
                temp(
                    &format!("TEMP_{i}"),
                    "Paraphrase",
                    "An office worker spoke.",
                )
            })
            .collect::<Vec<_>>();
        completion(
            json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],"temp_entities":temps}),
        )
    });
    let ep = Endpoint::parse(&fake.url).unwrap();
    let consent = Consent::confirmed(ep.clone(), "synthetic", "vi").unwrap();
    let client = ChatClient::new(ChatConfig::new(ep, "fake"), None).unwrap();
    let dir = scratch();
    let journal = Journal::open(dir.path().join("journal.db")).unwrap();
    let unit = Unit {
        book: "synthetic",
        language: "vi",
        run: "budget",
        chapter: 1,
        name: "analysis",
    };
    let input = Prompt {
        kind: "script".into(),
        instruction: "Synthetic".into(),
        schema: Schema::AnalysisFixedPov.json(),
        payload: json!({"registry":[],"system_roles":{"n":"Narrator"},"sentences":[{"id":1,"text":"An office worker spoke."}]}),
    };
    assert!(matches!(
        client.complete_with_policy(
            &journal,
            unit,
            &consent,
            &input,
            RequestPolicy::Send { retry: None },
            |_| Err(AiError::Invalid("evidence"))
        ),
        Err(AiError::Invalid(_))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}
