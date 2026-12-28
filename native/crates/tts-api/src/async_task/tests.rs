use super::{
    AsyncError, PendingTask, Stage, finish, pending, pending_attempt, protocol, synthesize,
    synthesize_resumable,
};
use crate::test_http::{MockServer, http_reply, json_ok, sample_wav};
use crate::{Access, Failure, Provider, Speech};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    net::TcpListener,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tempfile::tempdir;
use url::Url;

fn build_ustar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(name, data) in entries {
        let mut hdr = [0u8; 512];
        let name_bytes = name.as_bytes();
        assert!(name_bytes.len() <= 100);
        hdr[..name_bytes.len()].copy_from_slice(name_bytes);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        hdr[124..136].copy_from_slice(size_oct.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].fill(b' ');
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        hdr[148..156].copy_from_slice(chk.as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.resize(out.len() + pad, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

fn assert_db_contains_no_secrets(root: &Path, forbidden: &[&str]) {
    for name in ["tts.sqlite3", "tts.sqlite3-wal", "tts.sqlite3-shm"] {
        let path = root.join(name);
        if !path.exists() {
            continue;
        }
        let raw = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&raw);
        for needle in forbidden {
            assert!(
                !text.contains(needle),
                "found forbidden token '{needle}' in {}",
                path.display()
            );
        }
    }
}

fn speech<'a>(voice: &'a str, text: &'a str, language: &'a str, emotion: &'a str) -> Speech<'a> {
    Speech {
        voice,
        text,
        language,
        emotion,
    }
}

#[test]
fn happy_path_persists_until_finish_isolates_credentials_and_hides_signed_urls() {
    let dir = tempdir().unwrap();
    // Seed sibling table to verify coexistence in tts.sqlite3.
    {
        let db = Connection::open(dir.path().join("tts.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE sibling_meta(id TEXT PRIMARY KEY, val TEXT NOT NULL);
             INSERT INTO sibling_meta VALUES ('k1', 'keep-me');",
        )
        .unwrap();
    }

    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let cdn = MockServer::start(move |req, sock| {
        assert_eq!(req.method, "GET");
        assert_eq!(
            req.target,
            "/bucket/audio.wav?Expires=1999999999&Signature=top-secret-sig"
        );
        assert!(
            !req.headers.contains_key("authorization"),
            "API key must never be forwarded to CDN download_url"
        );
        let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &cdn_wav));
    });

    let cdn_url = format!(
        "{}/bucket/audio.wav?Expires=1999999999&Signature=top-secret-sig",
        cdn.base("")
    );
    let query_turns = Arc::new(AtomicUsize::new(0));
    let qt = Arc::clone(&query_turns);
    let api = MockServer::start(move |req, sock| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer secret-minimax-key")
        );
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(body["model"], "speech-2.8-hd");
                assert_eq!(body["text"], "Xin chào thế giới");
                assert_eq!(body["voice_setting"]["voice_id"], "Vietnamese_gentle");
                assert!(body["voice_setting"].get("emotion").is_none());
                assert_eq!(body["audio_setting"]["audio_sample_rate"], 32000);
                assert_eq!(body["audio_setting"]["format"], "wav");
                assert_eq!(body["audio_setting"]["channel"], 1);
                assert_eq!(body["language_boost"], "Vietnamese");
                json_ok(json!({
                    "task_id": 95157322514444_u64,
                    "task_token": "eyJ-secret-task-token",
                    "file_id": 0,
                    "usage_characters": 17,
                    "base_resp": {"status_code": 0, "status_msg": "success"}
                }))
            }
            ("GET", "/v1/query/t2a_async_query_v2?task_id=95157322514444") => {
                let n = qt.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    json_ok(json!({
                        "task_id": 95157322514444_u64,
                        "status": "Processing",
                        "file_id": 0,
                        "base_resp": {"status_code": 0, "status_msg": "success"}
                    }))
                } else {
                    json_ok(json!({
                        "task_id": 95157322514444_u64,
                        "status": "Success",
                        "file_id": 778899_u64,
                        "base_resp": {"status_code": 0, "status_msg": "success"}
                    }))
                }
            }
            ("GET", "/v1/files/retrieve?file_id=778899") => json_ok(json!({
                "file": {
                    "file_id": "778899",
                    "bytes": wav.len(),
                    "filename": "output.wav",
                    "download_url": cdn_url
                },
                "base_resp": {"status_code": 0, "status_msg": "success"}
            })),
            other => panic!("unexpected MiniMax API request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    assert_eq!(pending(dir.path(), "job-1", "ch1:p0").unwrap(), None);

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "secret-minimax-key",
        model: "speech-2.8-hd",
    };
    let cancel = AtomicBool::new(false);
    let audio = synthesize(
        &access,
        &speech("Vietnamese_gentle", "Xin chào thế giới", "vi-VN", "whisper"),
        &cancel,
        dir.path(),
        "job-1",
        "ch1:p0",
        4,
        12,
    )
    .unwrap();
    assert_eq!(audio.pcm_hz, None);
    assert_eq!(audio.bytes, sample_wav(32_000));
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);

    // Record stays persisted until caller commits and calls finish().
    assert_eq!(
        pending(dir.path(), "job-1", "ch1:p0").unwrap(),
        Some((4, 12))
    );
    assert_eq!(
        pending_attempt(dir.path(), "job-1", 12).unwrap(),
        Some(PendingTask {
            part: "ch1:p0".to_owned(),
            slot: 4,
            attempt: 12,
            stage: Stage::Retrieve,
        })
    );

    assert_db_contains_no_secrets(
        dir.path(),
        &[
            "secret-minimax-key",
            "top-secret-sig",
            "eyJ-secret-task-token",
            "download_url",
            "Expires=",
        ],
    );

    // Wrong attempt must not clear the active record.
    finish(dir.path(), "job-1", "ch1:p0", 11).unwrap();
    assert_eq!(
        pending(dir.path(), "job-1", "ch1:p0").unwrap(),
        Some((4, 12))
    );

    // Matching attempt clears cleanly and is idempotent.
    finish(dir.path(), "job-1", "ch1:p0", 12).unwrap();
    assert_eq!(pending(dir.path(), "job-1", "ch1:p0").unwrap(), None);
    assert_eq!(pending_attempt(dir.path(), "job-1", 12).unwrap(), None);
    finish(dir.path(), "job-1", "ch1:p0", 12).unwrap();

    // Sibling table remains undisturbed.
    let db = Connection::open(dir.path().join("tts.sqlite3")).unwrap();
    let val: String = db
        .query_row("SELECT val FROM sibling_meta WHERE id = 'k1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(val, "keep-me");
}

