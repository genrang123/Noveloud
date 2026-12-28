use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use reader_ai::{AiError, ChatClient, ChatConfig, Consent, Endpoint};
use reader_pipeline::{
    ChapterInput, ChapterKey, Phase, Pipeline, PipelineError, Retry, RunState, StartMode,
};
use reader_script::analysis::PovType;
use rusqlite::Connection;
use serde_json::{Value, json};

struct RecordedCall {
    phase: Phase,
    payload: Value,
    instruction: String,
}

struct Server {
    addr: SocketAddr,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(mut reply: impl FnMut(Phase, &Value, &str) -> Option<Value> + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let worker_stop = stop.clone();
        let worker_calls = calls.clone();
        let thread = thread::spawn(move || {
            let mut batch = 0;
            for socket in listener.incoming() {
                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                let mut socket = socket.unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let body = read_request(&mut socket);
                let instruction = body["messages"][0]["content"].as_str().unwrap().to_owned();
                let payload: Value =
                    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                let phase = if payload.get("chapters").is_some() {
                    Phase::Prescan
                } else if payload.get("source_text").is_some()
                    || payload.get("source_excerpts").is_some()
                {
                    Phase::Reconciliation
                } else if payload.get("system_roles").is_some() {
                    Phase::Analysis
                } else {
                    batch += 1;
                    Phase::Translation { batch }
                };
                let response = reply(phase, &payload, &instruction);
                worker_calls.lock().unwrap().push(RecordedCall {
                    phase,
                    payload,
                    instruction,
                });
                if let Some(value) = response {
                    let message = json!({
                        "choices": [{"message": {"content": value.to_string()}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 25, "total_tokens": 125}
                    })
                    .to_string();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
                        message.len()
                    )
                    .unwrap();
                }
            }
        });
        Self {
            addr,
            calls,
            stop,
            thread: Some(thread),
        }
    }

    fn client(&self, key: &ChapterKey) -> (ChatClient, Consent) {
        let endpoint = Endpoint::parse(&format!("http://{}/v1", self.addr)).unwrap();
        let consent =
            Consent::confirmed(endpoint.clone(), &key.book, &key.target_language).unwrap();
        let mut config = ChatConfig::new(endpoint, "local-fixture");
        config.timeout = Duration::from_secs(4);
        (ChatClient::new(config, None).unwrap(), consent)
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn phases(&self) -> Vec<Phase> {
        self.calls.lock().unwrap().iter().map(|c| c.phase).collect()
    }

    fn prescan_payloads(&self) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.phase == Phase::Prescan)
            .map(|c| c.payload.clone())
            .collect()
    }

    fn prescan_instructions(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.phase == Phase::Prescan)
            .map(|c| c.instruction.clone())
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        let result = self.thread.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn read_request(socket: &mut TcpStream) -> Value {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "POST /v1/chat/completions HTTP/1.1");
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        assert!(!name.eq_ignore_ascii_case("authorization"));
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .unwrap()
}

fn make_chapter(book: &str, run: &str, chapter: i64, source: String) -> ChapterInput {
    ChapterInput {
        key: ChapterKey {
            book: book.into(),
            run: run.into(),
            chapter,
            target_language: "original".into(),
        },
        title: format!("Chương {chapter}"),
        source,
        source_language: "vi".into(),
        registry: Vec::new(),
        edits: Vec::new(),
        address_preferences: Vec::new(),
    }
}

fn padded_chapter(book: &str, run: &str, chapter: i64, lead: &str, bytes: usize) -> ChapterInput {
    let filler = "Cây cổ thụ đứng lặng bên bờ sông vắng. ";
    let mut text = format!("{lead}\n\n");
    while text.len() < bytes {
        text.push_str(filler);
    }
    make_chapter(book, run, chapter, text)
}

fn narration_analysis(payload: &Value) -> Value {
    let segments: Vec<_> = payload["sentences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sentence| {
            let id = &sentence[0];
            json!({"first": id, "last": id, "type": "narration", "speaker_id": "n"})
        })
        .collect();
    json!({"segments": segments, "temp_entities": []})
}

