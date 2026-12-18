#[path = "../../../test-support/reference.rs"]
mod reference;
#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::{
    AiError, ChatClient, ChatConfig, Consent, Endpoint, Journal, Prompt, RequestPolicy, Unit,
};
use reader_script::{
    analysis::{AnalysisContext, AnalysisMode, Pov, PovType},
    identities::{Character, IdentityMap},
    prompt::Schema,
    segmentation::{Chunk, SourceSentence},
};
use serde_json::{Value, json};
use support::{Fake, completion, scratch};

fn unit() -> Unit<'static> {
    Unit {
        book: "synthetic",
        language: "vi",
        run: "evidence",
        chapter: 1,
        name: "analysis",
    }
}
fn client(fake: &Fake) -> (ChatClient, Consent) {
    let ep = Endpoint::parse(&fake.url).unwrap();
    let auth = Consent::confirmed(ep.clone(), "synthetic", "vi").unwrap();
    (
        ChatClient::new(ChatConfig::new(ep, "fake"), None).unwrap(),
        auth,
    )
}
fn prompt(texts: &[&str]) -> Prompt {
    Prompt {
        kind: "script".into(),
        instruction: "Analyze synthetic text".into(),
        schema: Schema::AnalysisFixedPov.json(),
        payload: json!({"registry":[{"id":"c1","canonical_name":"Mai","traits":"PRIVATE_REGISTRY"}],
            "system_roles":{"n":"Narrator"},"pov_type":"third_person","pov_character_id":null,
            "source_text":"PRIVATE_SOURCE","manual_context":"PRIVATE_MANUAL","earlier_volume_background":"PRIVATE_BACKGROUND",
            "sentences":texts.iter().enumerate().map(|(i, text)|json!({"id":i+1,"text":text})).collect::<Vec<_>>()}),
    }
}
fn draft() -> Value {
    json!({"segments":[{"first":1,"last":3,"type":"narration","speaker_id":"n"}],
        "temp_entities":[],"facts":[],"aliases":[],"pauses":[]})
}
fn temp(description: &str, sample: &str) -> Value {
    json!({"temp_id":"TEMP_worker","description":description,"sample_context":sample,"gender":"unknown","canonical_name":""})
}
fn patch(path: &str, value: Value) -> Value {
    json!({"patches":[{"path":path,"value":value}]})
}
fn validate(input: &Prompt, value: &Value) -> reader_ai::Result<()> {
    let mut source = String::new();
    let sentences = input.payload["sentences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let text = row["text"].as_str().unwrap();
            let start = source.chars().count();
            source.push_str(text);
            SourceSentence {
                id: row["id"].as_u64().unwrap() as usize,
                text: text.into(),
                start,
                end: source.chars().count(),
            }
        })
        .collect();
    let chunk = Chunk {
        start: 0,
        end: source.chars().count(),
        sentences,
        protected_ranges: vec![],
        protected_boundaries: vec![],
    };
    let mut ids = IdentityMap::new([Character {
        id: "char_mai".into(),
        canonical_name: "Mai".into(),
        aliases: vec![],
        gender: "unknown".into(),
        traits: "".into(),
    }])
    .unwrap();
    ids.encode_payload(json!({"registry":[{"id":"char_mai"}]}).as_object().unwrap())
        .unwrap();
    AnalysisContext {
        chunk: &chunk,
        source: &source,
        identities: &ids,
        prior_temps: &Default::default(),
        chapter_pov: Some(&Pov {
            pov_type: PovType::ThirdPerson,
            pov_character_id: None,
        }),
        mode: AnalysisMode::Metadata,
    }
    .validate_wire(value)
    .map(|_| ())
    .map_err(|_| AiError::Invalid("synthetic evidence"))
}