#[test]
fn recovering_a_known_remote_id_cannot_authorize_a_second_send() -> anyhow::Result<()> {
    use crate::ledger::Ledger;
    let dir = tempdir()?;
    let root = dir.path();
    let mut ledger = Ledger::open(root)?;
    let id = ledger.begin("book", "piece")?;
    super::store::persist_created(
        root,
        "book",
        "piece",
        3,
        id,
        "speech-2.8-hd",
        "remote-one",
        None,
        None,
    )?;
    drop(ledger);
    let mut recovery = Ledger::open(root)?;
    assert_eq!(recovery.uncertain("book")?, Some(id));
    assert_eq!(recovery.requires_approval("book")?, None);
    assert!(recovery.begin("book", "piece").is_err());
    assert!(recovery.recover_remote("book", "piece", 7, id).is_err());
    recovery.recover_remote("book", "piece", 3, id)?;
    assert!(
        Ledger::open(root)?
            .recover_remote("book", "piece", 3, id)
            .is_err()
    );
    recovery.complete(id, "digest")?;
    finish(root, "book", "piece", id)?;
    assert_eq!(recovery.uncertain("book")?, None);
    Ok(())
}
#[test]
fn t13_network_drop_during_query_recovers_without_recreating_task() {
    let dir = tempdir().unwrap();
    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let cdn = MockServer::start(move |_, sock| {
        let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &cdn_wav));
    });
    let cdn_url = format!("{}/audio.wav", cdn.base(""));

    let query_calls = Arc::new(AtomicUsize::new(0));
    let qc = Arc::clone(&query_calls);
    let api =
        MockServer::start(
            move |req, sock| match (req.method.as_str(), req.target.as_str()) {
                ("POST", "/v1/t2a_async_v2") => {
                    let _ = sock.write_all(&json_ok(json!({
                        "task_id": "task-query-drop",
                        "base_resp": {"status_code": 0, "status_msg": "success"}
                    })));
                }
                ("GET", "/v1/query/t2a_async_query_v2?task_id=task-query-drop") => {
                    let turn = qc.fetch_add(1, Ordering::SeqCst);
                    if turn == 0 {
                        // Simulate abrupt TCP disconnect during first query.
                        return;
                    }
                    let _ = sock.write_all(&json_ok(json!({
                        "task_id": "task-query-drop",
                        "status": "Success",
                        "file_id": "file-q-1",
                        "base_resp": {"status_code": 0}
                    })));
                }
                ("GET", "/v1/files/retrieve?file_id=file-q-1") => {
                    let _ = sock.write_all(&json_ok(json!({
                        "file": {"download_url": cdn_url},
                        "base_resp": {"status_code": 0}
                    })));
                }
                other => panic!("unexpected request: {other:?}"),
            },
        );

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "mm-key",
        model: "speech-2.6-hd",
    };
    let cancel = AtomicBool::new(false);
    let unit = speech("Vietnamese_gentle", "Thì thầm", "vi", "whisper");

    let err = synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-q", "p1", 3, 10)
        .unwrap_err();
    assert_eq!(
        err,
        AsyncError::Resumable {
            failure: Failure::Uncertain,
            slot: 3,
            attempt: 10,
            stage: Stage::Query,
        }
    );
    assert!(err.is_resumable());
    assert_eq!(pending(dir.path(), "job-q", "p1").unwrap(), Some((3, 10)));
    assert_eq!(
        pending_attempt(dir.path(), "job-q", 10).unwrap(),
        Some(PendingTask {
            part: "p1".to_owned(),
            slot: 3,
            attempt: 10,
            stage: Stage::Query,
        })
    );

    // Verify 2.6 model preserved "whisper" emotion in create request.
    {
        let recorded = api.requests.lock().unwrap();
        let body: Value = serde_json::from_slice(&recorded[0].body).unwrap();
        assert_eq!(body["voice_setting"]["emotion"], "whisper");
    }

    // Second call adopts newer ledger attempt 11 on same slot 3 and recovers without re-creating.
    let audio = synthesize(&access, &unit, &cancel, dir.path(), "job-q", "p1", 3, 11).unwrap();
    assert_eq!(audio.bytes, sample_wav(32_000));
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);
    assert_eq!(pending(dir.path(), "job-q", "p1").unwrap(), Some((3, 11)));

    finish(dir.path(), "job-q", "p1", 11).unwrap();
    assert_eq!(pending(dir.path(), "job-q", "p1").unwrap(), None);
}

