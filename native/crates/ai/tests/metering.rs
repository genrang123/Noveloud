#[path = "../examples/support/mod.rs"]
mod support;
use reader_ai::*;
use rusqlite::Connection;
use serde_json::json;
use std::{io::Write, thread, time::Duration};
use support::{Fake, completion, http, scratch};

fn unit() -> Unit<'static> {
    Unit {
        book: "synthetic",
        language: "vi",
        run: "meter-1",
        chapter: 1,
        name: "probe",
    }
}
fn prompt() -> Prompt {
    Prompt {
        kind: "probe".into(),
        instruction: "Return ok.".into(),
        payload: json!({"private_source":"synthetic-payload-marker"}),
        schema: json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}),
    }
}
fn client(fake: &Fake, streaming: bool, timeout: Duration) -> (ChatClient, Consent) {
    let endpoint = Endpoint::parse(&fake.url).unwrap();
    let consent = Consent::confirmed(endpoint.clone(), unit().book, unit().language).unwrap();
    let mut config = ChatConfig::new(endpoint, "synthetic-model");
    config.streaming = streaming;
    config.timeout = timeout;
    (
        ChatClient::new(config, Some("synthetic-credential-marker")).unwrap(),
        consent,
    )
}
fn metadata(journal: &Journal) -> AttemptMetadata {
    journal
        .metadata(journal.history(unit()).unwrap().last().unwrap().id)
        .unwrap()
        .unwrap()
}
fn assert_duration(m: &AttemptMetadata) {
    assert!(m.timings.total.unwrap() >= 0.0);
    assert_eq!(m.timings.connect, None);
    if let Some(headers) = m.timings.headers {
        assert!(headers >= 0.0 && m.timings.total.unwrap() >= headers);
    }
    if let Some(first) = m.timings.first_token {
        assert!(first >= m.timings.headers.unwrap());
        assert!(m.timings.total.unwrap() >= first);
    }
}

#[test]
fn persisted_success_timing_for_ordinary_and_streaming_replay_is_unchanged() {
    for streaming in [false, true] {
        let fake = Fake::start_with_writer(move |_, socket| {
            thread::sleep(Duration::from_millis(25));
            if streaming {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap();
                // Empty role and reasoning events must not mark the first content.
                socket.write_all(b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\",\"reasoning_content\":\"private-reasoning-marker\"}}]}\n\n").unwrap();
                socket.flush().unwrap();
                thread::sleep(Duration::from_millis(25));
                socket.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"ok\\\":true}\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":4}}\n\ndata: [DONE]\n\n").unwrap();
            } else {
                socket.write_all(&completion(json!({"ok":true}))).unwrap();
            }
        });
        let (client, consent) = client(&fake, streaming, Duration::from_secs(3));
        let temp = scratch();
        let path = temp.path().join("meter.db");
        let journal = Journal::open(&path).unwrap();
        let receipt = client
            .complete(&journal, unit(), &consent, &prompt(), None)
            .unwrap();
        let m = metadata(&journal);
        assert_eq!(m.sent, Some(true));
        assert_eq!(m.http_status, Some(200));
        assert_eq!(m.failure_code, None);
        assert_duration(&m);
        assert!(m.timings.headers.unwrap() >= 20.0);
        assert!(m.timings.receive.is_some());
        assert!(m.timings.decode.is_some());
        if streaming {
            assert!(m.timings.first_token.unwrap() - m.timings.headers.unwrap() >= 20.0);
        }
        drop(journal);
        let reopened = Journal::open(&path).unwrap();
        let replay = client
            .complete(&reopened, unit(), &consent, &prompt(), None)
            .unwrap();
        assert!(replay.reused);
        assert_eq!(receipt.attempt, replay.attempt);
        assert_eq!(reopened.metadata(replay.attempt).unwrap(), Some(m));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
        let raw: (String, String) = Connection::open(&path)
            .unwrap()
            .query_row("SELECT timings,result FROM ai_attempts", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let persisted = format!("{raw:?}");
        for marker in [
            "synthetic-credential-marker",
            "synthetic-payload-marker",
            "private-reasoning-marker",
        ] {
            assert!(!persisted.contains(marker));
        }
    }
}

