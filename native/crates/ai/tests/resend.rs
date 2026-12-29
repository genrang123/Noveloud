#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::*;
use rusqlite::Connection;
use serde_json::json;
use std::{
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use support::{Fake, completion, http, scratch};

fn unit() -> Unit<'static> {
    Unit {
        book: "sample",
        language: "vi",
        run: "test",
        chapter: 1,
        name: "pipeline/analysis",
    }
}

fn prompt() -> Prompt {
    Prompt {
        kind: "sample".into(),
        instruction: "Return ok.".into(),
        payload: json!({}),
        schema: json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}),
    }
}

fn client(fake: &Fake, configure: impl FnOnce(&mut ChatConfig)) -> (ChatClient, Consent) {
    let endpoint = Endpoint::parse(&fake.url).unwrap();
    let consent = Consent::confirmed(endpoint.clone(), unit().book, unit().language).unwrap();
    let mut config = ChatConfig::new(endpoint, "fixture");
    config.timeout = Duration::from_secs(3);
    configure(&mut config);
    (ChatClient::new(config, None).unwrap(), consent)
}

fn interrupted() -> Vec<u8> {
    http(
        "text/event-stream",
        "data: {\"choices\":[{\"delta\":{\"content\":\"{\"}}],\"usage\":{\"prompt_tokens\":7}}\n\n",
    )
}

#[test]
fn prescan_commits_both_intents_under_one_lock_and_validates_only_the_reply() {
    let dir = scratch();
    let path = dir.path().join("journal.db");
    let journal = Journal::open(&path).unwrap();
    let server_path = path.clone();
    let fake = Fake::start(move |_| {
        let reader = Journal::open(&server_path).unwrap();
        let rows = reader.history(unit()).unwrap();
        let intent = rows.last().unwrap();
        assert_eq!(intent.state, "uncertain");
        assert_eq!(
            reader.metadata(intent.id).unwrap().unwrap(),
            AttemptMetadata::default()
        );
        match rows.len() {
            1 => interrupted(),
            2 => completion(json!({"ok":true})),
            _ => panic!("unexpected send"),
        }
    });
    let prescan = Prompt {
        kind: "volume_prescan".into(),
        ..prompt()
    };
    let (other, auth) = client(&fake, |_| {});
    let same = prescan.clone();
    let (sender, consent) = client(&fake, |cfg| {
        cfg.resend_interrupted = Some(Box::new(move || {
            let reader = Journal::open(&path).unwrap();
            let rows = reader.history(unit()).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].state, "uncertain");
            assert_eq!(rows[0].usage.input, Some(7));
            let meta = reader.metadata(rows[0].id).unwrap().unwrap();
            assert_eq!(meta.sent, Some(true));
            assert_eq!(meta.failure_code, Some(FailureCode::Disconnected));
            assert!(meta.timings.total.is_some() && meta.timings.first_token.is_some());
            assert!(matches!(
                other.complete(&reader, unit(), &auth, &same, Some(rows[0].id)),
                Err(AiError::Busy)
            ));
            true
        }));
    });
    let mut validations = 0;
    let receipt = sender
        .complete_with_policy(
            &journal,
            unit(),
            &consent,
            &prescan,
            RequestPolicy::ResumePrescan,
            |_| {
                validations += 1;
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(validations, 1);
    assert_eq!(receipt.attempt, 2);
    assert_eq!(receipt.usage.input, Some(100));
    let (ordinary, auth) = client(&fake, |_| {});
    assert!(
        ordinary
            .complete(&journal, unit(), &auth, &prescan, None)
            .unwrap()
            .reused
    );
    let requests = fake.received.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
}

#[test]
fn losing_both_responses_requires_the_new_id_and_a_manual_retry_has_no_budget() {
    let fake = Fake::start(|_| interrupted());
    let (sender, auth) = client(&fake, |cfg| {
        let used = AtomicBool::new(false);
        cfg.resend_interrupted = Some(Box::new(move || {
            assert!(!used.swap(true, Ordering::SeqCst));
            true
        }));
    });
    let dir = scratch();
    let path = dir.path().join("journal.db");
    let run = |retry| {
        sender.complete(
            &Journal::open(&path).unwrap(),
            unit(),
            &auth,
            &prompt(),
            retry,
        )
    };
    assert!(matches!(run(None), Err(AiError::NeedsConfirmation(2))));
    assert!(matches!(run(Some(1)), Err(AiError::NeedsConfirmation(2))));
    assert!(matches!(run(None), Err(AiError::NeedsConfirmation(2))));
    let rows = Journal::open(&path).unwrap().history(unit()).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|r| r.state == "uncertain" && r.usage.input == Some(7))
    );
    assert_eq!(fake.received.lock().unwrap().len(), 2);
    assert!(matches!(run(Some(2)), Err(AiError::Uncertain(_))));
    assert!(matches!(run(None), Err(AiError::NeedsConfirmation(3))));
    assert_eq!(fake.received.lock().unwrap().len(), 3);
}