#[test]
fn t13_download_drop_cancellation_and_uncommitted_restart_skip_create_and_query() {
    let dir = tempdir().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancel);
    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let dl_calls = Arc::new(AtomicUsize::new(0));
    let dc = Arc::clone(&dl_calls);
    let cdn = MockServer::start(move |req, sock| {
        assert!(!req.headers.contains_key("authorization"));
        let n = dc.fetch_add(1, Ordering::SeqCst);
        if n < 2 {
            // Drop the first download and stall the next with a partial response.
            let truncated = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                cdn_wav.len()
            );
            let _ = sock.write_all(truncated.as_bytes());
            let _ = sock.write_all(&cdn_wav[..8]);
            if n == 1 {
                crate::test_http::cancel_and_expect_disconnect(sock, &trigger);
            }
            return;
        }
        let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &cdn_wav));
    });
    let cdn_url = format!("{}/audio.wav", cdn.base(""));

    let api = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => json_ok(json!({
                "task_id": "task-dl-1",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-dl-1") => json_ok(json!({
                "task_id": "task-dl-1",
                "status": "Success",
                "file_id": "file-dl-1",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/files/retrieve?file_id=file-dl-1") => json_ok(json!({
                "file": {"download_url": cdn_url},
                "base_resp": {"status_code": 0}
            })),
            other => panic!("unexpected request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    let unit = speech("Vietnamese_gentle", "Đoạn một", "vi", "");

    // Call 1 drops mid-download: file_id is already durably persisted.
    let err =
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-d", "p1", 2, 5).unwrap_err();
    assert_eq!(
        err,
        AsyncError::Resumable {
            failure: Failure::Uncertain,
            slot: 2,
            attempt: 5,
            stage: Stage::Download,
        }
    );
    assert_eq!(pending(dir.path(), "job-d", "p1").unwrap(), Some((2, 5)));

    // Cancellation during the signed GET must preserve the same remote file.
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-d", "p1", 2, 5).unwrap_err(),
        AsyncError::Resumable {
            failure: Failure::Cancelled,
            slot: 2,
            attempt: 5,
            stage: Stage::Download,
        }
    );
    assert_eq!(pending(dir.path(), "job-d", "p1").unwrap(), Some((2, 5)));
    cancel.store(false, Ordering::Release);

    // Resume skips create and query, retrieves fresh URL and succeeds.
    let audio1 = synthesize(&access, &unit, &cancel, dir.path(), "job-d", "p1", 2, 5).unwrap();
    assert_eq!(audio1.bytes, wav);

    // Simulate a crash before finish(): still skips create and query!
    let audio2 = synthesize(&access, &unit, &cancel, dir.path(), "job-d", "p1", 2, 5).unwrap();
    assert_eq!(audio2.bytes, wav);

    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);
    assert_eq!(api.count_matching("GET", "/v1/query/t2a_async_query_v2"), 1);
    assert_eq!(api.count_matching("GET", "/v1/files/retrieve"), 4);

    finish(dir.path(), "job-d", "p1", 5).unwrap();
    assert_eq!(pending(dir.path(), "job-d", "p1").unwrap(), None);
}