fn third_person_povs(payload: &Value) -> Value {
    Value::Array(
        payload["chapters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| json!({"chapter": c["id"], "pov_type": "third_person", "pov_character_id": null}))
            .collect(),
    )
}

#[test]
fn oversized_legacy_attempt_cannot_bypass_confirmation_by_partitioning() {
    let dir = scratch();
    let path = dir.path().join("checkpoint.sqlite3");
    let chapter = padded_chapter("legacy", "run-1", 1, "Mai", 110000);
    let pipeline = Pipeline::open(&path).unwrap();
    let id = reader_ai::fingerprint(&[
        json!("legacy"),
        json!("original"),
        json!("run-1"),
        json!(1),
        json!("pipeline/prescan"),
    ])
    .unwrap();
    Connection::open(&path).unwrap().execute("INSERT INTO ai_attempts(unit,fingerprint,book,language,run,chapter,name,state) VALUES(?,'old','legacy','original','run-1',1,'pipeline/prescan','uncertain')",[id]).unwrap();
    let server = Server::start(|_, _, _| None);
    let (client, consent) = server.client(&chapter.key);
    let error = pipeline
        .run_volume(&[chapter], &client, &consent, None, |_, _| false)
        .unwrap_err();
    assert!(
        matches!(
            error,
            PipelineError::Request {
                phase: Phase::Prescan,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(server.call_count(), 0);
}

#[test]
fn small_volume_preserves_unpartitioned_prescan_unit_and_receipt() {
    let inputs = vec![
        make_chapter("small-book", "run-1", 1, "Mai đứng đợi.".into()),
        make_chapter("small-book", "run-1", 2, "Lan bước tới.".into()),
    ];
    let server = Server::start(|phase, payload, _| match phase {
        Phase::Prescan => Some(json!({
            "new_or_updated_characters": [{
                "id": "char_mai",
                "canonical_name": "Mai",
                "aliases": [],
                "gender": "female",
                "traits": "",
                "evidence": [{"chapter": 1, "quote": "Mai đứng đợi."}],
            }],
            "chapter_povs": third_person_povs(payload),
        })),
        Phase::Analysis => Some(narration_analysis(payload)),
        _ => panic!("unexpected phase {phase:?}"),
    });
    let (client, consent) = server.client(&inputs[0].key);
    let dir = scratch();
    let pipeline = Pipeline::open(dir.path().join("checkpoint.sqlite3")).unwrap();
    let output = pipeline
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap()
        .unwrap();
    assert_eq!(output.len(), 2);
    assert_eq!(server.prescan_payloads().len(), 1);
    assert!(
        !server.prescan_instructions()[0].contains("bounded context partition"),
        "small input should use standard unpartitioned prescan prompt"
    );
    let history = pipeline.history(&inputs[0].key, Phase::Prescan).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].name, "pipeline/prescan");
    assert_eq!(history[0].state, "done");
}

#[test]
fn oversized_volume_partitions_propagates_deterministically_and_replays_after_reopen() {
    let inputs = vec![
        padded_chapter(
            "oversized-book",
            "run-1",
            1,
            "Mai mỉm cười chào khách.",
            36_000,
        ),
        padded_chapter("oversized-book", "run-1", 2, "Bến đò sáng sớm.", 36_000),
        padded_chapter(
            "oversized-book",
            "run-1",
            3,
            "Cô gái áo đỏ bước lên thuyền.",
            36_000,
        ),
        padded_chapter(
            "oversized-book",
            "run-1",
            4,
            "Tôi nhớ lại ngày hôm ấy.",
            36_000,
        ),
    ];

    let server = Server::start(|phase, payload, _| match phase {
        Phase::Prescan => {
            let chapters = payload["chapters"].as_array().unwrap();
            let ids: Vec<i64> = chapters.iter().map(|c| c["id"].as_i64().unwrap()).collect();
            let registry = payload["registry"].as_array().unwrap();
            if ids.contains(&1) {
                assert!(registry.is_empty());
                Some(json!({
                    "new_or_updated_characters": [{
                        "id": "char_p1",
                        "canonical_name": "Mai",
                        "aliases": [],
                        "gender": "unknown",
                        "traits": "",
                        "evidence": [{"chapter": 1, "quote": "Mai mỉm cười chào khách."}],
                    }],
                    "chapter_povs": third_person_povs(payload),
                }))
            } else {
                // Partition 1's character must be deterministically propagated into Partition 2's registry.
                assert_eq!(registry.len(), 1);
                let mai_id = registry[0]["id"].as_str().unwrap();
                assert!(mai_id.starts_with("char_native_"));
                assert_eq!(registry[0]["canonical_name"], "Mai");
                let mut copied_id = mai_id.to_owned();
                copied_id.remove("char_native_".len() + 25);
                Some(json!({
                    "new_or_updated_characters": [{
                        "id": mai_id,
                        "canonical_name": "Mai",
                        "aliases": ["Cô gái áo đỏ"],
                        "gender": "female",
                        "traits": "bình tĩnh",
                        "evidence": [{"chapter": 3, "quote": "Cô gái áo đỏ bước lên thuyền."}],
                    }],
                    "chapter_povs": [
                        {"chapter": 3, "pov_type": "third_person", "pov_character_id": null},
                        {"chapter": 4, "pov_type": "first_person", "pov_character_id": copied_id},
                    ],
                }))
            }
        }
        Phase::Analysis => Some(narration_analysis(payload)),
        _ => panic!("unexpected phase {phase:?}"),
    });

    let (client, consent) = server.client(&inputs[0].key);
    let dir = scratch();
    let journal = dir.path().join("checkpoint.sqlite3");
    let pipeline = Pipeline::open(&journal).unwrap();
    let output = pipeline
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap()
        .unwrap();

    assert_eq!(output.len(), 4);
    let prescan_payloads = server.prescan_payloads();
    assert_eq!(prescan_payloads.len(), 2);
    assert!(
        server
            .prescan_instructions()
            .iter()
            .all(|inst| inst.contains("bounded context partition"))
    );
    let p1_ids: Vec<_> = prescan_payloads[0]["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    let p2_ids: Vec<_> = prescan_payloads[1]["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(p1_ids, [1, 2]);
    assert_eq!(p2_ids, [3, 4]);

    // Propagated alias, enriched metadata, and chapter 4 first-person POV all landed cleanly.
    let [mai] = output[3].registry.as_slice() else {
        panic!("expected one character in final registry");
    };
    assert_eq!(mai.canonical_name, "Mai");
    assert_eq!(mai.aliases, ["Cô gái áo đỏ"]);
    assert_eq!(mai.gender, "female");
    assert_eq!(mai.traits, "bình tĩnh");
    assert_eq!(output[3].passages[0].pov.pov_type, PovType::FirstPerson);
    assert_eq!(
        output[3].passages[0].pov.pov_character_id.as_deref(),
        Some(mai.id.as_str())
    );

    let history = pipeline.history(&inputs[0].key, Phase::Prescan).unwrap();
    assert_eq!(
        history.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["pipeline/prescan/1", "pipeline/prescan/2"]
    );
    assert!(
        output[0]
            .receipts
            .iter()
            .take(2)
            .all(|r| r.phase == Phase::Prescan && !r.reused)
    );

    // An older validator rejected this POV. Continue must reuse the exact capture.
    let calls_before_reopen = server.call_count();
    drop(pipeline);
    let db = Connection::open(&journal).unwrap();
    let capture = || {
        db.query_row(
            "SELECT response_text,result,usage FROM ai_attempts WHERE id=?",
            [history[1].id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .unwrap()
    };
    let original = capture();
    let raw: Value = serde_json::from_str(&original.0).unwrap();
    assert_eq!(
        raw["chapter_povs"][1]["pov_character_id"]
            .as_str()
            .unwrap()
            .len(),
        mai.id.len() - 1
    );
    db.execute(
        "UPDATE ai_attempts SET state='invalid',failure_code='validation' WHERE id=?",
        [history[1].id],
    )
    .unwrap();
    let reopened = Pipeline::open(&journal).unwrap();
    let replayed = reopened
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap()
        .unwrap();
    assert_eq!(server.call_count(), calls_before_reopen);
    assert_eq!(replayed.len(), output.len());
    assert_eq!(capture(), original);
    let after = reopened.history(&inputs[0].key, Phase::Prescan).unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].id, history[1].id);
    assert_eq!(after[1].state, "done");
    for (a, b) in replayed.iter().zip(&output) {
        assert_eq!(a.passages, b.passages);
        assert_eq!(a.registry, b.registry);
        assert!(a.receipts.iter().all(|r| r.reused));
    }
}

#[test]
fn continue_rechecks_rejected_prescan_without_a_second_send() {
    let inputs = vec![
        padded_chapter("saved-scan", "run-1", 1, "Linh… Mai.", 55_000),
        padded_chapter("saved-scan", "run-1", 2, "Trời mưa.", 55_000),
    ];
    let server = Server::start(|phase, payload, _| {
        assert_eq!(phase, Phase::Prescan);
        Some(json!({
            "new_or_updated_characters":[{"id":"char_linh","canonical_name":"Linh Mai",
                "aliases":["Linh"],"gender":"female","traits":"",
                "evidence":[{"chapter":1,"quote":"Linh… Mai."}]}],
            "chapter_povs":third_person_povs(payload)
        }))
    });
    let (client, consent) = server.client(&inputs[0].key);
    let dir = scratch();
    let path = dir.path().join("checkpoint.sqlite3");
    let run = || {
        let pipeline = Pipeline::open(&path).unwrap();
        let mut scans = 0;
        let result = pipeline
            .run_volume(&inputs, &client, &consent, None, |_, phase| {
                assert_eq!(phase, Phase::Prescan);
                scans += 1;
                scans == 2
            })
            .unwrap();
        assert!(result.is_none());
        assert_eq!(scans, 2);
        pipeline.history(&inputs[0].key, Phase::Prescan).unwrap()
    };
    let first = run();
    // A missing or inconsistent capture cannot be promoted or trigger a resend.
    let db = Connection::open(&path).unwrap();
    for replacement in [None, Some("{}"), Some("invalid")] {
        db.execute("UPDATE ai_attempts SET state='invalid',failure_code='validation', response_text=? WHERE id=?", rusqlite::params![replacement,first[0].id]).unwrap();
        let pipeline = Pipeline::open(&path).unwrap();
        let error = pipeline
            .run_volume(&inputs, &client, &consent, None, |_, _| false)
            .unwrap_err();
        assert!(
            matches!(error, PipelineError::Request {phase: Phase::Prescan, source: AiError::NeedsConfirmation(id)} if id == first[0].id)
        );
        assert_eq!(server.call_count(), 1);
    }
    // Simulate a complete receipt written by the older, exact-only validator.
    assert_eq!(
        db.execute(
            "UPDATE ai_attempts SET response_text=result WHERE id=?",
            [first[0].id]
        )
        .unwrap(),
        1
    );
    drop(db);
    for _ in 0..2 {
        let history = run();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, first[0].id);
        assert_eq!(history[0].usage, first[0].usage);
        assert_eq!(history[0].state, "done");
        assert_eq!(server.call_count(), 1);
    }
}

#[test]
fn per_partition_validation_rejects_cross_partition_evidence_and_preserves_prior_receipt() {
    let inputs = vec![
        padded_chapter("val-book", "run-1", 1, "Bình mở cửa sổ.", 55_000),
        padded_chapter("val-book", "run-1", 2, "Cánh đồng yên tĩnh.", 55_000),
    ];
    let server = Server::start(|phase, payload, _| {
        assert_eq!(phase, Phase::Prescan);
        let ch = payload["chapters"][0]["id"].as_i64().unwrap();
        if ch == 1 {
            Some(json!({
                "new_or_updated_characters": [{
                    "id": "char_binh",
                    "canonical_name": "Bình",
                    "aliases": [],
                    "gender": "male",
                    "traits": "",
                    "evidence": [{"chapter": 1, "quote": "Bình mở cửa sổ."}],
                }],
                "chapter_povs": third_person_povs(payload),
            }))
        } else {
            // Invalid: Partition 2 cites Chapter 1 (not in Partition 2).
            Some(json!({
                "new_or_updated_characters": [{
                    "id": "char_invalid",
                    "canonical_name": "Bình",
                    "aliases": [],
                    "gender": "male",
                    "traits": "",
                    "evidence": [{"chapter": 1, "quote": "Bình mở cửa sổ."}],
                }],
                "chapter_povs": third_person_povs(payload),
            }))
        }
    });
    let (client, consent) = server.client(&inputs[0].key);
    let dir = scratch();
    let journal = dir.path().join("checkpoint.sqlite3");
    let pipeline = Pipeline::open(&journal).unwrap();
    let err = pipeline
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap_err();
    assert!(matches!(
        err,
        PipelineError::InvalidReply {
            phase: Phase::Prescan,
            ..
        }
    ));
    let history = pipeline.history(&inputs[0].key, Phase::Prescan).unwrap();
    assert_eq!(
        history
            .iter()
            .map(|a| (a.name.as_str(), a.state.as_str()))
            .collect::<Vec<_>>(),
        [
            ("pipeline/prescan/1", "done"),
            ("pipeline/prescan/2", "invalid")
        ]
    );
    // Resuming without Retry replays Partition 1 without hitting the server and blocks on Partition 2.
    let calls = server.call_count();
    let reopened = Pipeline::open(&journal).unwrap();
    let err = reopened
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap_err();
    assert_eq!(server.call_count(), calls);
    assert!(matches!(
        err,
        PipelineError::Request {
            phase: Phase::Prescan,
            source: AiError::NeedsConfirmation(id)
        } if id == history[1].id
    ));
}

#[test]
fn failure_reopen_pause_and_exact_retry_avoid_double_requests() {
    let inputs = vec![
        padded_chapter("retry-book", "run-1", 1, "An lên tàu.", 40_000),
        padded_chapter("retry-book", "run-1", 2, "Tàu rời bến.", 40_000),
        padded_chapter("retry-book", "run-1", 3, "Hà đọc sách.", 40_000),
        padded_chapter("retry-book", "run-1", 4, "Trời đổ mưa.", 40_000),
        padded_chapter("retry-book", "run-1", 5, "Đèn ga bật sáng.", 40_000),
    ];

    let drop_p2_once = Arc::new(AtomicBool::new(true));
    let drop_flag = drop_p2_once.clone();
    let server = Server::start(move |phase, payload, _| match phase {
        Phase::Prescan => {
            let ids: Vec<i64> = payload["chapters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["id"].as_i64().unwrap())
                .collect();
            if ids == [1, 2] {
                Some(json!({
                    "new_or_updated_characters": [{
                        "id": "char_an",
                        "canonical_name": "An",
                        "aliases": [],
                        "gender": "male",
                        "traits": "",
                        "evidence": [{"chapter": 1, "quote": "An lên tàu."}],
                    }],
                    "chapter_povs": third_person_povs(payload),
                }))
            } else if ids == [3, 4] {
                if drop_flag.swap(false, Ordering::AcqRel) {
                    None
                } else {
                    Some(json!({
                        "new_or_updated_characters": [{
                            "id": "char_ha",
                            "canonical_name": "Hà",
                            "aliases": [],
                            "gender": "female",
                            "traits": "",
                            "evidence": [{"chapter": 3, "quote": "Hà đọc sách."}],
                        }],
                        "chapter_povs": third_person_povs(payload),
                    }))
                }
            } else {
                // Partition 3 must see both An and Hà in propagated registry.
                let names: Vec<_> = payload["registry"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["canonical_name"].as_str().unwrap())
                    .collect();
                assert!(names.contains(&"An") && names.contains(&"Hà"));
                Some(json!({
                    "new_or_updated_characters": [],
                    "chapter_povs": third_person_povs(payload),
                }))
            }
        }
        Phase::Analysis => Some(narration_analysis(payload)),
        _ => panic!("unexpected phase {phase:?}"),
    });

    let (client, consent) = server.client(&inputs[0].key);
    let dir = scratch();
    let journal = dir.path().join("checkpoint.sqlite3");
    let pipeline = Pipeline::open(&journal).unwrap();

    // 1. Run fails with Uncertain on Partition 2 after Partition 1 committed.
    let err = pipeline
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap_err();
    assert!(matches!(
        err,
        PipelineError::Request {
            phase: Phase::Prescan,
            source: AiError::Uncertain(_)
        }
    ));
    assert_eq!(server.phases(), [Phase::Prescan, Phase::Prescan]);
    let history = pipeline.history(&inputs[0].key, Phase::Prescan).unwrap();
    assert_eq!(history.len(), 2);
    let p1_id = history[0].id;
    let p2_id = history[1].id;
    drop(pipeline);

    // 2. Reopen: unapproved Continue returns NeedsConfirmation(p2_id) with zero HTTP calls.
    let pipeline = Pipeline::open(&journal).unwrap();
    let err = pipeline
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap_err();
    assert!(matches!(
        err,
        PipelineError::Request {
            phase: Phase::Prescan,
            source: AiError::NeedsConfirmation(id)
        } if id == p2_id
    ));
    assert_eq!(server.call_count(), 2);

    // 3. Wrong retry phase, already-done attempt, or unknown attempt are rejected before networking.
    for wrong in [
        Retry::Resend {
            phase: Phase::Analysis,
            attempt: p2_id,
        },
        Retry::Resend {
            phase: Phase::Prescan,
            attempt: p1_id,
        },
        Retry::Resend {
            phase: Phase::Prescan,
            attempt: p2_id + 999,
        },
    ] {
        assert!(matches!(
            pipeline.run_volume(&inputs, &client, &consent, Some(wrong), |_, _| false),
            Err(PipelineError::Input(_))
        ));
    }
    assert_eq!(server.call_count(), 2);

    // 4. Exact retry replays Partition 1, retries Partition 2, and pauses cleanly before Partition 3.
    let mut prescan_pauses = 0usize;
    let paused = pipeline
        .run_volume(
            &inputs,
            &client,
            &consent,
            Some(Retry::Resend {
                phase: Phase::Prescan,
                attempt: p2_id,
            }),
            |_, phase| {
                if phase == Phase::Prescan {
                    prescan_pauses += 1;
                    return prescan_pauses == 3;
                }
                false
            },
        )
        .unwrap();
    assert!(paused.is_none());
    assert_eq!(server.call_count(), 3);
    drop(pipeline);

    // 5. Reopen: old p2_id retry is stale; normal Continue replays P1+P2 and runs P3 + chapters.
    let pipeline = Pipeline::open(&journal).unwrap();
    assert!(matches!(
        pipeline.run_volume(
            &inputs,
            &client,
            &consent,
            Some(Retry::Resend {
                phase: Phase::Prescan,
                attempt: p2_id,
            }),
            |_, _| false,
        ),
        Err(PipelineError::Input(_))
    ));
    assert_eq!(server.call_count(), 3);

    let output = pipeline
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap()
        .unwrap();
    assert_eq!(output.len(), 5);
    assert_eq!(
        output[0]
            .receipts
            .iter()
            .take(3)
            .map(|r| (r.phase, r.reused))
            .collect::<Vec<_>>(),
        [
            (Phase::Prescan, true),
            (Phase::Prescan, true),
            (Phase::Prescan, false)
        ]
    );
    let total_calls = server.call_count();
    assert_eq!(total_calls, 9); // 1(P1) + 2(P2 fail+retry) + 1(P3) + 5(Analysis)

    // 6. Final reopen: zero additional calls.
    drop(pipeline);
    let reopened = Pipeline::open(&journal).unwrap();
    let replayed = reopened
        .run_volume(&inputs, &client, &consent, None, |_, _| false)
        .unwrap()
        .unwrap();
    assert_eq!(server.call_count(), total_calls);
    assert!(replayed[0].receipts.iter().all(|r| r.reused));
}

#[test]
fn oversized_single_chapter_splits_merges_pov_and_rejects_conflicting_pov() {
    let single = padded_chapter(
        "single-huge",
        "run-1",
        7,
        "Tôi tên là Linh. Ngọn đèn dầu khẽ rung.",
        130_000,
    );

    // 1. Conflicting first-person POVs across slices fail validation on slice 2.
    let bad_server = Server::start(|phase, payload, _| {
        assert_eq!(phase, Phase::Prescan);
        let text = payload["chapters"][0]["text"].as_str().unwrap();
        if text.contains("Tôi tên là Linh") {
            Some(json!({
                "new_or_updated_characters": [{
                    "id": "char_linh",
                    "canonical_name": "Linh",
                    "aliases": [],
                    "gender": "female",
                    "traits": "",
                    "evidence": [{"chapter": 7, "quote": "Tôi tên là Linh."}],
                }],
                "chapter_povs": [{"chapter": 7, "pov_type": "first_person", "pov_character_id": "char_linh"}],
            }))
        } else {
            Some(json!({
                "new_or_updated_characters": [{
                    "id": "char_khanh",
                    "canonical_name": "Cây cổ thụ",
                    "aliases": [],
                    "gender": "unknown",
                    "traits": "",
                    "evidence": [{"chapter": 7, "quote": "Cây cổ thụ"}],
                }],
                "chapter_povs": [{"chapter": 7, "pov_type": "first_person", "pov_character_id": "char_khanh"}],
            }))
        }
    });
    let (bad_client, bad_consent) = bad_server.client(&single.key);
    let bad_dir = scratch();
    let bad_pipeline = Pipeline::open(bad_dir.path().join("bad.sqlite3")).unwrap();
    let err = bad_pipeline
        .run(&single, &bad_client, &bad_consent, None, |_| false)
        .unwrap_err();
    assert!(matches!(
        err,
        PipelineError::InvalidReply {
            phase: Phase::Prescan,
            ..
        }
    ));

    // 2. Consistent POV resolution across slices succeeds via Pipeline::run.
    let ok_server = Server::start(|phase, payload, _| match phase {
        Phase::Prescan => {
            let text = payload["chapters"][0]["text"].as_str().unwrap();
            if text.contains("Tôi tên là Linh") {
                Some(json!({
                    "new_or_updated_characters": [{
                        "id": "char_linh",
                        "canonical_name": "Linh",
                        "aliases": [],
                        "gender": "female",
                        "traits": "",
                        "evidence": [{"chapter": 7, "quote": "Tôi tên là Linh."}],
                    }],
                    "chapter_povs": [{"chapter": 7, "pov_type": "first_person", "pov_character_id": null}],
                }))
            } else {
                let linh_id = payload["registry"][0]["id"].as_str().unwrap();
                Some(json!({
                    "new_or_updated_characters": [],
                    "chapter_povs": [{"chapter": 7, "pov_type": "first_person", "pov_character_id": linh_id}],
                }))
            }
        }
        Phase::Analysis => Some(narration_analysis(payload)),
        _ => panic!("unexpected phase {phase:?}"),
    });
    let (ok_client, ok_consent) = ok_server.client(&single.key);
    let ok_dir = scratch();
    let ok_pipeline = Pipeline::open(ok_dir.path().join("ok.sqlite3")).unwrap();
    let RunState::Complete(output) = ok_pipeline
        .run(&single, &ok_client, &ok_consent, None, |_| false)
        .unwrap()
    else {
        panic!("expected complete chapter");
    };
    assert_eq!(ok_server.prescan_payloads().len(), 2);
    assert_eq!(output.registry.len(), 1);
    assert_eq!(output.passages[0].pov.pov_type, PovType::FirstPerson);
    assert_eq!(
        output.passages[0].pov.pov_character_id.as_deref(),
        Some(output.registry[0].id.as_str())
    );
}

#[test]
fn changed_later_chapter_and_rerun_inheritance_enforce_partition_receipts() {
    let mut inputs = vec![
        padded_chapter("inherit-book", "run-1", 1, "Quân bước vào.", 55_000),
        padded_chapter("inherit-book", "run-1", 2, "Phòng trống không.", 55_000),
    ];
    for item in &mut inputs {
        item.key.target_language = "en".into();
    }

    let drop_p2 = Arc::new(AtomicBool::new(true));
    let drop_flag = drop_p2.clone();
    let server = Server::start(move |phase, payload, _| match phase {
        Phase::Prescan => {
            let id = payload["chapters"][0]["id"].as_i64().unwrap();
            if id == 2 && drop_flag.swap(false, Ordering::AcqRel) {
                None
            } else {
                Some(json!({
                    "new_or_updated_characters": [],
                    "chapter_povs": third_person_povs(payload),
                }))
            }
        }
        Phase::Analysis => Some(narration_analysis(payload)),
        Phase::Translation { .. } => {
            let translations: Vec<_> = payload["segments"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| json!({"id": row["id"], "text_vi": format!("EN {}", row["text"].as_str().unwrap())}))
                .collect();
            Some(json!({"translations": translations}))
        }
        _ => panic!("unexpected phase {phase:?}"),
    });

    let dir = scratch();
    let journal = dir.path().join("checkpoint.sqlite3");
    let mut pipeline = Pipeline::open(&journal).unwrap();
    let run1 = pipeline
        .begin_production("inherit-book", "en", "run-1", StartMode::Continue)
        .unwrap();
    for item in &mut inputs {
        item.key.run.clone_from(&run1);
    }
    let (client, consent) = server.client(&inputs[0].key);

    // 1. P2 fails with Uncertain, then changing chapter 2 before resume fails with Changed.
    assert!(
        pipeline
            .run_volume(&inputs, &client, &consent, None, |_, _| false)
            .is_err()
    );
    let mut modified = inputs.clone();
    modified[1].source.push_str(" Thêm câu mới.");
    let calls_before = server.call_count();
    assert!(matches!(
        pipeline.run_volume(&modified, &client, &consent, None, |_, _| false),
        Err(PipelineError::Changed)
    ));
    assert_eq!(server.call_count(), calls_before);

    // 2. Finish run1 via exact retry on P2 and mark published.
    let p2_attempt = pipeline.history(&inputs[0].key, Phase::Prescan).unwrap()[1].id;
    let out1 = pipeline
        .run_volume(
            &inputs,
            &client,
            &consent,
            Some(Retry::Resend {
                phase: Phase::Prescan,
                attempt: p2_attempt,
            }),
            |_, _| false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(out1.len(), 2);
    pipeline.mark_published().unwrap();

    // 3. StartMode::Translate inherits both prescan partitions and analyses under ReplayOnly.
    let run2 = pipeline
        .begin_production("inherit-book", "en", "run-1", StartMode::Translate)
        .unwrap();
    let mut rerun_inputs = inputs.clone();
    for item in &mut rerun_inputs {
        item.key.run.clone_from(&run2);
    }
    let calls_before_rerun = server.call_count();
    let out2 = pipeline
        .run_volume(&rerun_inputs, &client, &consent, None, |_, _| false)
        .unwrap()
        .unwrap();
    assert!(out2[0].receipts[0].reused && out2[0].receipts[1].reused);
    // Only translation batches for chapters 1 and 2 hit the server.
    let new_phases: Vec<_> = server.calls.lock().unwrap()[calls_before_rerun..]
        .iter()
        .map(|c| c.phase)
        .collect();
    assert!(
        new_phases
            .iter()
            .all(|p| matches!(p, Phase::Translation { .. })),
        "unexpected rerun phases: {new_phases:?}"
    );
    pipeline.mark_published().unwrap();

    // 4. Deleting one inherited partition receipt stops a new rerun before any server call.
    let run3 = pipeline
        .begin_production("inherit-book", "en", "run-1", StartMode::Translate)
        .unwrap();
    for item in &mut rerun_inputs {
        item.key.run.clone_from(&run3);
    }
    Connection::open(&journal)
        .unwrap()
        .execute(
            "DELETE FROM ai_attempts WHERE name='pipeline/prescan/2'",
            [],
        )
        .unwrap();
    let calls_before_missing = server.call_count();
    let err = pipeline
        .run_volume(&rerun_inputs, &client, &consent, None, |_, _| false)
        .unwrap_err();
    assert_eq!(server.call_count(), calls_before_missing);
    assert!(matches!(
        err,
        PipelineError::Request {
            phase: Phase::Prescan,
            source: AiError::Invalid("inherited receipt missing")
        }
    ));
}