#[test]
fn persisted_failures_preserve_status_usage_and_no_resend_after_reopen() {
    let cases = [
        (false, b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 24\r\nConnection: close\r\n\r\nprivate-provider-marker!".to_vec(), "http_error", FailureCode::Http, Some(429), Some(true)),
        (false, b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), "uncertain", FailureCode::GatewayTimeout, Some(504), Some(true)),
        (false, Vec::new(), "uncertain", FailureCode::Disconnected, None, None),
        (false, http("application/json", "private-provider-marker"), "uncertain", FailureCode::Disconnected, Some(200), Some(true)),
        (false, completion(json!({"ok":"private-provider-marker"})), "invalid", FailureCode::Schema, Some(200), Some(true)),
        (true, http("text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"private-provider-marker\"}}],\"usage\":{\"prompt_tokens\":9}}\n\n"), "uncertain", FailureCode::Disconnected, Some(200), Some(true)),
        (true, http("text/event-stream", "data: {\"choices\":[{\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":9}}\n\n"), "invalid", FailureCode::Schema, Some(200), Some(true)),
    ];
    for (streaming, reply, state, code, status, sent) in cases {
        let fake = Fake::start(move |_| reply.clone());
        let (client, consent) = client(&fake, streaming, Duration::from_secs(3));
        let temp = scratch();
        let path = temp.path().join("failure.db");
        let journal = Journal::open(&path).unwrap();
        let error = client
            .complete(&journal, unit(), &consent, &prompt(), None)
            .unwrap_err();
        assert!(!error.to_string().contains("marker"));
        let m = metadata(&journal);
        assert_duration(&m);
        assert_eq!(m.sent, sent);
        assert_eq!(m.http_status, status);
        assert_eq!(m.failure_code, Some(code));
        let history = journal.history(unit()).unwrap();
        assert_eq!(history[0].state, state);
        if streaming {
            assert_eq!(history[0].usage.input, Some(9));
        }
        let id = history[0].id;
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        assert_eq!(journal.metadata(id).unwrap(), Some(m));
        assert!(
            matches!(client.complete(&journal, unit(), &consent, &prompt(), None), Err(AiError::NeedsConfirmation(n)) if n == id)
        );
        assert_eq!(fake.received.lock().unwrap().len(), 1);
        let db = Connection::open(&path).unwrap();
        let raw: (Option<String>, String, String) = db
            .query_row(
                "SELECT result,failure_code,timings FROM ai_attempts",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let should_retain_response = state == "invalid" && !streaming;
        assert_eq!(raw.0.is_some(), should_retain_response);
        assert_eq!(
            journal.response_text(id).unwrap().is_some(),
            should_retain_response
        );
        if should_retain_response {
            assert!(format!("{raw:?}").contains("private-provider-marker"));
        } else {
            assert!(!format!("{raw:?}").contains("marker"));
        }
    }
}

#[test]
fn legacy_metadata_migrates_without_changing_receipts_or_assuming_a_send() {
    let fake = Fake::start(|_| completion(json!({"ok":true})));
    let (client, consent) = client(&fake, false, Duration::from_secs(3));
    let temp = scratch();
    let path = temp.path().join("legacy.db");
    let journal = Journal::open(&path).unwrap();
    let result = client
        .complete(&journal, unit(), &consent, &prompt(), None)
        .unwrap();
    drop(journal);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("ALTER TABLE ai_attempts DROP COLUMN sent; ALTER TABLE ai_attempts DROP COLUMN http_status; ALTER TABLE ai_attempts DROP COLUMN failure_code; ALTER TABLE ai_attempts DROP COLUMN timings;").unwrap();
    let before: (String, String, String) = db
        .query_row("SELECT state,result,usage FROM ai_attempts", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    drop(db);
    for _ in 0..2 {
        let journal = Journal::open(&path).unwrap();
        assert_eq!(
            journal.metadata(result.attempt).unwrap(),
            Some(AttemptMetadata::default())
        );
        assert_eq!(journal.metadata(i64::MAX).unwrap(), None);
        let replay = client
            .complete(&journal, unit(), &consent, &prompt(), None)
            .unwrap();
        assert!(replay.reused);
        assert_eq!(replay.attempt, result.attempt);
        assert_eq!(replay.usage, result.usage);
    }
    let after = Connection::open(&path)
        .unwrap()
        .query_row("SELECT state,result,usage FROM ai_attempts", [], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap();
    assert_eq!(before, after);
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn failed_save_keeps_metadata_unknown_and_blocks_replay() {
    let fake = Fake::start(|_| completion(json!({"ok":true})));
    let (client, consent) = client(&fake, false, Duration::from_secs(3));
    let temp = scratch();
    let path = temp.path().join("save.db");
    let journal = Journal::open(&path).unwrap();
    Connection::open(&path).unwrap().execute_batch("CREATE TRIGGER fail_save BEFORE UPDATE ON ai_attempts BEGIN SELECT RAISE(ABORT,'simulated full disk'); END;").unwrap();
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::Storage(_))
    ));
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(metadata(&journal), AttemptMetadata::default());
    assert_eq!(journal.history(unit()).unwrap()[0].state, "uncertain");
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::NeedsConfirmation(_))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn timeout_after_dispatch_remains_uncertain_and_has_safe_metadata() {
    let fake = Fake::start(|_| {
        thread::sleep(Duration::from_millis(200));
        completion(json!({"ok":true}))
    });
    let (client, consent) = client(&fake, false, Duration::from_millis(75));
    let temp = scratch();
    let path = temp.path().join("timeout.db");
    let journal = Journal::open(&path).unwrap();
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::Uncertain(_))
    ));
    let m = metadata(&journal);
    assert_eq!(m.sent, None);
    assert_eq!(m.http_status, None);
    assert_eq!(m.failure_code, Some(FailureCode::ResponseTimeout));
    assert_eq!(m.timings.headers, None);
    assert_duration(&m);
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(metadata(&journal), m);
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::NeedsConfirmation(_))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn refused_loopback_connection_records_unsent_without_allowing_automatic_retry() {
    let fake = Fake::start(|_| completion(json!({"ok":true})));
    let (client, consent) = client(&fake, false, Duration::from_secs(3));
    drop(fake); // The allocated loopback listener is now closed.
    let temp = scratch();
    let path = temp.path().join("refused.db");
    let journal = Journal::open(&path).unwrap();
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::Uncertain(_))
    ));
    let m = metadata(&journal);
    assert_eq!(m.sent, Some(false));
    assert_eq!(m.http_status, None);
    assert_eq!(m.failure_code, Some(FailureCode::Connect));
    assert_duration(&m);
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(metadata(&journal), m);
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::NeedsConfirmation(_))
    ));
    assert_eq!(journal.history(unit()).unwrap().len(), 1);
}