#[test]
fn t13_expired_signed_download_url_refreshes_fresh_url_without_recreating() {
    let dir = tempdir().unwrap();
    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let cdn = MockServer::start(move |req, sock| {
        assert!(!req.headers.contains_key("authorization"));
        let reply = match req.target.as_str() {
            "/dl/expired?Signature=old-expired-sig" => http_reply(
                "403 Forbidden",
                "application/xml",
                "",
                b"<Error><Code>AccessDenied</Code><Message>Request has expired</Message></Error>",
            ),
            "/dl/fresh?Signature=new-fresh-sig" => http_reply("200 OK", "audio/wav", "", &cdn_wav),
            other => panic!("unexpected CDN path: {other}"),
        };
        let _ = sock.write_all(&reply);
    });

    let old_url = format!("{}/dl/expired?Signature=old-expired-sig", cdn.base(""));
    let new_url = format!("{}/dl/fresh?Signature=new-fresh-sig", cdn.base(""));
    let retrieve_calls = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&retrieve_calls);
    let api = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => json_ok(json!({
                "task_id": "task-exp-url",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-exp-url") => json_ok(json!({
                "task_id": "task-exp-url",
                "status": "Success",
                "file_id": "file-exp-url",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/files/retrieve?file_id=file-exp-url") => {
                let n = rc.fetch_add(1, Ordering::SeqCst);
                let url = if n == 0 { &old_url } else { &new_url };
                json_ok(json!({
                    "file": {"download_url": url},
                    "base_resp": {"status_code": 0}
                }))
            }
            other => panic!("unexpected API request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    let cancel = AtomicBool::new(false);
    let audio = synthesize(
        &access,
        &speech("Vietnamese_gentle", "Thử hạn URL", "vi", ""),
        &cancel,
        dir.path(),
        "job-exp",
        "p1",
        1,
        1,
    )
    .unwrap();
    assert_eq!(audio.bytes, wav);
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);
    assert_eq!(api.count_matching("GET", "/v1/files/retrieve"), 2);
    assert_db_contains_no_secrets(dir.path(), &["old-expired-sig", "new-fresh-sig"]);
}

#[test]
fn t13_remote_failed_expired_and_unprovable_file_escalate_to_t12_without_auto_recreate() {
    let dir = tempdir().unwrap();
    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let cdn = MockServer::start(move |req, sock| {
        if req.target.starts_with("/gone") {
            let _ = sock.write_all(&http_reply("410 Gone", "text/plain", "", b"gone"));
        } else {
            let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &cdn_wav));
        }
    });
    let gone_url = format!("{}/gone", cdn.base(""));
    let ok_url = format!("{}/ok", cdn.base(""));

    let create_seq = Arc::new(AtomicUsize::new(0));
    let cs = Arc::clone(&create_seq);
    let query_seq = Arc::new(AtomicUsize::new(0));
    let qs = Arc::clone(&query_seq);
    let api = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => {
                let n = cs.fetch_add(1, Ordering::SeqCst);
                let tid = match n {
                    0 => "task-fail-1",
                    1 => "task-approved-2",
                    2 => "task-gone-3",
                    _ => panic!("unexpected extra create #{n}"),
                };
                json_ok(json!({
                    "task_id": tid,
                    "base_resp": {"status_code": 0}
                }))
            }
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-fail-1") => json_ok(json!({
                "task_id": "task-fail-1",
                "status": "Failed",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-approved-2") => json_ok(json!({
                "task_id": "task-approved-2",
                "status": "Success",
                "file_id": "file-ok-2",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/files/retrieve?file_id=file-ok-2") => json_ok(json!({
                "file": {"download_url": ok_url},
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-gone-3") => {
                let q = qs.fetch_add(1, Ordering::SeqCst);
                if q == 0 {
                    json_ok(json!({
                        "task_id": "task-gone-3",
                        "status": "Success",
                        "file_id": "file-gone-3",
                        "base_resp": {"status_code": 0}
                    }))
                } else {
                    json_ok(json!({
                        "task_id": "task-gone-3",
                        "status": "Expired",
                        "base_resp": {"status_code": 0}
                    }))
                }
            }
            ("GET", "/v1/files/retrieve?file_id=file-gone-3") => json_ok(json!({
                "file": {"download_url": gone_url},
                "base_resp": {"status_code": 0}
            })),
            other => panic!("unexpected request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    let cancel = AtomicBool::new(false);
    let unit = speech("Vietnamese_gentle", "Kiểm tra T12", "vi", "");

    // Subcase A: remote Failed -> Terminal(Uncertain), pending() becomes None.
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-t12", "p1", 1, 10)
            .unwrap_err(),
        AsyncError::Terminal(Failure::Uncertain)
    );
    assert_eq!(pending(dir.path(), "job-t12", "p1").unwrap(), None);

    // Calling again with same unapproved attempt 10 refuses to re-create.
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-t12", "p1", 1, 10)
            .unwrap_err(),
        AsyncError::Terminal(Failure::Uncertain)
    );
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);

    // Calling with a strictly newer T12-approved attempt 11 creates a new task and succeeds.
    let audio = synthesize(&access, &unit, &cancel, dir.path(), "job-t12", "p1", 1, 11).unwrap();
    assert_eq!(audio.bytes, wav);
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 2);

    // Subcase B: permanently expired download URL + Expired re-query -> Terminal(Uncertain).
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-t12", "p2", 1, 20)
            .unwrap_err(),
        AsyncError::Terminal(Failure::Uncertain)
    );
    assert_eq!(pending(dir.path(), "job-t12", "p2").unwrap(), None);
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 3);
}