#[test]
fn python_evidence_allowlists_and_merges_match_native_and_real_domain_validation() {
    let reference = reference::command()
        .args([ "-c", r#"
from copy import deepcopy
import json
from pathlib import Path
from story_audiobook.pipeline.script_repair import repair_fields, apply_patches
from story_audiobook.pipeline.script_wire import ScriptValidationError
import os
schema = json.loads((Path(os.environ['READER_NATIVE_SOURCE']) / 'crates/script/src/prompts/analysis_fixed.json').read_text('utf-8'))
results = []
for mode in ['description', 'sample_context', 'facts', 'aliases', 'pauses']:
    texts = ['The younger lady appeared ', 'to be an office worker.', 'PRIVATE_OTHER'] if mode == 'description' else ['Mai waited.', 'An office worker spoke.', 'PRIVATE_OTHER']
    payload = {'sentences':[{'id':i+1,'text':s} for i,s in enumerate(texts)], 'registry':[{'id':'c1'}], 'system_roles':{'n':'Narrator'}}
    candidate = {'segments':[{'first':1,'last':3,'type':'narration','speaker_id':'n'}], 'temp_entities':[], 'facts':[], 'aliases':[], 'pauses':[]}
    if mode in ['description', 'sample_context']:
        candidate['temp_entities'] = [{'temp_id':'TEMP_worker', 'description':'Young worker on a bus' if mode == 'description' else 'office worker', 'sample_context':''.join(texts[:2]) if mode == 'description' else 'Invented source.', 'gender':'unknown', 'canonical_name':''}]
        error_path = '/temp_entities/0/sample_context'
        changes = {'/temp_entities/0/'+mode:'younger lady' if mode == 'description' else texts[1]}
    else:
        row = {'sentence':1, 'quote':'Invented source.'}
        if mode == 'facts': row.update(kind='diễn biến',claim='Mai waited.',provenance='stated')
        if mode == 'aliases': row.update(alias='Mai',canonical_id='c1')
        key = 'quote'
        if mode == 'pauses':
            row = {'sentence':1,'after_quote':'Invented source.','level':'longer'}
            key = 'after_quote'
        candidate[mode] = [row]
        error_path = '/'+mode+'/0/'+key
        changes = {'/'+mode+'/0/sentence':1, '/'+mode+'/0/'+key:texts[0]}
    allowed = repair_fields(candidate,schema,payload,error=ScriptValidationError('bad evidence','evidence',error_path))
    reply = {'patches':[{'path':p,'value':v} for p,v in changes.items()]}
    results.append([texts,candidate,allowed,reply,apply_patches(candidate,reply,allowed)])
print(json.dumps(results))
"#]).output().unwrap();
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let cases: Vec<[Value; 5]> = serde_json::from_slice(&reference.stdout).unwrap();
    assert_eq!(cases.len(), 5);
    for [texts, candidate, allowed, reply, expected] in cases {
        let texts: Vec<_> = texts
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        let input = prompt(&texts);
        assert!(validate(&input, &candidate).is_err());
        assert!(validate(&input, &expected).is_ok());
        let fake = Fake::start(move |body| {
            let raw = body["messages"][1]["content"].as_str().unwrap();
            let payload: Value = serde_json::from_str(raw).unwrap();
            if payload.get("allowed_fields").is_none() {
                return completion(candidate.clone());
            }
            assert!(!raw.contains("PRIVATE_"), "{raw}");
            assert_eq!(payload["allowed_fields"], allowed);
            assert!(payload["sentences"].as_array().unwrap().len() <= 4);
            completion(reply.clone())
        });
        let (client, auth) = client(&fake);
        let dir = scratch();
        let path = dir.path().join("journal.db");
        let journal = Journal::open(&path).unwrap();
        let run = |journal: &Journal, policy| {
            client.complete_with_policy(journal, unit(), &auth, &input, policy, |v| {
                validate(&input, v)
            })
        };
        assert!(matches!(
            run(&journal, RequestPolicy::Send { retry: None }),
            Err(AiError::NeedsRepair(1))
        ));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
        assert!(matches!(
            run(&journal, RequestPolicy::ReplayOnly),
            Err(AiError::NeedsConfirmation(1))
        ));
        assert!(matches!(
            run(&journal, RequestPolicy::Send { retry: Some(1) }),
            Err(AiError::NeedsRepair(1))
        ));
        assert!(matches!(
            run(&journal, RequestPolicy::Repair { attempt: 99 }),
            Err(AiError::NeedsRepair(1))
        ));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        let result = run(&journal, RequestPolicy::Repair { attempt: 1 }).unwrap();
        assert_eq!(result.value, expected);
        assert_eq!(result.usage.input, Some(100));
        assert!(run(&journal, RequestPolicy::ReplayOnly).unwrap().reused);
        assert_eq!(fake.received.lock().unwrap().len(), 2);
        assert_eq!(
            journal
                .history(unit())
                .unwrap()
                .iter()
                .map(|a| a.state.as_str())
                .collect::<Vec<_>>(),
            ["invalid", "done"]
        );
    }
}

#[test]
fn evidence_patches_cannot_change_identity_or_unlisted_fields_and_invalid_replies_end_repair() {
    let mut candidate = draft();
    candidate["temp_entities"] =
        json!([temp("Paraphrased young worker", "An office worker spoke.")]);
    let allowed_path = "/temp_entities/0/description";
    let mut duplicate = patch(allowed_path, json!("office worker"));
    let repeated = duplicate["patches"][0].clone();
    duplicate["patches"].as_array_mut().unwrap().push(repeated);
    for reply in [
        patch(allowed_path, json!("invented")),
        patch(allowed_path, json!("")),
        patch(allowed_path, Value::Null),
        patch(allowed_path, json!(3)),
        patch(allowed_path, json!({})),
        patch("/temp_entities/0/sample_context", json!("Mai waited.")),
        patch("/temp_entities/0/gender", json!("male")),
        patch("/temp_entities/0/temp_id", json!("TEMP_other")),
        patch("/temp_entities/0/canonical_name", json!("Mai")),
        patch("/segments/0/first", json!(2)),
        patch("/segments/0/speaker_id", json!("g")),
        patch("/segments/0/text_vi", json!("Changed")),
        json!({"patches":[]}),
        duplicate,
        json!({"patches":[{"path":allowed_path,"value":"office worker","delete":true}]}),
    ] {
        let candidate = candidate.clone();
        let fake = Fake::start(move |body| {
            let payload: Value =
                serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            completion(if payload.get("allowed_fields").is_some() {
                reply.clone()
            } else {
                candidate.clone()
            })
        });
        let (client, auth) = client(&fake);
        let input = prompt(&["Mai waited.", "An office worker spoke.", "PRIVATE_OTHER"]);
        let dir = scratch();
        let journal = Journal::open(dir.path().join("journal.db")).unwrap();
        let run = |policy| {
            client.complete_with_policy(&journal, unit(), &auth, &input, policy, |v| {
                validate(&input, v)
            })
        };
        assert!(matches!(
            run(RequestPolicy::Send { retry: None }),
            Err(AiError::NeedsRepair(1))
        ));
        assert!(matches!(
            run(RequestPolicy::Repair { attempt: 1 }),
            Err(AiError::Invalid(_))
        ));
        assert!(matches!(
            run(RequestPolicy::Repair { attempt: 2 }),
            Err(AiError::NeedsConfirmation(2))
        ));
        assert_eq!(fake.received.lock().unwrap().len(), 2);
        assert!(
            journal
                .history(unit())
                .unwrap()
                .iter()
                .all(|a| a.state == "invalid")
        );
    }
}

#[test]
fn anchor_patches_require_unique_quotes_and_supplied_sentence_ids_even_without_domain_callback() {
    for (collection, key) in [
        ("facts", "quote"),
        ("aliases", "quote"),
        ("pauses", "after_quote"),
    ] {
        for (id, quote) in [
            (3, json!("PRIVATE_OTHER")),
            (1, json!("invented")),
            (1, json!("Mai")),
            (1, Value::Null),
            (1, json!(4)),
            (1, json!(" ")),
        ] {
            let mut candidate = draft();
            candidate[collection] = json!([match collection {
                "facts" =>
                    json!({"sentence":1,"quote":"Invented source.","kind":"diễn biến","claim":"Mai waited.","provenance":"stated"}),
                "aliases" =>
                    json!({"sentence":1,"quote":"Invented source.","alias":"Mai","canonical_id":"c1"}),
                _ => json!({"sentence":1,"after_quote":"Invented source.","level":"longer"}),
            }]);
            let reply = json!({"patches":[{"path":format!("/{collection}/0/sentence"),"value":id},
                {"path":format!("/{collection}/0/{key}"),"value":quote}]});
            let fake = Fake::start(move |body| {
                let payload: Value =
                    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                completion(if payload.get("allowed_fields").is_some() {
                    reply.clone()
                } else {
                    candidate.clone()
                })
            });
            let (client, auth) = client(&fake);
            let input = prompt(&[
                "Mai waited for Mai.",
                "An office worker spoke.",
                "PRIVATE_OTHER",
            ]);
            let dir = scratch();
            let journal = Journal::open(dir.path().join("journal.db")).unwrap();
            assert!(matches!(
                client.complete_with_policy(
                    &journal,
                    unit(),
                    &auth,
                    &input,
                    RequestPolicy::Send { retry: None },
                    |_| Err(AiError::Invalid("evidence"))
                ),
                Err(AiError::NeedsRepair(1))
            ));
            assert!(matches!(
                client.complete_with_policy(
                    &journal,
                    unit(),
                    &auth,
                    &input,
                    RequestPolicy::Repair { attempt: 1 },
                    |_| Ok(())
                ),
                Err(AiError::Invalid(_))
            ));
            assert_eq!(fake.received.lock().unwrap().len(), 2);
        }
    }
}

#[test]
fn ungrounded_or_over_budget_evidence_never_offers_a_repair() {
    let mut cases = Vec::new();
    let mut candidate = draft();
    candidate["temp_entities"] = json!([temp("Invented person", "Invented source.")]);
    cases.push((
        prompt(&["Mai waited.", "An office worker spoke.", "PRIVATE_OTHER"]),
        candidate,
    ));
    let mut candidate = draft();
    candidate["temp_entities"] = json!([temp("Paraphrase", &"雪".repeat(1201))]);
    cases.push((
        prompt(&[&"雪".repeat(1201), "Next.", "PRIVATE_OTHER"]),
        candidate,
    ));
    let mut candidate = draft();
    candidate["segments"][0]["last"] = json!(5);
    candidate["temp_entities"] = json!([temp("Paraphrase", "A.B.C.D.E.")]);
    cases.push((prompt(&["A.", "B.", "C.", "D.", "E."]), candidate));
    let mut candidate = draft();
    candidate["facts"] = json!([{"sentence":999,"quote":"Invented source.","kind":"diễn biến","claim":"Waited.","provenance":"stated"}]);
    cases.push((
        prompt(&["Mai waited.", "Next.", "PRIVATE_OTHER"]),
        candidate,
    ));
    let mut candidate = draft();
    candidate["aliases"] =
        json!([{"sentence":1,"quote":"Invented source.","alias":"Mai","canonical_id":"c99"}]);
    cases.push((
        prompt(&["Mai waited.", "Next.", "PRIVATE_OTHER"]),
        candidate,
    ));
    for (input, candidate) in cases {
        let fake = Fake::start(move |_| completion(candidate.clone()));
        let (client, auth) = client(&fake);
        let dir = scratch();
        let journal = Journal::open(dir.path().join("journal.db")).unwrap();
        let run = |policy| {
            client.complete_with_policy(&journal, unit(), &auth, &input, policy, |_| {
                Err(AiError::Invalid("evidence"))
            })
        };
        assert!(matches!(
            run(RequestPolicy::Send { retry: None }),
            Err(AiError::Invalid(_))
        ));
        assert!(matches!(
            run(RequestPolicy::Repair { attempt: 1 }),
            Err(AiError::NeedsConfirmation(1))
        ));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}