#[test]
fn studio_reconnect_budget_is_limited_to_definite_pre_send_errors() {
    for (cancel, expected) in [(false, 4), (true, 1)] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint =
            Endpoint::parse(&format!("http://{}/v1", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        let auth = Consent::confirmed(endpoint.clone(), unit().book, unit().language).unwrap();
        let mut cfg = ChatConfig::new(endpoint, "fixture");
        cfg.reconnect = Some(Box::new(move || !cancel));
        let client = ChatClient::new(cfg, None).unwrap();
        let dir = scratch();
        let journal = Journal::open(dir.path().join("intents.db")).unwrap();
        assert!(
            client
                .complete(&journal, unit(), &auth, &prompt(), None)
                .is_err()
        );
        let record = metadata(&journal);
        assert_eq!(record.timings.connection_attempts, Some(expected));
        assert_eq!(record.sent, Some(false));
        assert_eq!(journal.history(unit()).unwrap().len(), 1);
    }
    for reply in [
        Vec::new(),
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec(),
    ] {
        let fake = Fake::start(move |_| reply.clone());
        let endpoint = Endpoint::parse(&fake.url).unwrap();
        let auth = Consent::confirmed(endpoint.clone(), unit().book, unit().language).unwrap();
        let mut cfg = ChatConfig::new(endpoint, "fixture");
        cfg.reconnect = Some(Box::new(|| panic!("request reached the server")));
        let client = ChatClient::new(cfg, None).unwrap();
        let dir = scratch();
        let journal = Journal::open(dir.path().join("intents.db")).unwrap();
        assert!(
            client
                .complete(&journal, unit(), &auth, &prompt(), None)
                .is_err()
        );
        assert_eq!(metadata(&journal).timings.connection_attempts, Some(1));
        assert_eq!(fake.received.lock().unwrap().len(), 1);
    }
}

#[test]
fn body_timeout_preserves_received_headers_partial_usage_and_content_time() {
    let fake = Fake::start_with_writer(|_, socket| {
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"{\"}}],\"usage\":{\"prompt_tokens\":9}}\n\n").unwrap();
        socket.flush().unwrap();
        thread::sleep(Duration::from_millis(300));
    });
    let (client, consent) = client(&fake, true, Duration::from_millis(150));
    let temp = scratch();
    let path = temp.path().join("body-timeout.db");
    let journal = Journal::open(&path).unwrap();
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::Uncertain(_))
    ));
    let m = metadata(&journal);
    assert_eq!(m.sent, Some(true));
    assert_eq!(m.http_status, Some(200));
    assert_eq!(m.failure_code, Some(FailureCode::ResponseTimeout));
    assert!(m.timings.headers.is_some());
    assert!(m.timings.first_token.is_some());
    assert!(m.timings.receive.is_some());
    assert_eq!(m.timings.decode, None);
    assert_duration(&m);
    assert_eq!(journal.history(unit()).unwrap()[0].usage.input, Some(9));
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(metadata(&journal), m);
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &prompt(), None),
        Err(AiError::NeedsConfirmation(_))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 1);
}

#[test]
fn rejected_consent_and_preparation_create_no_metered_attempt() {
    let fake = Fake::start(|_| completion(json!({"ok":true})));
    let (client, consent) = client(&fake, false, Duration::from_secs(3));
    let temp = scratch();
    let journal = Journal::open(temp.path().join("input.db")).unwrap();
    let bad = Consent::confirmed(Endpoint::parse(&fake.url).unwrap(), "other", "vi").unwrap();
    assert!(matches!(
        client.complete(&journal, unit(), &bad, &prompt(), None),
        Err(AiError::Consent)
    ));
    let bad = Prompt {
        schema: json!({"$ref":"https://example.invalid"}),
        ..prompt()
    };
    assert!(matches!(
        client.complete(&journal, unit(), &consent, &bad, None),
        Err(AiError::Input(_))
    ));
    assert!(journal.history(unit()).unwrap().is_empty());
    assert!(fake.received.lock().unwrap().is_empty());
}