#[test]
fn wrong_slot_and_rate_limit_preserve_recoverable_task_without_recreating() {
    let dir = tempdir().unwrap();
    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let cdn = MockServer::start(move |_, sock| {
        let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &cdn_wav));
    });
    let cdn_url = format!("{}/audio.wav", cdn.base(""));

    let q_calls = Arc::new(AtomicUsize::new(0));
    let qc = Arc::clone(&q_calls);
    let api = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => json_ok(json!({
                "task_id": "task-slot-1",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-slot-1") => {
                if qc.fetch_add(1, Ordering::SeqCst) == 0 {
                    http_reply(
                        "429 Too Many Requests",
                        "application/json",
                        "Retry-After: 5\r\n",
                        br#"{"base_resp":{"status_code":1002,"status_msg":"rate limit"}}"#,
                    )
                } else {
                    json_ok(json!({
                        "task_id": "task-slot-1",
                        "status": "Success",
                        "file_id": "file-slot-1",
                        "base_resp": {"status_code": 0}
                    }))
                }
            }
            ("GET", "/v1/files/retrieve?file_id=file-slot-1") => json_ok(json!({
                "file": {"download_url": cdn_url},
                "base_resp": {"status_code": 0}
            })),
            other => panic!("unexpected request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "slot-1-key",
        model: "speech-2.8-hd",
    };
    let cancel = AtomicBool::new(false);
    let unit = speech("Vietnamese_gentle", "Giữ slot", "vi", "");

    // Poll hits 429: resumable with Retry-After, task remains persisted on slot 1.
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-s", "p1", 1, 1).unwrap_err(),
        AsyncError::Resumable {
            failure: Failure::RateLimited(5),
            slot: 1,
            attempt: 1,
            stage: Stage::Query,
        }
    );

    // Mismatched slot 2 must refuse without re-creating or touching slot 1's record.
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-s", "p1", 2, 2).unwrap_err(),
        AsyncError::Resumable {
            failure: Failure::Uncertain,
            slot: 1,
            attempt: 1,
            stage: Stage::Query,
        }
    );
    assert_eq!(pending(dir.path(), "job-s", "p1").unwrap(), Some((1, 1)));
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);

    // Original slot 1 recovers and completes cleanly.
    let audio = synthesize(&access, &unit, &cancel, dir.path(), "job-s", "p1", 1, 1).unwrap();
    assert_eq!(audio.bytes, wav);
    assert_eq!(api.count_matching("POST", "/v1/t2a_async_v2"), 1);
}