#[test]
fn opt_out_cancel_and_old_intents_never_authorize_another_send() {
    for cancel in [false, true] {
        let fake = Fake::start(|_| Vec::new());
        let (sender, auth) = client(&fake, |cfg| {
            if cancel {
                cfg.resend_interrupted = Some(Box::new(|| false));
            }
        });
        let dir = scratch();
        let path = dir.path().join("journal.db");
        let journal = Journal::open(&path).unwrap();
        assert!(matches!(
            sender.complete(&journal, unit(), &auth, &prompt(), None),
            Err(AiError::Uncertain(_))
        ));
        drop(journal);
        let (enabled, _) = client(&fake, |cfg| {
            cfg.resend_interrupted = Some(Box::new(|| panic!("old intent")))
        });
        let journal = Journal::open(&path).unwrap();
        assert!(matches!(
            enabled.complete(&journal, unit(), &auth, &prompt(), None),
            Err(AiError::NeedsConfirmation(1))
        ));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}

fn cut_short(mime: &str, body: &str) -> Vec<u8> {
    let mut response = http(mime, &format!("{body} "));
    response.pop();
    response
}

#[test]
fn header_loss_gateway_timeout_and_truncated_body_resend_once() {
    for (reply, code, sent) in [
        (Vec::new(), FailureCode::Disconnected, None),
        (
            b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\n\r\n".to_vec(),
            FailureCode::GatewayTimeout,
            Some(true),
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n{".to_vec(),
            FailureCode::Disconnected,
            Some(true),
        ),
        (
            cut_short(
                "application/json",
                r#"{"choices":[{"message":{"role":"assistant","content":"{\"ok\":tr"#,
            ),
            FailureCode::Disconnected,
            Some(true),
        ),
        (
            cut_short(
                "text/event-stream",
                "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"ok\\\":tr\"}}]}\n\n",
            ),
            FailureCode::Disconnected,
            Some(true),
        ),
    ] {
        let first = AtomicBool::new(true);
        let fake = Fake::start(move |_| {
            if first.swap(false, Ordering::SeqCst) {
                reply.clone()
            } else {
                completion(json!({"ok":true}))
            }
        });
        let (sender, auth) = client(&fake, |cfg| {
            cfg.reconnect = Some(Box::new(|| panic!("not a connect failure")));
            cfg.resend_interrupted = Some(Box::new(|| true));
        });
        let dir = scratch();
        let journal = Journal::open(dir.path().join("journal.db")).unwrap();
        let receipt = sender
            .complete(&journal, unit(), &auth, &prompt(), None)
            .unwrap();
        assert_eq!(receipt.attempt, 2);
        let first = journal.metadata(1).unwrap().unwrap();
        assert_eq!(first.failure_code, Some(code));
        assert_eq!(first.sent, sent);
        assert_eq!(fake.received.lock().unwrap().len(), 2);
    }
}

#[test]
fn stream_timeout_keeps_partial_usage_and_a_separate_budget() {
    let first = AtomicBool::new(true);
    let (release, wait) = std::sync::mpsc::channel();
    let fake = Fake::start_with_writer(move |_, socket| {
        if first.swap(false, Ordering::SeqCst) {
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"{\"}}],\"usage\":{\"prompt_tokens\":7}}\n\n").unwrap();
            socket.flush().unwrap();
            // Keep this response open until the client times out, then let the
            // single-threaded fake handle the new request immediately.
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
        } else {
            socket.write_all(&completion(json!({"ok":true}))).unwrap();
        }
    });
    let (sender, auth) = client(&fake, |cfg| {
        cfg.timeout = Duration::from_millis(300);
        cfg.streaming = true;
        cfg.resend_interrupted = Some(Box::new(move || release.send(()).is_ok()));
    });
    let dir = scratch();
    let journal = Journal::open(dir.path().join("journal.db")).unwrap();
    let receipt = sender
        .complete(&journal, unit(), &auth, &prompt(), None)
        .unwrap();
    assert_eq!(receipt.attempt, 2);
    assert_eq!(
        journal.metadata(1).unwrap().unwrap().failure_code,
        Some(FailureCode::ResponseTimeout)
    );
    assert_eq!(journal.history(unit()).unwrap()[0].usage.input, Some(7));
    assert_eq!(fake.received.lock().unwrap().len(), 2);
}

fn forbidden(cfg: &mut ChatConfig) {
    cfg.resend_interrupted = Some(Box::new(|| panic!("unexpected resend offer")));
}

#[test]
fn disconnect_with_buffered_final_or_ambiguous_bytes_requires_manual_confirmation() {
    for (mime, body) in [
        (
            "text/event-stream",
            r#"data: {"error":{"message":"blocked"}}"#,
        ),
        (
            "text/event-stream",
            r#"data: {"choices":[{"delta":{"refusal":"no"}}]}"#,
        ),
        (
            "text/event-stream",
            r#"data: {"choices":[{"finish_reason":"stop"}]}"#,
        ),
        ("text/event-stream", "data: [DONE]"),
        ("text/event-stream", "event: error"),
        ("text/event-stream", r#"data: {"error":"#),
        ("application/json", r#"{"error":{"message":"blocked"}}"#),
        (
            "application/json",
            r#"{"choices":[{"message":{"refusal":"no"}}]}"#,
        ),
        (
            "application/json",
            r#"{"choices":[{"message":{"content":"{\"ok\":true}"},"finish_reason":"stop"}]}"#,
        ),
    ] {
        let prefix = if mime == "text/event-stream" {
            "data: {\"choices\":[{\"delta\":{\"content\":\"{\"}}],\"usage\":{\"prompt_tokens\":7}}\n\n"
        } else {
            ""
        };
        // The socket closes one byte short. The final SSE line has no newline.
        let response = cut_short(mime, &format!("{prefix}{body}"));
        assert_manual_only(response, (!prefix.is_empty()).then_some(7));
    }
}

#[test]
fn incomplete_http_error_refusal_tool_and_final_bytes_need_approval() {
    for body in [
        r#"{"error":{"message":"blocked"#,
        r#"{"choices":[{"index":1,"message":{"content":"{"#,
        r#"{"choices":[{"message":{"content":"{","role":"assistant"#,
        r#"{"choices":[{"message":{"refusal":"declined"#,
        r#"{"choices":[{"message":{"tool_calls":[{"id":"call_"#,
        r#"{"choices":[{"message":{"function_call":{"name":"lookup"#,
        r#"{"choices":[{"message":{"content":"{\"ok\":true}"#,
        r#"{"choices":[{"message":{"content":"{\"ok\":true}"},"finish_reason":"st"#,
        r#"{"choices":[{"message":{"content":"{}"}}],"usage":{"total_tokens":3"#,
    ] {
        assert_manual_only(cut_short("application/json", body), None);
    }
}

#[test]
fn interrupted_stream_with_tool_or_final_content_needs_approval() {
    for delta in [
        json!({"tool_calls":[{"index":0,"id":"call_1"}]}),
        json!({"function_call":{"name":"lookup"}}),
        json!({"error":{"message":"blocked"}}),
        json!({"content":"{\"ok\":true}"}),
        json!({"content":"```json\n{\"ok\":true}\n```"}),
    ] {
        let event = json!({"choices":[{"delta":delta}]});
        let body = format!("data: {event}\n\n");
        assert_manual_only(http("text/event-stream", &body), None);
        assert_manual_only(cut_short("text/event-stream", &body), None);
    }
}

fn assert_manual_only(response: Vec<u8>, input_tokens: Option<u64>) {
    let fake = Fake::start(move |_| response.clone());
    let (sender, auth) = client(&fake, forbidden);
    let dir = scratch();
    let path = dir.path().join("journal.db");
    let run = || {
        sender.complete(
            &Journal::open(&path).unwrap(),
            unit(),
            &auth,
            &prompt(),
            None,
        )
    };
    assert!(matches!(run(), Err(AiError::Uncertain(_))));
    assert!(matches!(run(), Err(AiError::NeedsConfirmation(1))));
    let journal = Journal::open(&path).unwrap();
    let history = journal.history(unit()).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].state, "uncertain");
    assert_eq!(history[0].usage.input, input_tokens);
    assert_eq!(
        journal.metadata(1).unwrap().unwrap().failure_code,
        Some(FailureCode::Disconnected)
    );
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn unknown_or_rejected_responses_do_not_offer_a_resend() {
    let sse = |line: &str| http("text/event-stream", &format!("{line}\n\n"));
    for reply in [
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec(),
        b"malformed HTTP headers\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nwrong\r\n".to_vec(),
        http("application/json", "{"),
        http("application/json", r#"{"error":{"message":"rejected"}}"#),
        completion(json!({"ok":1})),
        sse("not an event"),
        sse("data: {"),
        sse("data: {}"),
        sse(r#"data: {"choices":[]}"#),
        sse(r#"data: {"choices":[{"delta":{}}],"usage":false}"#),
        sse(r#"data: {"error":{"message":"no"}}"#),
        sse(r#"data: {"choices":[{"delta":{"refusal":"no"}}]}"#),
        sse(r#"data: {"choices":[{"delta":{"content":3}}]}"#),
        sse(r#"data: {"choices":[{"finish_reason":"length"}]}"#),
        sse("data: [DONE]"),
    ] {
        let fake = Fake::start(move |_| reply.clone());
        let (sender, auth) = client(&fake, forbidden);
        let dir = scratch();
        let journal = Journal::open(dir.path().join("journal.db")).unwrap();
        assert!(
            sender
                .complete(&journal, unit(), &auth, &prompt(), None)
                .is_err()
        );
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}

#[test]
fn probes_rechecks_and_repairs_have_no_budget() {
    let draft = json!({"segments":[{"first":1,"last":1,"type":"dialogue","speaker_id":"n","addressee_kind":"character","addressee_id":"c1"}],"temp_entities":[]});
    let fake = Fake::start(move |v| {
        if v["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("Analyze")
        {
            completion(draft.clone())
        } else {
            Vec::new()
        }
    });
    let (sender, auth) = client(&fake, forbidden);
    let dir = scratch();
    let journal = Journal::open(dir.path().join("journal.db")).unwrap();
    assert!(matches!(
        sender.probe(
            &journal,
            Unit {
                name: "probe",
                ..unit()
            },
            &auth,
            None
        ),
        Err(AiError::Uncertain(_))
    ));
    let analysis = Prompt {
        kind: "script".into(),
        instruction: "Analyze".into(),
        schema: reader_script::prompt::Schema::AnalysisFixedPov.json(),
        payload: json!({"sentences":[{"id":1,"text":"Hello"}],"system_roles":{"n":"narrator","g":"crowd"},"registry":[{"id":"c1","canonical_name":"Mai"}]}),
    };
    let run = |policy| {
        sender.complete_with_policy(&journal, unit(), &auth, &analysis, policy, |_| {
            Err(AiError::Invalid("speaker"))
        })
    };
    assert!(matches!(
        run(RequestPolicy::ReplayOnly),
        Err(AiError::Invalid(_))
    ));
    assert!(matches!(
        run(RequestPolicy::Send { retry: None }),
        Err(AiError::NeedsRepair(2))
    ));
    assert!(matches!(
        run(RequestPolicy::RecheckAnalysis { attempt: 2 }),
        Err(AiError::NeedsRepair(2))
    ));
    assert!(matches!(
        run(RequestPolicy::Repair { attempt: 2 }),
        Err(AiError::Uncertain(_))
    ));
    assert!(matches!(
        run(RequestPolicy::Send { retry: None }),
        Err(AiError::NeedsRepair(3))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 3);
}

#[test]
fn failed_history_write_or_second_intent_cannot_dispatch_another_request() {
    for (operation, wait) in [
        ("UPDATE ON ai_attempts", false),
        (
            "INSERT ON ai_attempts WHEN EXISTS(SELECT 1 FROM ai_attempts)",
            true,
        ),
    ] {
        let fake = Fake::start(|_| interrupted());
        let (sender, auth) = client(&fake, |cfg| {
            cfg.resend_interrupted = Some(Box::new(move || {
                assert!(wait);
                true
            }));
        });
        let dir = scratch();
        let path = dir.path().join("journal.db");
        let journal = Journal::open(&path).unwrap();
        Connection::open(&path).unwrap().execute_batch(&format!("CREATE TRIGGER fail BEFORE {operation} BEGIN SELECT RAISE(ABORT,'simulated disk failure'); END;")).unwrap();
        assert!(matches!(
            sender.complete(&journal, unit(), &auth, &prompt(), None),
            Err(AiError::Storage(_))
        ));
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        assert_eq!(
            journal
                .metadata(1)
                .unwrap()
                .unwrap()
                .timings
                .total
                .is_some(),
            wait
        );
        assert!(matches!(
            sender.complete(&journal, unit(), &auth, &prompt(), None),
            Err(AiError::NeedsConfirmation(1))
        ));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}
