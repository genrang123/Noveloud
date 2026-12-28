#[path = "../../../test-support/reference.rs"]
mod reference;
#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::{
    AiError, ChatClient, ChatConfig, Consent, Endpoint, Journal, Prompt, RequestPolicy, Unit,
};
use reader_script::prompt::Schema;
use serde_json::{Value, json};
use support::{Fake, completion, http, scratch};

fn unit() -> Unit<'static> {
    Unit {
        book: "book",
        language: "vi",
        run: "first",
        chapter: 1,
        name: "pipeline/analysis",
    }
}
fn client(fake: &Fake, stream: bool) -> (ChatClient, Consent) {
    let ep = Endpoint::parse(&fake.url).unwrap();
    let auth = Consent::confirmed(ep.clone(), "book", "vi").unwrap();
    let mut config = ChatConfig::new(ep, "example");
    config.streaming = stream;
    (ChatClient::new(config, None).unwrap(), auth)
}
fn analysis() -> Prompt {
    Prompt {
        kind: "script".into(),
        instruction: "Analyze the sample".into(),
        schema: Schema::AnalysisFixedPov.json(),
        payload: json!({
        "sentences":[{"id":1,"text":"Hello, Mai!"},{"id":2,"text":"Mai turned."},{"id":3,"text":"PRIVATE_OTHER"}],
        "system_roles":{"n":"narrator","g":"crowd"},"registry":[{"id":"c1","canonical_name":"Mai"}],
        "manual_context":["PRIVATE_EDIT"],"source_text":"PRIVATE_SOURCE"}),
    }
}
fn draft() -> Value {
    json!({"segments":[{"first":1,"last":1,"type":"dialogue","speaker_id":"n","addressee_kind":"character","addressee_id":"c1"},
        {"first":2,"last":3,"type":"narration","speaker_id":"n"}],"temp_entities":[]})
}
fn patch(value: &str) -> Value {
    json!({"patches":[{"path":"/segments/0/speaker_id","value":value}]})
}

fn dispute() -> (Prompt, Value) {
    let mut input = analysis();
    input.payload["pov_type"] = json!("third_person");
    input.payload["pov_character_id"] = Value::Null;
    input.payload["manual_context"] = json!([]);
    input.payload["protected_boundaries"] = json!([]);
    input.payload["sentences"] = json!([{"id":1,"text":"Lights came on. "},{"id":2,"text":"Stay here. "},{"id":3,"text":"Wait! "},{"id":4,"text":"PRIVATE_OTHER"}]);
    let draft = json!({"segments":[{"first":1,"last":2,"type":"narration","speaker_id":"n"},{"first":2,"last":4,"type":"dialogue","speaker_id":"g"}],"temp_entities":[]});
    (input, draft)
}

#[test]
fn boundary_choice_is_bounded_and_does_not_change_other_fields() {
    let (input, rejected) = dispute();
    for (owner, sid, extra) in [
        ("left", 2, false),
        ("right", 2, false),
        ("unknown", 2, false),
        ("right", 1, false),
        ("right", 2, true),
    ] {
        let original = rejected.clone();
        let mut expected = rejected.clone();
        if owner == "left" {
            expected["segments"][1]["first"] = 3.into();
        } else {
            expected["segments"][0]["last"] = 1.into();
        }
        let fake = Fake::start(move |body| {
            let raw = body["messages"][1]["content"].as_str().unwrap();
            let request: Value = serde_json::from_str(raw).unwrap();
            if request.get("boundaries").is_none() {
                return completion(original.clone());
            }
            assert_eq!(
                request["boundaries"],
                json!([{"sentence":2,"left":"narration","right":"dialogue"}])
            );
            assert_eq!(request["sentences"].as_array().unwrap().len(), 3);
            assert!(!raw.contains("PRIVATE_") && !raw.contains("registry"));
            let mut result = json!({"choices":[{"sentence":sid,"owner":owner}]});
            if extra {
                result["choices"][0]["first"] = 1.into();
            }
            completion(result)
        });
        let (client, auth) = client(&fake, false);
        let dir = scratch();
        let path = dir.path().join("journal.db");
        let run = |policy| {
            client.complete_with_policy(
                &Journal::open(&path).unwrap(),
                unit(),
                &auth,
                &input,
                policy,
                |v| {
                    if v == &expected {
                        Ok(())
                    } else {
                        Err(AiError::Invalid("coverage"))
                    }
                },
            )
        };
        assert!(matches!(
            run(RequestPolicy::Send { retry: None }),
            Err(AiError::NeedsRepair(1))
        ));
        assert!(matches!(
            run(RequestPolicy::Send { retry: Some(1) }),
            Err(AiError::NeedsRepair(1))
        ));
        let repaired = run(RequestPolicy::Repair { attempt: 1 });
        if owner != "unknown" && sid == 2 && !extra {
            assert_eq!(repaired.unwrap().value, expected);
            assert!(run(RequestPolicy::ReplayOnly).unwrap().reused);
        } else {
            assert!(matches!(repaired, Err(AiError::Invalid(_))));
        }
        assert_eq!(fake.received.lock().unwrap().len(), 2);
    }
}