#[test]
fn tar_archive_output_extracts_audio_and_rejects_malformed_tar() {
    let dir = tempdir().unwrap();
    let wav = sample_wav(32_000);
    let good_tar = build_ustar(&[
        ("output.titles", br#"[{"text":"hello"}]"#),
        ("output.extra", br#"{"audio_length":500}"#),
        ("audio/output.wav", &wav),
    ]);
    let no_audio_tar = build_ustar(&[("output.extra", br#"{"audio_length":0}"#)]);

    let cdn_replies = Arc::new(Mutex::new(VecDeque::from([
        http_reply("200 OK", "application/x-tar", "", &good_tar),
        http_reply("200 OK", "application/octet-stream", "", &good_tar),
        http_reply("200 OK", "application/x-tar", "", &no_audio_tar),
    ])));
    let cq = Arc::clone(&cdn_replies);
    let cdn = MockServer::start(move |_, sock| {
        let reply = cq.lock().unwrap().pop_front().unwrap();
        let _ = sock.write_all(&reply);
    });
    let cdn_url = format!("{}/package.tar", cdn.base(""));

    let seq = Arc::new(AtomicUsize::new(0));
    let sq = Arc::clone(&seq);
    let api = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => {
                let id = sq.fetch_add(1, Ordering::SeqCst) + 1;
                json_ok(json!({
                    "task_id": format!("tar-task-{id}"),
                    "file_id": format!("tar-file-{id}"),
                    "base_resp": {"status_code": 0}
                }))
            }
            ("GET", target) if target.starts_with("/v1/query/t2a_async_query_v2") => {
                json_ok(json!({
                    "status": "Success",
                    "base_resp": {"status_code": 0}
                }))
            }
            ("GET", target) if target.starts_with("/v1/files/retrieve") => json_ok(json!({
                "file": {"download_url": cdn_url},
                "base_resp": {"status_code": 0}
            })),
            other => panic!("unexpected request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = api.base("");
    let access = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    let cancel = AtomicBool::new(false);
    let unit = speech("Vietnamese_gentle", "Gói tar", "vi", "");

    // Both application/x-tar and application/octet-stream extract the embedded WAV,
    // and file_id returned during create is used when query omits file_id on Success.
    let a1 = synthesize(&access, &unit, &cancel, dir.path(), "job-tar", "p1", 1, 1).unwrap();
    assert_eq!(a1.bytes, wav);
    let a2 = synthesize(&access, &unit, &cancel, dir.path(), "job-tar", "p2", 1, 2).unwrap();
    assert_eq!(a2.bytes, wav);

    // Archive without an audio entry fails terminally with InvalidAudio.
    assert_eq!(
        synthesize_resumable(&access, &unit, &cancel, dir.path(), "job-tar", "p3", 1, 3)
            .unwrap_err(),
        AsyncError::Terminal(Failure::InvalidAudio)
    );
    assert_eq!(pending(dir.path(), "job-tar", "p3").unwrap(), None);
}

#[test]
fn security_validation_blocks_redirects_unsafe_urls_precreate_errors_and_handles_cancel() {
    let prod_base = Url::parse("https://api.minimax.io").unwrap();
    for good in [
        "https://minimax-algeng-chat-tts.oss-cn-wulanchabu.aliyuncs.com/out/1.wav?Expires=123&Signature=abc",
        "https://api.minimax.io/v1/files/retrieve_content?file_id=42",
        "https://cdn.minimaxi.com/audio/clip.mp3",
    ] {
        assert!(
            protocol::validate_download_url(good, &prod_base).is_ok(),
            "expected allowed url: {good}"
        );
    }
    for bad in [
        "http://minimax-algeng-chat-tts.oss-cn-wulanchabu.aliyuncs.com/out/1.wav",
        "https://evil.example/out.wav",
        "https://evilminimax.io/out.wav",
        "https://169.254.169.254/latest/meta-data",
        "https://127.0.0.1:8080/out.wav",
        "https://user:pass@api.minimax.io/out.wav",
        "https://api.minimax.io@evil.example/out.wav",
        "https://api.minimax.io/v1/../secret",
        "https://api.minimax.io/out.wav#frag",
        "https://api.minimax.io:8443/out.wav",
    ] {
        assert_eq!(
            protocol::validate_download_url(bad, &prod_base),
            Err(Failure::Unsupported),
            "expected rejected url: {bad}"
        );
    }

    // Redirect on CDN download must be blocked and never reach sink.
    let dir = tempdir().unwrap();
    let sink_hits = Arc::new(AtomicUsize::new(0));
    let sh = Arc::clone(&sink_hits);
    let sink = MockServer::start(move |_, sock| {
        sh.fetch_add(1, Ordering::SeqCst);
        let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &sample_wav(32_000)));
    });
    let location = format!("Location: {}/steal\r\n", sink.base(""));
    let redirect_cdn = MockServer::start(move |_, sock| {
        let _ = sock.write_all(&http_reply(
            "307 Temporary Redirect",
            "text/plain",
            &location,
            b"",
        ));
    });
    let redirect_url = format!("{}/dl", redirect_cdn.base(""));
    let api_redir = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => json_ok(json!({
                "task_id": "task-redir",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-redir") => json_ok(json!({
                "task_id": "task-redir",
                "status": "Success",
                "file_id": "file-redir",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/files/retrieve?file_id=file-redir") => json_ok(json!({
                "file": {"download_url": redirect_url},
                "base_resp": {"status_code": 0}
            })),
            other => panic!("unexpected request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let redir_base = api_redir.base("");
    let redir_access = Access {
        provider: Provider::MiniMax,
        base: &redir_base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    let cancel = AtomicBool::new(false);
    let unit = speech("Vietnamese_gentle", "Kiểm hướng", "vi", "");
    assert_eq!(
        synthesize_resumable(
            &redir_access,
            &unit,
            &cancel,
            dir.path(),
            "job-r",
            "p1",
            1,
            1
        )
        .unwrap_err(),
        AsyncError::Resumable {
            failure: Failure::Unsupported,
            slot: 1,
            attempt: 1,
            stage: Stage::Download,
        }
    );
    assert_eq!(sink_hits.load(Ordering::SeqCst), 0);

    // Pre-create errors (Unsent, Unauthorized, Quota, MissingVoice, mid-create drop) persist nothing.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_base = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let closed_access = Access {
        provider: Provider::MiniMax,
        base: &closed_base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    assert_eq!(
        synthesize_resumable(
            &closed_access,
            &unit,
            &cancel,
            dir.path(),
            "job-pre",
            "p0",
            1,
            1
        )
        .unwrap_err(),
        AsyncError::Terminal(Failure::Unsent)
    );
    assert_eq!(pending(dir.path(), "job-pre", "p0").unwrap(), None);

    let pre_replies = Arc::new(Mutex::new(VecDeque::from([
        json_ok(json!({"base_resp": {"status_code": 1004, "status_msg": "auth failed"}})),
        json_ok(json!({"base_resp": {"status_code": 1008, "status_msg": "insufficient balance"}})),
        json_ok(json!({"base_resp": {"status_code": 2013, "status_msg": "invalid voice_id"}})),
        Vec::new(), // Drop connection mid-create before receiving task_id -> Terminal(Uncertain).
    ])));
    let pq = Arc::clone(&pre_replies);
    let err_api = MockServer::start(move |_, sock| {
        let reply = pq.lock().unwrap().pop_front().unwrap();
        if !reply.is_empty() {
            let _ = sock.write_all(&reply);
        }
    });
    let err_base = err_api.base("");
    let err_access = Access {
        provider: Provider::MiniMax,
        base: &err_base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    for want in [
        Failure::Unauthorized,
        Failure::Quota,
        Failure::MissingVoice,
        Failure::Uncertain,
    ] {
        assert_eq!(
            synthesize_resumable(
                &err_access,
                &unit,
                &cancel,
                dir.path(),
                "job-pre",
                "p1",
                1,
                1
            )
            .unwrap_err(),
            AsyncError::Terminal(want)
        );
        assert_eq!(pending(dir.path(), "job-pre", "p1").unwrap(), None);
    }

    // Non-MiniMax provider rejected cleanly before network/DB.
    let other_provider = Access {
        provider: Provider::OpenAI,
        base: "https://api.openai.com/v1",
        key: "oa-key",
        model: "tts-1",
    };
    assert_eq!(
        synthesize_resumable(
            &other_provider,
            &unit,
            &cancel,
            dir.path(),
            "job-pre",
            "p2",
            1,
            1
        )
        .unwrap_err(),
        AsyncError::Terminal(Failure::Unsupported)
    );

    // Mid-poll cancellation preserves persisted task_id and later resume recovers without re-creating.
    let wav = sample_wav(32_000);
    let cdn_wav = wav.clone();
    let ok_cdn = MockServer::start(move |_, sock| {
        let _ = sock.write_all(&http_reply("200 OK", "audio/wav", "", &cdn_wav));
    });
    let ok_cdn_url = format!("{}/audio.wav", ok_cdn.base(""));
    let mid_cancel = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&mid_cancel);
    let q_turn = Arc::new(AtomicUsize::new(0));
    let qt = Arc::clone(&q_turn);
    let cancel_api = MockServer::start(move |req, sock| {
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/v1/t2a_async_v2") => json_ok(json!({
                "task_id": "task-cancel-1",
                "base_resp": {"status_code": 0}
            })),
            ("GET", "/v1/query/t2a_async_query_v2?task_id=task-cancel-1") => {
                if qt.fetch_add(1, Ordering::SeqCst) == 0 {
                    crate::test_http::cancel_and_expect_disconnect(sock, &cancel_trigger);
                    return;
                } else {
                    json_ok(json!({
                        "task_id": "task-cancel-1",
                        "status": "Success",
                        "file_id": "file-cancel-1",
                        "base_resp": {"status_code": 0}
                    }))
                }
            }
            ("GET", "/v1/files/retrieve?file_id=file-cancel-1") => json_ok(json!({
                "file": {"download_url": ok_cdn_url},
                "base_resp": {"status_code": 0}
            })),
            other => panic!("unexpected request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let cancel_base = cancel_api.base("");
    let cancel_access = Access {
        provider: Provider::MiniMax,
        base: &cancel_base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    assert_eq!(
        synthesize_resumable(
            &cancel_access,
            &unit,
            &mid_cancel,
            dir.path(),
            "job-c",
            "p1",
            1,
            1
        )
        .unwrap_err(),
        AsyncError::Resumable {
            failure: Failure::Cancelled,
            slot: 1,
            attempt: 1,
            stage: Stage::Query,
        }
    );
    assert_eq!(pending(dir.path(), "job-c", "p1").unwrap(), Some((1, 1)));

    mid_cancel.store(false, Ordering::Release);
    let recovered = synthesize(
        &cancel_access,
        &unit,
        &mid_cancel,
        dir.path(),
        "job-c",
        "p1",
        1,
        1,
    )
    .unwrap();
    assert_eq!(recovered.bytes, wav);
    assert_eq!(cancel_api.count_matching("POST", "/v1/t2a_async_v2"), 1);
}
