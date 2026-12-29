#[path = "../examples/support/mod.rs"]
#[allow(dead_code)]
mod support;

use reader_ai::{
    AiError, AttemptMetadata, ChatClient, ChatConfig, Completion, Consent, Endpoint, FailureCode,
    Journal, Result, Unit, Usage,
};
use serde_json::json;
use std::time::Duration;

const CONTENT: &str = concat!(
    r#"data: {"choices":[{"index":0,"delta":{"content":"{\"ok\":true}"}}]}"#,
    "\n\n"
);
const STOP: &str = concat!(
    r#"data: {"choices":[{"index":0,"finish_reason":"stop"}]}"#,
    "\n\n"
);
const USAGE: &str = concat!(
    r#"data: {"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":4}}"#,
    "\n\n"
);

fn probe(body: &str, disconnect: bool) -> (Result<Completion>, AttemptMetadata, Usage) {
    // Keep the declared Content-Length one byte too long on a real loopback socket.
    let reply = if disconnect {
        let mut bytes = support::http("text/event-stream", &format!("{body} "));
        bytes.pop();
        bytes
    } else {
        support::http("text/event-stream", body)
    };
    let fake = support::Fake::start(move |_| reply.clone());
    let endpoint = Endpoint::parse(&fake.url).unwrap();
    let unit = Unit {
        book: "synthetic",
        language: "vi",
        run: "stream",
        chapter: 1,
        name: "probe",
    };
    let consent = Consent::confirmed(endpoint.clone(), unit.book, unit.language).unwrap();
    let mut config = ChatConfig::new(endpoint, "synthetic");
    config.streaming = true;
    config.timeout = Duration::from_secs(3);
    let client = ChatClient::new(config, None).unwrap();
    let dir = support::scratch();
    let journal = Journal::open(dir.path().join("probe.db")).unwrap();
    let run = || client.probe(&journal, unit, &consent, None);
    let result = run();
    let mut history = journal.history(unit).unwrap();
    assert_eq!(history.len(), 1);
    let attempt = history.pop().unwrap();
    let metadata = journal.metadata(attempt.id).unwrap().unwrap();
    assert_eq!(metadata.http_status, Some(200));
    assert_eq!(metadata.timings.connection_attempts, Some(1));
    match &result {
        Ok(first) => {
            let saved = run().unwrap();
            assert!(saved.reused);
            assert_eq!(saved.value, first.value);
            assert_eq!(saved.usage, first.usage);
        }
        Err(_) => assert!(matches!(run(), Err(AiError::NeedsConfirmation(id)) if id == attempt.id)),
    }
    assert_eq!(fake.received.lock().unwrap().len(), 1);
    (result, metadata, attempt.usage)
}

#[test]
fn disconnect_after_stop_matches_eof_and_keeps_usage() {
    for (tail, input, output) in [("", None, None), (USAGE, Some(9), Some(4))] {
        let body = format!("{CONTENT}{STOP}{tail}").replace('\n', "\r\n");
        for disconnect in [false, true] {
            let (reply, metadata, usage) = probe(&body, disconnect);
            let reply = reply.unwrap();
            assert_eq!(reply.value, json!({"ok":true}));
            assert_eq!(reply.usage, usage);
            assert_eq!((usage.input, usage.output), (input, output));
            assert_eq!(metadata.failure_code, None);
            assert!(metadata.timings.decode.is_some());
        }
    }
}

#[test]
fn disconnect_requires_a_complete_stop_and_no_partial_or_failed_tail() {
    for tail in [
        String::new(),
        STOP.replace(":0", ":1"),
        STOP.strip_suffix('\n').unwrap().into(),
        format!("{STOP}data: {{\"error\":"),
        format!("{STOP}{}", USAGE.strip_suffix('\n').unwrap()),
        format!("{STOP}data: {{\"error\":{{}}}}\n\n"),
        format!("{STOP}event: error\n\n"),
        format!("{STOP}data: malformed\n\n"),
        format!("{STOP}data: {{\"choices\":[{{\"delta\":{{\"content\":\" \"}}}}]}}\n\n"),
    ] {
        let (result, metadata, usage) = probe(&format!("{CONTENT}{USAGE}{tail}"), true);
        assert!(matches!(result, Err(AiError::Uncertain(_))), "{tail:?}");
        assert_eq!(metadata.failure_code, Some(FailureCode::Disconnected));
        assert_eq!(usage.input, Some(9));
    }
}

#[test]
fn stop_does_not_bypass_decode_schema_or_domain_checks() {
    for (value, failure) in [
        ("tru", FailureCode::Schema),
        ("1", FailureCode::Schema),
        ("false", FailureCode::Validation),
    ] {
        let body = format!("{}{STOP}{USAGE}", CONTENT.replace("true", value));
        let (reply, metadata, usage) = probe(&body, true);
        assert!(matches!(reply, Err(AiError::Invalid(_))));
        assert_eq!(metadata.failure_code, Some(failure));
        assert_eq!(usage.output, Some(4));
    }
}