#[test]
fn boundary_choice_excludes_protected_inconsistent_and_oversized_ranges() {
    let (mut input, mut draft) = dispute();
    let plan =
        |input: &Prompt, draft: &Value| reader_script::disputed_sentences(&input.payload, draft);
    assert_eq!(plan(&input, &draft), Some(vec![(2, 0)]));
    input.payload["manual_context"] = json!([{"start":2,"end":7,"translation":"PRIVATE_EDIT"}]);
    assert_eq!(plan(&input, &draft), None);
    input.payload["manual_context"] = json!([]);
    input.payload["protected_boundaries"] = json!([3]);
    assert_eq!(plan(&input, &draft), None);
    input.payload["protected_boundaries"] = json!([]);
    input.payload["sentences"][1]["text"] = json!("🌊".repeat(1201));
    assert_eq!(plan(&input, &draft), None);
    input.payload["sentences"][1]["text"] = json!("🌊".repeat(1200));
    assert!(plan(&input, &draft).is_some());
    draft["segments"][0]["pov_type"] = json!("first_person");
    assert_eq!(plan(&input, &draft), None);
}

#[test]
fn boundary_limit_counts_disputes_and_omits_resolved_quotes() {
    let (mut input, mut draft) = dispute();
    for count in [4usize, 5] {
        let sentences = (1..=count * 2 + 1)
            .map(|id| json!({"id":id,"text":format!("Line {id}. ")}))
            .collect::<Vec<_>>();
        let rows=(0..=count).map(|i|{
            let (kind,speaker)=if i%2==0{("narration","n")}else{("dialogue","g")};
            json!({"first":(2*i).max(1),"last":(2*i+2).min(sentences.len()),"type":kind,"speaker_id":speaker})
        }).collect::<Vec<_>>();
        input.payload["sentences"] = sentences.into();
        draft["segments"] = rows.into();
        let actual = reader_script::disputed_sentences(&input.payload, &draft);
        if count == 4 {
            assert_eq!(actual, Some(vec![(2, 0), (4, 1), (6, 2), (8, 3)]));
        } else {
            assert_eq!(actual, None);
        }
    }
    let (mut input, draft) = dispute();
    input.payload["sentences"][1]["text"] = json!("“Stop. ");
    input.payload["sentences"][3]["text"] = json!("Wait!”");
    assert_eq!(
        reader_script::disputed_sentences(&input.payload, &draft),
        None
    );
}

