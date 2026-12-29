#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::*;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use support::{Fake, completion, http, scratch};

fn unit() -> Unit<'static> {
    Unit {
        book: "demo",
        language: "vi",
        run: "run-1",
        chapter: 1,
        name: "script",
    }
}
fn prompt() -> Prompt {
    Prompt {
        kind: "script".into(),
        instruction: "Analyze.".into(),
        payload: json!({"chapter":"I","sentences":[{"id":1,"text":"猫。"}],"system_roles":{"n":"Narrator"},"source_language":"ja","target_language":"vi"}),
        schema: json!({"type":"object","properties":{"speaker":{"type":"string","minLength":1}},"required":["speaker"],"additionalProperties":false}),
    }
}
fn setup(fake: &Fake, stream: bool, mode: ResponseMode) -> (ChatClient, Consent) {
    let ep = Endpoint::parse(&fake.url).unwrap();
    let auth = Consent::confirmed(ep.clone(), "demo", "vi").unwrap();
    let mut cfg = ChatConfig::new(ep, "fake-model");
    cfg.streaming = stream;
    cfg.mode = mode;
    cfg.timeout = Duration::from_secs(3);
    (ChatClient::new(cfg, None).unwrap(), auth)
}
#[test]
fn python_wire_fixture_and_sorted_unicode_digest() {
    let gold: Value = serde_json::from_str(include_str!("python_translation.json")).unwrap();
    let p = Prompt {
        kind: "script_translation".into(),
        instruction: "Translate.".into(),
        payload: gold["payload"].clone(),
        schema: json!({}),
    };
    let (instruction, wire) = prepare_prompt(&p).unwrap();
    assert_eq!(instruction, gold["instruction"]);
    assert_eq!(wire.to_string(), gold["wire"]);
    assert_eq!(p.payload, gold["payload"]);
    assert_eq!(
        fingerprint(&[json!("寿司"), json!({"z":0,"a":true})]).unwrap(),
        "7bd926c736c84bd12588ac1e2390e185277b2cc4b1387e94ef62016eafc11332"
    );
}
#[test]
fn ordinary_distinguishes_missing_content_from_empty_text() {
    let missing = "missing message content";
    let empty = "assistant content must be JSON";
    for (choices, expected) in [
        (json!({"0":{"message":{"content":"{}"}}}), missing),
        (json!([]), missing),
        (json!([null]), missing),
        (json!([{"message":false}]), missing),
        (json!([{"message":{"content":[]}}]), missing),
        (json!([{"finish_reason":"length"}]), "output token limit"),
        (
            json!([{"message":{"refusal":"no"}}]),
            "provider error or refusal",
        ),
        (json!([{"message":{"content":""}}]), empty),
    ] {
        let body = json!({"choices":choices,"usage":{"prompt_tokens":9}}).to_string();
        let fake = Fake::start(move |_| http("application/json", &body));
        let (c, auth) = setup(&fake, false, ResponseMode::JsonSchema);
        let tmp = scratch();
        let j = Journal::open(tmp.path().join("test.db")).unwrap();
        assert!(matches!(
            c.complete(&j, unit(), &auth, &prompt(), None),
            Err(AiError::Invalid(reason)) if reason == expected
        ));
        let attempt = &j.history(unit()).unwrap()[0];
        assert_eq!(attempt.usage.input, Some(9));
        let timings = j.metadata(attempt.id).unwrap().unwrap().timings;
        assert!(timings.first_token.is_none());
        assert_eq!(timings.decode.is_some(), expected == empty);
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}
#[test]
fn ordinary_reopens_and_reuses_once_with_input_including_cache() {
    let fake = Fake::start(|_| completion(json!({"speaker":"n"})));
    let (c, auth) = setup(&fake, false, ResponseMode::JsonSchema);
    let tmp = scratch();
    let path = tmp.path().join("test.db");
    for reused in [false, true] {
        let j = Journal::open(&path).unwrap();
        let result = c.complete(&j, unit(), &auth, &prompt(), None).unwrap();
        assert_eq!(result.reused, reused);
        assert_eq!(result.value, json!({"speaker":"n"}));
        assert_eq!(
            result.usage,
            Usage {
                input: Some(100),
                output: Some(25),
                cached: Some(80),
                reasoning: Some(10),
                total: Some(125)
            }
        );
        assert_eq!(j.history(unit()).unwrap().len(), 1);
    }
    let requests = fake.received.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let req = &requests[0];
    assert_eq!(req["max_tokens"], 131072);
    assert_eq!(req["stream"], false);
    assert_eq!(req["response_format"]["json_schema"]["strict"], true);
    assert_eq!(
        req["messages"][1]["content"],
        r#"{"source_language":"ja","target_language":"vi","system_roles":{"n":"Narrator"},"chapter":"I","sentences":[[1,"猫。"]]}"#
    );
}
#[test]
fn destination_guard_and_changed_unit_block_before_any_extra_send() {
    for bad in [
        "http://example.invalid/v1",
        "https://name:pass@example.invalid",
        "https://@example.invalid/v1",
        "https:///v1",
        "https://",
        "https://host/v1?x=1",
        "https://host/v1#z",
        "ftp://127.0.0.1",
        "http://127.0.0.1:0",
    ] {
        assert!(Endpoint::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(
        Endpoint::parse(" https://EXAMPLE.invalid:443/v1/// ").unwrap(),
        Endpoint::parse("https://example.invalid/v1").unwrap()
    );
    let fake = Fake::start(|_| completion(json!({"speaker":"n"})));
    let (c, auth) = setup(&fake, false, ResponseMode::Prompt);
    let tmp = scratch();
    let j = Journal::open(tmp.path().join("test.db")).unwrap();
    for (ep, book, lang) in [
        ("http://127.0.0.1:9/v1", "demo", "vi"),
        (&*fake.url, "other", "vi"),
        (&*fake.url, "demo", "de"),
    ] {
        let bad = Consent::confirmed(Endpoint::parse(ep).unwrap(), book, lang).unwrap();
        assert!(matches!(
            c.complete(&j, unit(), &bad, &prompt(), None),
            Err(AiError::Consent)
        ));
    }
    let mut p = prompt();
    p.schema = json!({"$ref":"https://example.invalid/schema"});
    assert!(matches!(
        c.complete(&j, unit(), &auth, &p, None),
        Err(AiError::Input(_))
    ));
    let mut p = prompt();
    p.payload["target_language"] = "it".into();
    assert!(matches!(
        c.complete(&j, unit(), &auth, &p, None),
        Err(AiError::Consent)
    ));
    assert!(j.history(unit()).unwrap().is_empty());
    c.complete(&j, unit(), &auth, &prompt(), None).unwrap();
    let mut changed = prompt();
    changed.payload["chapter"] = "II".into();
    assert!(matches!(
        c.complete(&j, unit(), &auth, &changed, None),
        Err(AiError::Changed)
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}
fn event(chunk: Value) -> String {
    format!("data: {chunk}\r\n\r\n")
}
#[test]
fn sse_handles_utf8_reasoning_and_usage_only_final_event() {
    let mut body = String::from(": heartbeat\n\n");
    body += &event(
        json!({"choices":[{"index":1,"delta":{"content":"skip"}},{"delta":{"reasoning_content":"ignore","content":"```json\n{\"speaker\":\""}}]}),
    );
    body += &event(json!({"choices":[{"delta":{"content":"猫\"}\n```"},"finish_reason":"stop"}]}));
    body += &event(
        json!({"choices":[],"usage":{"input_tokens":12,"output_tokens":true,"input_tokens_details":{"cached_tokens":3},"completion_tokens_details":{"reasoning_tokens":9007199254740992_u64}}}),
    );
    body += "data: [DONE]\r\n\r\n";
    let fake = Fake::start(move |_| http("text/event-stream; charset=utf-8", &body));
    let (c, auth) = setup(&fake, true, ResponseMode::Prompt);
    let tmp = scratch();
    let j = Journal::open(tmp.path().join("test.db")).unwrap();
    let result = c.complete(&j, unit(), &auth, &prompt(), None).unwrap();
    assert_eq!(result.value["speaker"], "猫");
    assert_eq!(
        result.usage,
        Usage {
            input: Some(12),
            cached: Some(3),
            ..Usage::default()
        }
    );
    let requests = fake.received.lock().unwrap();
    assert_eq!(requests[0]["stream_options"]["include_usage"], true);
}
#[test]
fn disconnect_and_stale_confirmation_never_resend() {
    let replies = Mutex::new(VecDeque::from([
        Vec::new(),
        http(
            "text/event-stream",
            &event(json!({"choices":[{"delta":{"content":"{}"}}]})),
        ),
        completion(json!({"speaker":"n"})),
    ]));
    let fake = Fake::start(move |_| replies.lock().unwrap().pop_front().unwrap());
    let (c, auth) = setup(&fake, true, ResponseMode::Prompt);
    let tmp = scratch();
    let path = tmp.path().join("test.db");
    let run = |retry| {
        c.complete(
            &Journal::open(&path).unwrap(),
            unit(),
            &auth,
            &prompt(),
            retry,
        )
    };
    assert!(matches!(run(None), Err(AiError::Uncertain(_))));
    let Err(AiError::NeedsConfirmation(first)) = run(None) else {
        panic!()
    };
    assert!(matches!(run(Some(first)), Err(AiError::Uncertain(_))));
    let Err(AiError::NeedsConfirmation(second)) = run(Some(first)) else {
        panic!()
    };
    assert_ne!(first, second);
    assert!(!run(Some(second)).unwrap().reused);
    assert!(run(None).unwrap().reused);
    assert_eq!(fake.received.lock().unwrap().len(), 3);
}
#[test]
fn http_redirect_status_invalid_schema_refusal_and_length_do_not_retry() {
    let redirect="HTTP/1.1 307 Temporary Redirect\r\nLocation: /v1/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_bytes().to_vec();
    let replies = Mutex::new(VecDeque::from([
        redirect,
        b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\n\r\n".to_vec(),
        completion(json!({"speaker":"n","extra":true})),
        http(
            "application/json",
            &json!({"choices":[{"message":{"content":"{}","refusal":"refused"}}]}).to_string(),
        ),
        http(
            "text/event-stream",
            &event(json!({"choices":[{"finish_reason":"length"}]})),
        ),
    ]));
    let fake = Fake::start(move |_| replies.lock().unwrap().pop_front().unwrap());
    let (c, auth) = setup(&fake, true, ResponseMode::JsonSchema);
    let tmp = scratch();
    let j = Journal::open(tmp.path().join("test.db")).unwrap();
    for (i, state) in ["http_error", "uncertain", "invalid", "invalid", "invalid"]
        .into_iter()
        .enumerate()
    {
        let u = Unit {
            chapter: i as i64,
            ..unit()
        };
        assert!(c.complete(&j, u, &auth, &prompt(), None).is_err());
        let h = j.history(u).unwrap();
        assert_eq!(h[0].state, state);
        if i == 2 {
            assert_eq!(h[0].usage.input, Some(100));
        }
        assert!(matches!(
            c.complete(&j, u, &auth, &prompt(), None),
            Err(AiError::NeedsConfirmation(_))
        ));
    }
    assert_eq!(fake.received.lock().unwrap().len(), 5);
}
#[test]
fn concurrent_workers_cannot_confirm_or_duplicate_an_active_send() {
    let (arrived, wait) = mpsc::channel();
    let (release, hold) = mpsc::channel();
    let fake = Fake::start(move |_| {
        arrived.send(()).unwrap();
        hold.recv_timeout(Duration::from_secs(4)).unwrap();
        completion(json!({"speaker":"n"}))
    });
    let (c, auth) = setup(&fake, false, ResponseMode::Prompt);
    let c = Arc::new(c);
    let tmp = scratch();
    let path = tmp.path().join("test.db");
    let j = Journal::open(&path).unwrap();
    let t = thread::spawn({
        let c = c.clone();
        let auth = auth.clone();
        move || {
            c.complete(
                &Journal::open(&path).unwrap(),
                unit(),
                &auth,
                &prompt(),
                None,
            )
        }
    });
    wait.recv_timeout(Duration::from_secs(4)).unwrap();
    let active = j.history(unit()).unwrap()[0].id;
    assert!(matches!(
        c.complete(&j, unit(), &auth, &prompt(), Some(active)),
        Err(AiError::Busy)
    ));
    release.send(()).unwrap();
    assert!(t.join().unwrap().is_ok());
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}
fn passage(text: String) -> Passage {
    Passage {
        text,
        metadata: json!({"type":"narration","speaker_id":"c1","emotion":"neutral"}),
        edited: None,
    }
}
#[test]
fn translation_batches_keep_edits_pause_resume_and_original_mode() {
    let fake = Fake::start(|req| {
        let p: Value =
            serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
        let rows = p["segments"].as_array().unwrap();
        assert!(rows.len() <= 50);
        let translated: Vec<_> = rows
            .iter()
            .map(|r| json!({"id":r["id"],"text":format!("dịch {}",r["text"].as_str().unwrap())}))
            .collect();
        completion(json!({"invalid":false,"translations":translated}))
    });
    let (c, auth) = setup(&fake, false, ResponseMode::JsonSchema);
    let tmp = scratch();
    let path = tmp.path().join("test.db");
    let j = Journal::open(&path).unwrap();
    let mut passages: Vec<_> = (1..=54).map(|i| passage(format!("源{i}"))).collect();
    let plan = plan_batches(&passages);
    assert_eq!(plan, vec![0..27, 27..54]);
    passages[26].edited = Some("Sửa tay".into());
    let task = Translation {
        unit: unit(),
        source_language: "ja",
        passages: &passages,
        context: &json!({"registry":[]}),
    };
    let mut checks = 0;
    assert_eq!(
        task.run(&j, Some((&c, &auth)), None, || {
            checks += 1;
            checks == 3
        })
        .unwrap(),
        ChapterResult::Paused
    );
    assert_eq!(fake.received.lock().unwrap().len(), 1);
    drop(j);
    let j = Journal::open(&path).unwrap();
    let ChapterResult::Complete(done) = task.run(&j, Some((&c, &auth)), None, || false).unwrap()
    else {
        panic!()
    };
    assert_eq!(done.len(), 54);
    assert_eq!(done[26], "Sửa tay");
    assert_eq!(done[53], "dịch 源54");
    let received = fake.received.lock().unwrap();
    assert_eq!(received.len(), 2);
    let p: Value =
        serde_json::from_str(received[1]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        p["preceding_translations"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "Sửa tay"
    );
    drop(received);
    let original = Translation {
        source_language: "vi-VN",
        ..task
    };
    let ChapterResult::Complete(text) = original.run(&j, None, None, || false).unwrap() else {
        panic!()
    };
    assert_eq!(text[0], "源1");
    assert_eq!(fake.received.lock().unwrap().len(), 2);
    assert_eq!(
        plan_batches(&[passage("私".repeat(8000)), passage("b".into())]),
        vec![0..1, 1..2]
    );
}
#[test]
fn translation_rejects_duplicate_missing_ambiguous_or_blank_rows() {
    let cases = [
        json!({"translations":[{"id":1,"text_vi":"a"},{"id":1,"text_vi":"b"}]}),
        json!({"translations":[]}),
        json!({"translations":[{"id":1,"text_vi":"a","text":"x"},{"id":2,"text_vi":"b"}]}),
        json!({"translations":[{"id":1,"text_vi":"a"},{"id":2,"text_vi":"  "}]}),
    ];
    let replies = Mutex::new(VecDeque::from(cases));
    let fake = Fake::start(move |_| completion(replies.lock().unwrap().pop_front().unwrap()));
    let (c, auth) = setup(&fake, false, ResponseMode::Prompt);
    let tmp = scratch();
    let j = Journal::open(tmp.path().join("test.db")).unwrap();
    let spans = [passage("A".into()), passage("B".into())];
    for chapter in 0..4 {
        let task = Translation {
            unit: Unit { chapter, ..unit() },
            source_language: "en",
            passages: &spans,
            context: &json!({}),
        };
        assert!(matches!(
            task.run(&j, Some((&c, &auth)), None, || false),
            Err(AiError::Invalid(_))
        ));
        assert!(matches!(
            task.run(&j, Some((&c, &auth)), None, || false),
            Err(AiError::NeedsConfirmation(_))
        ));
    }
    assert_eq!(fake.received.lock().unwrap().len(), 4);
}

#[test]
fn connectivity_probe_sends_only_synthetic_payload_and_validates_ok() {
    let fake = Fake::start(|body| {
        assert_eq!(body["max_tokens"], 131072);
        assert_eq!(
            body["messages"][1]["content"],
            r#"{"probe":"connectivity"}"#
        );
        completion(json!({"ok":false}))
    });
    let (client, consent) = setup(&fake, false, ResponseMode::JsonSchema);
    let dir = scratch();
    let journal = Journal::open(dir.path().join("probe.db")).unwrap();
    assert!(matches!(
        client.probe(&journal, unit(), &consent, None),
        Err(AiError::Invalid(_))
    ));
    assert!(matches!(
        client.probe(&journal, unit(), &consent, None),
        Err(AiError::NeedsConfirmation(_))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn journal_rejects_a_project_database_and_preserves_its_schema() {
    let tmp = scratch();
    let path = tmp.path().join("project.db");
    let project = rusqlite::Connection::open(&path).unwrap();
    project
        .execute_batch("CREATE TABLE chapters(id INTEGER PRIMARY KEY)")
        .unwrap();
    assert!(matches!(Journal::open(&path), Err(AiError::Input(_))));
    let count: i64 = project
        .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    assert!(!tmp.path().join("project.db.locks").exists());
}