#[test]
fn patches_are_scoped_and_never_publish_a_partial_result() {
    let mut duplicate = patch("g");
    duplicate["patches"]
        .as_array_mut()
        .unwrap()
        .push(patch("g")["patches"][0].clone());
    for invalid in [
        duplicate,
        patch("c1"),
        json!({"patches":[]}),
        json!({"patches":[{"path":"/segments/0/first","value":2}]}),
        json!({"patches":[{"path":"/segments/0/text_vi","value":"modified"}]}),
        json!({"patches":[{"path":"/segments/0/speaker_id","value":{},"extra":1}]}),
        json!({"patches":[{"path":"/segments/1/speaker_id","value":"g"}]}),
        patch("bad-domain"),
    ] {
        let fake = Fake::start(move |body| {
            if body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("allowed_fields")
            {
                completion(invalid.clone())
            } else {
                completion(draft())
            }
        });
        let (client, auth) = client(&fake, false);
        let dir = scratch();
        let journal = Journal::open(dir.path().join("test.db")).unwrap();
        let run = |policy| {
            client.complete_with_policy(&journal, unit(), &auth, &analysis(), policy, |v| {
                if v["segments"][0]["speaker_id"] == "g" {
                    Ok(())
                } else {
                    Err(AiError::Invalid("speaker"))
                }
            })
        };
        assert!(matches!(
            run(RequestPolicy::Send { retry: None }),
            Err(AiError::NeedsRepair(1))
        ));
        assert!(matches!(
            run(RequestPolicy::Send { retry: Some(1) }),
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
                .all(|r| r.state == "invalid")
        );
    }
}

#[test]
fn role_request_omits_private_context_and_preserves_unaffected_fields() {
    let mut input = analysis();
    input.payload["sentences"][0]["text"] = json!("雪".repeat(1300));
    let mut rejected = draft();
    rejected["temp_entities"] = json!([{"temp_id":"TEMP_boy","description":"a boy","gender":"male","canonical_name":"","sample_context":"PRIVATE_QUOTE"}]);
    rejected["segments"][1]["emotion"] = json!("neutral");
    let mut expected = rejected.clone();
    expected["segments"][0]["speaker_id"] = json!("TEMP_boy");
    let fake = Fake::start(move |body| {
        let raw = body["messages"][1]["content"].as_str().unwrap();
        let request: Value = serde_json::from_str(raw).unwrap();
        if request.get("allowed_fields").is_none() {
            return completion(rejected.clone());
        }
        assert!(!raw.contains("PRIVATE_"));
        assert_eq!(
            request["sentences"][0]["text"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            1200
        );
        assert_eq!(
            request["allowed_fields"],
            json!({"/segments/0/speaker_id":"n"})
        );
        assert_eq!(request["temp_entities"][0]["temp_id"], "TEMP_boy");
        completion(patch("TEMP_boy"))
    });
    let (client, auth) = client(&fake, false);
    let dir = scratch();
    let journal = Journal::open(dir.path().join("test.db")).unwrap();
    let run = |policy| {
        client.complete_with_policy(&journal, unit(), &auth, &input, policy, |v| {
            if v == &expected {
                Ok(())
            } else {
                Err(AiError::Invalid("speaker"))
            }
        })
    };
    assert!(matches!(
        run(RequestPolicy::Send { retry: None }),
        Err(AiError::NeedsRepair(1))
    ));
    assert_eq!(
        run(RequestPolicy::Repair { attempt: 1 }).unwrap().value,
        expected
    );
    assert!(run(RequestPolicy::ReplayOnly).unwrap().reused);
    assert_eq!(fake.received.lock().unwrap().len(), 2);
}

#[test]
fn listener_separator_typo_replays_the_original_capture_after_schema_rejection() {
    let expected = draft();
    let mut typo = expected.clone();
    let segment = typo["segments"][0].as_object_mut().unwrap();
    let kind = segment.remove("addressee_kind").unwrap();
    segment.insert("addressee_kind:".into(), kind);
    let sent = typo.clone();
    let fake = Fake::start(move |_| completion(sent.clone()));
    let (client, auth) = client(&fake, false);
    let dir = scratch();
    let path = dir.path().join("test.db");
    let prompt = analysis();
    let journal = Journal::open(&path).unwrap();
    let first = client
        .complete(&journal, unit(), &auth, &prompt, None)
        .unwrap();
    assert_eq!(first.value, expected);
    let raw = journal.response_text(first.attempt).unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), typo);
    let db = rusqlite::Connection::open(&path).unwrap();
    // Recreate an older journal, with the original parsed response stored as invalid.
    db.execute(
        "UPDATE ai_attempts SET state='invalid',failure_code='schema',result=response_text",
        [],
    )
    .unwrap();
    let recheck = |accept| {
        client.complete_with_policy(
            &journal,
            unit(),
            &auth,
            &prompt,
            RequestPolicy::RecheckAnalysis {
                attempt: first.attempt,
            },
            |value| {
                assert_eq!(value, &expected);
                if accept {
                    Ok(())
                } else {
                    Err(AiError::Invalid("invalid listener"))
                }
            },
        )
    };
    assert!(matches!(recheck(false), Err(AiError::NeedsConfirmation(_))));
    db.execute("UPDATE ai_attempts SET result='{}'", [])
        .unwrap();
    assert!(recheck(true).is_err());
    db.execute("UPDATE ai_attempts SET result=response_text", [])
        .unwrap();
    let checked = recheck(true).unwrap();
    assert!(checked.reused);
    assert_eq!(checked.attempt, first.attempt);
    assert_eq!(checked.usage, first.usage);
    assert_eq!(journal.response_text(first.attempt).unwrap().unwrap(), raw);
    let reopened = Journal::open(&path).unwrap();
    assert_eq!(
        client
            .complete(&reopened, unit(), &auth, &prompt, None)
            .unwrap()
            .value,
        expected
    );
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn listener_separator_typo_does_not_override_an_existing_field_or_hide_other_keys() {
    for field in ["addressee_kind:", "unrelated:"] {
        let mut value = draft();
        value["segments"][0][field] = json!("group");
        let fake = Fake::start(move |_| completion(value.clone()));
        let (client, auth) = client(&fake, false);
        let dir = scratch();
        let journal = Journal::open(dir.path().join("test.db")).unwrap();
        assert!(
            client
                .complete(&journal, unit(), &auth, &analysis(), None)
                .is_err()
        );
        assert!(
            client
                .complete_with_policy(
                    &journal,
                    unit(),
                    &auth,
                    &analysis(),
                    RequestPolicy::RecheckAnalysis { attempt: 1 },
                    |_| Ok(())
                )
                .is_err()
        );
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}

#[test]
fn recheck_pending_listener_repair_validates_the_bound_capture_without_sending() {
    let mut reply = draft();
    reply["segments"][0]["speaker_id"] = json!("c1");
    reply["segments"][0]["addressee_id"] = json!("f");
    let original = reply.clone();
    let fake = Fake::start(move |_| completion(reply.clone()));
    let (client, auth) = client(&fake, false);
    let dir = scratch();
    let path = dir.path().join("test.db");
    let prompt = analysis();
    let journal = Journal::open(&path).unwrap();
    let recheck = |attempt, valid| {
        client.complete_with_policy(
            &journal,
            unit(),
            &auth,
            &prompt,
            RequestPolicy::RecheckAnalysis { attempt },
            |value| {
                assert_eq!(value, &original);
                if valid {
                    Ok(())
                } else {
                    Err(AiError::Invalid("still invalid"))
                }
            },
        )
    };
    assert!(recheck(1, true).is_err());
    assert!(fake.received.lock().unwrap().is_empty());
    let old = client.complete_validated(&journal, unit(), &auth, &prompt, None, |_| {
        Err(AiError::Invalid("old listener rule"))
    });
    assert!(matches!(old, Err(AiError::NeedsRepair(1))));
    let saved = journal.response_text(1).unwrap();
    assert!(matches!(recheck(2, true), Err(AiError::Changed)));
    assert!(matches!(recheck(1, false), Err(AiError::NeedsRepair(1))));
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE ai_attempts SET response_text='{}'", [])
        .unwrap();
    assert!(recheck(1, true).is_err());
    db.execute("UPDATE ai_attempts SET response_text=?", [&saved])
        .unwrap();
    assert!(recheck(1, true).unwrap().reused);
    assert_eq!(journal.history(unit()).unwrap()[0].state, "done");
    assert_eq!(journal.response_text(1).unwrap(), saved);
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn repair_draft_is_bound_to_the_attempt_and_original_input() {
    let fake = Fake::start(|_| completion(draft()));
    let (client, auth) = client(&fake, false);
    let dir = scratch();
    let path = dir.path().join("test.db");
    let journal = Journal::open(&path).unwrap();
    let run = |prompt: &Prompt, policy| {
        client.complete_with_policy(&journal, unit(), &auth, prompt, policy, |_| {
            Err(AiError::Invalid("speaker"))
        })
    };
    assert!(matches!(
        run(&analysis(), RequestPolicy::Send { retry: None }),
        Err(AiError::NeedsRepair(1))
    ));
    let mut changed = analysis();
    changed.payload["sentences"][0]["text"] = json!("changed");
    assert!(matches!(
        run(&changed, RequestPolicy::Repair { attempt: 1 }),
        Err(AiError::Changed)
    ));
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute(
        "UPDATE ai_attempts SET repair_draft=replace(repair_draft,'c1','c2')",
        [],
    )
    .unwrap();
    assert!(matches!(
        run(&analysis(), RequestPolicy::Repair { attempt: 1 }),
        Err(AiError::Changed)
    ));
    db.execute(
        "UPDATE ai_attempts SET repair_draft=NULL,repair_digest=NULL",
        [],
    )
    .unwrap();
    assert!(matches!(
        run(&analysis(), RequestPolicy::Repair { attempt: 1 }),
        Err(AiError::NeedsConfirmation(1))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn rejected_listener_pairs_match_python_field_selection_and_merge() {
    // Same malformed listener variants as tests/test_script_repair.py, using
    // the actual fixed-POV schema and Python validator as the reference.
    let reference = reference::command()
        .args(["-c",r#"
import json
from pathlib import Path
from story_audiobook.pipeline.script_repair import repair_fields, apply_patches
import os
schema = json.loads((Path(os.environ['READER_NATIVE_SOURCE']) / 'crates/script/src/prompts/analysis_fixed.json').read_text('utf-8'))
payload = {'registry':[{'id':'c1'},{'id':'c2'}], 'system_roles':{'g':'crowd','n':'narrator'}}
pairs = [{'addressee_kind':kind, 'addressee_id':'c2'} for kind in ['group','self','unknown']]
pairs += [{'addressee_kind':'character'}, {'addressee_id':'c2'}]
pairs += [{'addressee_kind':'character','addressee_id':x} for x in [None,'m','f','g','SYS_EXTRA_MALE','SYS_EXTRA_FEMALE','c99','TEMP_MISSING']]
results = []
for pair in pairs:
    value = {'segments':[{'first':1,'last':3,'type':'dialogue','speaker_id':'c1',**pair}], 'temp_entities':[]}
    allowed = repair_fields(value, schema, payload)
    reply = {'patches':[{'path':'/segments/0/'+key,'value':v} for key,v in [('addressee_id','c2'),('addressee_kind','character')]]}
    results.append([value, allowed, reply, apply_patches(value,reply,allowed)])
print(json.dumps(results))
"#]).output().unwrap();
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let cases: Vec<[Value; 4]> = serde_json::from_slice(&reference.stdout).unwrap();
    assert_eq!(cases.len(), 13);
    for [candidate, allowed, patch, expected] in cases {
        let fake = Fake::start(move |body| {
            let request: Value =
                serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            if let Some(fields) = request.get("allowed_fields") {
                assert_eq!(fields, &allowed);
                completion(patch.clone())
            } else {
                completion(candidate.clone())
            }
        });
        let (client, auth) = client(&fake, false);
        let mut input = analysis();
        input.payload["registry"] = json!([{"id":"c1"},{"id":"c2"}]);
        let dir = scratch();
        let journal = Journal::open(dir.path().join("test.db")).unwrap();
        let run = |policy| {
            client.complete_with_policy(&journal, unit(), &auth, &input, policy, |v| {
                if v == &expected {
                    Ok(())
                } else {
                    Err(AiError::Invalid("listener"))
                }
            })
        };
        assert!(matches!(
            run(RequestPolicy::Send { retry: None }),
            Err(AiError::NeedsRepair(1))
        ));
        assert_eq!(
            run(RequestPolicy::Repair { attempt: 1 }).unwrap().value,
            expected
        );
        assert_eq!(fake.received.lock().unwrap().len(), 2);
    }
}

#[test]
fn local_syntax_recovery_keeps_translation_bytes_and_requires_complete_output() {
    let text = "Giữ nguyên \": ,] }{\" 🗻";
    let expected = json!({"translations":[{"id":1,"text_vi":text},{"id":2,"text_vi":"朝"}]});
    let broken = expected
        .to_string()
        .replace("},{\"id\":2", "} {\"id\":2")
        .replace("}]}", "},],}");
    for stream in [false, true] {
        for finish in ["stop", "length"] {
            let content = broken.clone();
            let fake = Fake::start(move |_| {
                if stream {
                    let part =
                        json!({"choices":[{"delta":{"content":content},"finish_reason":finish}]});
                    http(
                        "text/event-stream",
                        &format!("data: {part}\n\ndata: [DONE]\n\n"),
                    )
                } else {
                    http("application/json",&json!({"choices":[{"message":{"content":content},"finish_reason":finish}]}).to_string())
                }
            });
            let (client, auth) = client(&fake, stream);
            let dir = scratch();
            let journal = Journal::open(dir.path().join("test.db")).unwrap();
            let p = Prompt {
                kind: "script_translation".into(),
                schema: Schema::Translation.json(),
                instruction: "Translate".into(),
                payload: json!({}),
            };
            let run = || client.complete(&journal, unit(), &auth, &p, None);
            if finish == "stop" {
                assert_eq!(run().unwrap().value, expected);
                assert!(run().unwrap().reused);
            } else {
                assert!(matches!(run(), Err(AiError::Invalid(_))));
                assert!(matches!(run(), Err(AiError::NeedsConfirmation(_))));
            }
            assert_eq!(fake.received.lock().unwrap().len(), 1);
        }
    }
}
