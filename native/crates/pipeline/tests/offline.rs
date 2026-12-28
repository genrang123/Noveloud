use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use reader_ai::{AiError, ChatClient, ChatConfig, Consent, Endpoint};
use reader_pipeline::{
    ChapterInput, ChapterKey, PassageEdit, Phase, Pipeline, PipelineError, Retry, RunState,
};
use reader_script::identities::Character;
use serde_json::{Value, json};

struct Server {
    addr: SocketAddr,
    calls: Arc<Mutex<Vec<Phase>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(mut reply: impl FnMut(Phase, &Value) -> Option<Value> + Send + 'static) -> Self {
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
                worker_calls.lock().unwrap().push(phase);
                if let Some(value) = reply(phase, &payload) {
                    let message = json!({"choices":[{"message":{"content":value.to_string()},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":100,"completion_tokens":25,"total_tokens":125}}).to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}", message.len()).unwrap();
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

    fn calls(&self) -> Vec<Phase> {
        self.calls.lock().unwrap().clone()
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
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["max_tokens"], 131072);
    value
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .unwrap()
}

fn chapter(source: String, target_language: &str) -> ChapterInput {
    ChapterInput {
        key: ChapterKey {
            book: "sample-edition-1".into(),
            run: "sample-run".into(),
            chapter: 7,
            target_language: target_language.into(),
        },
        source_language: "vi".into(),
        title: "Chương 7".into(),
        source,
        registry: Vec::new(),
        edits: Vec::new(),
        address_preferences: Vec::new(),
    }
}

fn scan(characters: Value) -> Value {
    json!({"new_or_updated_characters":characters,"chapter_povs":[{"chapter":7,"pov_type":"third_person","pov_character_id":null}]})
}

fn analysis(payload: &Value, temps: Value) -> Value {
    let segments: Vec<_> = payload["sentences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sentence| {
            let id = &sentence[0];
            let text = sentence[1].as_str().unwrap();
            let (kind, speaker) = if text.trim_start().starts_with('“') {
                ("dialogue", "TEMP_girl")
            } else {
                ("narration", "n")
            };
            json!({"first":id,"last":id,"type":kind,"speaker_id":speaker})
        })
        .collect();
    json!({"segments":segments,"temp_entities":temps})
}

#[test]
fn continues_across_phases_and_batches_preserving_edits_and_unicode_offsets() {
    let prefix = "“Chào!”\nCô gái tên Mai vẫy tay.\n";
    let edited = "Áo đỏ. 雪 rơi. ";
    let rest = (0..72)
        .map(|i| format!("Dòng thứ {i} có dấu. "))
        .collect::<String>();
    let mut input = chapter(format!("{prefix}{edited}{rest}"), "en");
    input.registry.push(Character {
        id: "char_mai".into(),
        canonical_name: "Mai".into(),
        aliases: Vec::new(),
        gender: "female".into(),
        traits: "Keep this edit".into(),
    });
    input
        .address_preferences
        .push(reader_script::translation::AddressPreference {
            speaker: ("char_mai".into(), "Mai".into()),
            listener_kind: "unknown".into(),
            listener: None,
            start: 0,
            end: Some(7),
            self_term: "ADDRESS_FIRST".into(),
            address_term: "ADDRESS_SECOND".into(),
        });
    let start = prefix.chars().count();
    input.edits.push(PassageEdit {
        start,
        end: start + edited.chars().count(),
        speaker_id: Some("char_mai".into()),
        translation: Some("My revised line.".into()),
    });
    let server = Server::start(|phase, payload| {
        if phase == (Phase::Translation { batch: 1 }) {
            assert_eq!(payload["address_preferences"][0]["speaker_id"], "c1");
            assert_eq!(
                payload["address_preferences"][0]["preference"]["self_term"],
                "ADDRESS_FIRST"
            );
            assert_eq!(payload["address_preferences"][0]["segment_id"], 1);
        } else {
            assert!(!payload.to_string().contains("ADDRESS_FIRST"));
        }
        Some(match phase {
            Phase::Prescan => scan(
                json!([{"id":"char_mai","canonical_name":"Mai","aliases":[],"gender":"unknown","traits":"Replace this","evidence":[{"chapter":7,"quote":"Mai vẫy tay."}]}]),
            ),
            Phase::Analysis => {
                assert_eq!(payload["manual_context"][0]["speaker_id"], "c1");
                assert!(
                    !payload["protected_boundaries"]
                        .as_array()
                        .unwrap()
                        .is_empty()
                );
                analysis(
                    payload,
                    json!([{"temp_id":"TEMP_girl","description":"Cô gái","sample_context":"Cô gái tên Mai\n\n","gender":"female","canonical_name":""}]),
                )
            }
            Phase::Reconciliation => {
                assert_eq!(
                    payload["temp_entities"][0]["sample_context"],
                    "Cô gái tên Mai"
                );
                json!({"mappings":[{"temp_id":"TEMP_girl","action":"merge","speaker_id":"c1","canonical_name":null,"gender":"female","aliases":["Cô gái"],"evidence":[{"quote":"Cô gái tên Mai"}]}]})
            }
            Phase::Translation { .. } => {
                let segments = payload["segments"].as_array().unwrap();
                assert!(segments.len() <= 50);
                let translations: Vec<_> = segments.iter().map(|row| json!({"id":row["id"],"text_vi":format!("EN {}",row["text"].as_str().unwrap())})).collect();
                json!({"translations":translations})
            }
            Phase::Publish => unreachable!(),
        })
    });
    let (client, consent) = server.client(&input.key);
    let dir = scratch();
    let journal = dir.path().join("checkpoint.sqlite3");
    let pipeline = Pipeline::open(&journal).unwrap();
    let run = |pipeline: &Pipeline, stop| {
        pipeline
            .run(&input, &client, &consent, None, |phase| Some(phase) == stop)
            .unwrap()
    };
    assert_eq!(
        run(&pipeline, Some(Phase::Analysis)),
        RunState::Paused {
            next: Phase::Analysis
        }
    );
    assert_eq!(server.calls(), [Phase::Prescan]);
    let next = Phase::Translation { batch: 2 };
    assert_eq!(run(&pipeline, Some(next)), RunState::Paused { next });
    assert_eq!(
        server.calls(),
        [
            Phase::Prescan,
            Phase::Analysis,
            Phase::Reconciliation,
            Phase::Translation { batch: 1 }
        ]
    );
    let mut changed = input.clone();
    changed.address_preferences.clear();
    assert!(matches!(
        pipeline.run(&changed, &client, &consent, None, |_| false),
        Err(PipelineError::Changed)
    ));
    changed = input.clone();
    changed.edits[0].translation = Some("A later edit".into());
    assert!(matches!(
        pipeline.run(&changed, &client, &consent, None, |_| false),
        Err(PipelineError::Changed)
    ));
    drop(pipeline);
    let pipeline = Pipeline::open(&journal).unwrap();
    let RunState::Complete(result) = run(&pipeline, None) else {
        panic!("expected complete chapter");
    };
    assert_eq!(result.registry[0].traits, "Keep this edit");
    assert_eq!(result.registry[0].aliases, ["Cô gái"]);
    assert_eq!(result.passages[0].speaker_id, "char_mai");
    assert!(!result.passages[0].needs_review);
    let manual = result.passages.iter().find(|row| row.protected).unwrap();
    assert_eq!(
        (manual.start, manual.end),
        (start, start + edited.chars().count())
    );
    assert_eq!(manual.source, edited);
    assert_eq!(manual.translation, "My revised line.");
    assert_eq!(manual.speaker_id, "char_mai");
    assert_eq!(
        result
            .passages
            .iter()
            .map(|row| row.source.as_str())
            .collect::<String>(),
        input.source
    );
    for row in &result.passages {
        assert_eq!(
            input
                .source
                .chars()
                .skip(row.start)
                .take(row.end - row.start)
                .collect::<String>(),
            row.source
        );
        if !row.protected {
            assert!(row.translation.starts_with("EN "));
        }
    }
    assert!(result.receipts[..4].iter().all(|receipt| receipt.reused));
    assert!(result.receipts[4..].iter().all(|receipt| !receipt.reused));
    assert!(
        result
            .receipts
            .iter()
            .all(|receipt| receipt.usage.total == Some(125) && receipt.usage.cached.is_none())
    );
    let calls = server.calls();
    let RunState::Complete(replayed) = run(&pipeline, None) else {
        panic!("expected replay");
    };
    assert_eq!(replayed.passages, result.passages);
    assert!(replayed.receipts.iter().all(|receipt| receipt.reused));
    assert_eq!(server.calls(), calls);
}

#[test]
fn analysis_aliases_keep_the_first_spelling_in_response_order() {
    let input = chapter("Mai còn gọi là Hō, Hou và Bích.".into(), "original");
    let server = Server::start(|phase, payload| match phase {
        Phase::Prescan => Some(scan(json!([{
            "id":"char_mai", "canonical_name":"Mai", "aliases":[], "gender":"female",
            "traits":"", "evidence":[{"chapter":7,"quote":"Mai"}]
        }]))),
        Phase::Analysis => {
            let mut reply = analysis(payload, json!([]));
            reply["aliases"] = json!(["Hō", "Hou", "Bích"].map(|label| json!({
                "sentence":1, "quote":label, "alias":label, "canonical_id":"c1"
            })));
            Some(reply)
        }
        _ => panic!("unexpected phase {phase:?}"),
    });
    let (client, consent) = server.client(&input.key);
    let dir = scratch();
    let pipeline = Pipeline::open(dir.path().join("checkpoint.sqlite3")).unwrap();
    let RunState::Complete(result) = pipeline
        .run(&input, &client, &consent, None, |_| false)
        .unwrap()
    else {
        panic!("expected complete chapter");
    };
    assert_eq!(result.registry[0].aliases, ["Hō", "Bích"]);
}

#[test]
fn uncertain_analysis_requires_exact_retry_and_original_skips_translation() {
    let input = chapter("Tôi là Mai. 雪 rơi.".into(), "vi-VN");
    let mut failed = false;
    let server = Server::start(move |phase, payload| match phase {
        Phase::Prescan => Some(json!({
            "new_or_updated_characters": [{
                "id":"char_provisional", "canonical_name":"Mai", "aliases":[],
                "gender":"unknown", "traits":"", "evidence":[{"chapter":7,"quote":"Tôi là Mai."}],
            }],
            "chapter_povs": [{"chapter":7,"pov_type":"first_person","pov_character_id":"char_provisional"}],
        })),
        Phase::Analysis if !failed => {
            failed = true;
            None
        }
        Phase::Analysis => {
            assert_eq!(payload["pov_character_id"], "c1");
            Some(analysis(payload, json!([])))
        }
        _ => panic!("unexpected phase {phase:?}"),
    });
    let (client, consent) = server.client(&input.key);
    let dir = scratch();
    let journal = dir.path().join("checkpoint.sqlite3");
    let pipeline = Pipeline::open(&journal).unwrap();
    let run =
        |pipeline: &Pipeline, retry| pipeline.run(&input, &client, &consent, retry, |_| false);
    assert!(matches!(
        run(&pipeline, None),
        Err(PipelineError::Request {
            phase: Phase::Analysis,
            source: AiError::Uncertain(_)
        })
    ));
    let attempt = pipeline.history(&input.key, Phase::Analysis).unwrap()[0].id;
    drop(pipeline);
    let pipeline = Pipeline::open(&journal).unwrap();
    assert!(
        matches!(run(&pipeline, None), Err(PipelineError::Request { phase: Phase::Analysis, source: AiError::NeedsConfirmation(id) }) if id == attempt)
    );
    assert!(matches!(
        run(
            &pipeline,
            Some(Retry::Resend {
                phase: Phase::Prescan,
                attempt
            })
        ),
        Err(PipelineError::Input(_))
    ));
    assert_eq!(server.calls(), [Phase::Prescan, Phase::Analysis]);
    let RunState::Complete(result) = run(
        &pipeline,
        Some(Retry::Resend {
            phase: Phase::Analysis,
            attempt,
        }),
    )
    .unwrap() else {
        panic!("expected complete chapter");
    };
    assert_eq!(
        server.calls(),
        [Phase::Prescan, Phase::Analysis, Phase::Analysis]
    );
    let [mai] = result.registry.as_slice() else {
        panic!("expected one discovered character");
    };
    assert_eq!(mai.canonical_name, "Mai");
    assert!(mai.id.starts_with("char_native_"));
    assert!(
        result
            .passages
            .iter()
            .all(|row| row.translation == row.source && row.speaker_id == mai.id)
    );
    let history = pipeline.history(&input.key, Phase::Analysis).unwrap();
    assert_eq!(
        history
            .iter()
            .map(|row| row.state.as_str())
            .collect::<Vec<_>>(),
        ["uncertain", "done"]
    );
    assert!(history[0].usage.total.is_none());
    assert!(matches!(
        run(
            &pipeline,
            Some(Retry::Resend {
                phase: Phase::Analysis,
                attempt
            })
        ),
        Err(PipelineError::Input(_))
    ));
    assert_eq!(server.calls().len(), 3);
}

#[test]
fn extra_listeners_and_group_defaults_reuse_the_same_analysis_after_reopen() {
    use reader_script::analysis::ListenerKind;
    let input = chapter("“Xin chào!”\n“Đợi đã!”".into(), "original");
    let server = Server::start(|phase, _| match phase {
        Phase::Prescan => Some(scan(json!([]))),
        Phase::Analysis => Some(json!({"segments":[
            {"first":1,"last":1,"type":"dialogue","speaker_id":"f","emotion":"happy","addressee_kind":"character","addressee_id":"f"},
            {"first":2,"last":2,"type":"dialogue","speaker_id":"m","addressee_kind":"group"}
        ],"temp_entities":[]})),
        _ => panic!("unexpected phase"),
    });
    let dir = scratch();
    let path = dir.path().join("test.db");
    let (client, consent) = server.client(&input.key);
    let run = |retry| {
        let pipe = Pipeline::open(&path).unwrap();
        let RunState::Complete(out) = pipe
            .run(&input, &client, &consent, retry, |_| false)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(out.passages[0].speaker_id, "SYS_EXTRA_FEMALE");
        assert_eq!(out.passages[0].emotion, "happy");
        assert_eq!(out.passages[0].addressee_kind, ListenerKind::Unknown);
        assert_eq!(out.passages[1].speaker_id, "SYS_EXTRA_MALE");
        assert_eq!(out.passages[1].addressee_kind, ListenerKind::Group);
        assert!(out.passages.iter().all(|row| row.addressee_id.is_none()));
        assert_eq!(
            out.passages
                .iter()
                .map(|row| row.source.as_str())
                .collect::<String>(),
            input.source
        );
        out.receipts
            .into_iter()
            .find(|r| r.phase == Phase::Analysis)
            .unwrap()
    };
    let first = run(None);
    assert!(!first.reused);
    for retry in [
        None,
        Some(Retry::Repair {
            attempt: first.attempt,
        }),
    ] {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE ai_attempts SET state='invalid',failure_code='validation' WHERE id=?",
            [first.attempt],
        )
        .unwrap();
        drop(db);
        for receipt in [run(retry), run(None)] {
            assert!(receipt.reused);
            assert_eq!(receipt.attempt, first.attempt);
            assert_eq!(receipt.usage, first.usage);
        }
    }
    assert_eq!(server.calls(), [Phase::Prescan, Phase::Analysis]);
}

#[test]
fn interrupted_role_repair_reopens_with_bounded_evidence_and_exact_approval() {
    let input = chapter(
        "“Ai đó?”\nTrời sáng.\nPRIVATE_OTHER ngủ rồi.".into(),
        "original",
    );
    let mut repairs = 0;
    let server = Server::start(move |phase, payload| match phase {
        Phase::Prescan => Some(scan(json!([]))),
        Phase::Analysis if payload.get("allowed_fields").is_none() => {
            let mut value = analysis(payload, json!([]));
            assert_eq!(value["segments"].as_array().unwrap().len(), 3);
            value["segments"][0]["speaker_id"] = json!("n");
            value["segments"][0]["addressee_kind"] = json!("character");
            value["segments"][0]["addressee_id"] = json!("m");
            Some(value)
        }
        Phase::Analysis => {
            repairs += 1;
            assert!(!payload.to_string().contains("PRIVATE_OTHER"));
            assert!(payload.get("manual_context").is_none());
            assert_eq!(payload["sentences"].as_array().unwrap().len(), 2);
            assert_eq!(
                payload["allowed_fields"],
                json!({"/segments/0/speaker_id":"n","/segments/0/addressee_kind":"character","/segments/0/addressee_id":"m"})
            );
            if repairs == 1 {
                return None;
            }
            Some(json!({"patches":[
                {"path":"/segments/0/addressee_id","value":null},
                {"path":"/segments/0/speaker_id","value":"g"},
                {"path":"/segments/0/addressee_kind","value":"unknown"}
            ]}))
        }
        _ => panic!("unexpected {phase:?}"),
    });
    let dir = scratch();
    let path = dir.path().join("test.db");
    let (client, consent) = server.client(&input.key);
    let run = |retry| {
        Pipeline::open(&path)
            .unwrap()
            .run(&input, &client, &consent, retry, |_| false)
    };
    for retry in [
        None,
        None,
        Some(Retry::Resend {
            phase: Phase::Analysis,
            attempt: 2,
        }),
    ] {
        assert!(matches!(
            run(retry),
            Err(PipelineError::Request {
                phase: Phase::Analysis,
                source: AiError::NeedsRepair(2)
            })
        ));
    }
    assert_eq!(server.calls(), [Phase::Prescan, Phase::Analysis]);
    assert!(matches!(
        run(Some(Retry::Repair { attempt: 2 })),
        Err(PipelineError::Request {
            source: AiError::Uncertain(_),
            ..
        })
    ));
    assert!(matches!(
        run(None),
        Err(PipelineError::Request {
            source: AiError::NeedsRepair(3),
            ..
        })
    ));
    assert!(matches!(
        run(Some(Retry::Repair { attempt: 2 })),
        Err(PipelineError::Input(_))
    ));
    assert_eq!(server.calls().len(), 3);
    let RunState::Complete(output) = run(Some(Retry::Repair { attempt: 3 })).unwrap() else {
        panic!()
    };
    assert_eq!(output.passages[0].speaker_id, "SYS_CROWD");
    assert!(output.passages[0].addressee_id.is_none());
    assert_eq!(
        output
            .passages
            .iter()
            .map(|p| p.translation.as_str())
            .collect::<String>(),
        input.source
    );
    assert_eq!(server.calls().len(), 4);
    drop(server);
    let RunState::Complete(replay) = run(None).unwrap() else {
        panic!()
    };
    assert_eq!(output.passages, replay.passages);
    assert!(replay.receipts.iter().all(|r| r.reused));
    let history = Pipeline::open(path)
        .unwrap()
        .history(&input.key, Phase::Analysis)
        .unwrap();
    assert_eq!(
        history
            .iter()
            .map(|a| (a.state.as_str(), a.usage.total))
            .collect::<Vec<_>>(),
        [
            ("invalid", Some(125)),
            ("uncertain", None),
            ("done", Some(125))
        ]
    );
}

#[test]
fn prescan_rejects_invented_evidence_before_analysis() {
    let input = chapter("Mai vẫy tay.".into(), "original");
    let server = Server::start(|phase, _| {
        assert_eq!(phase, Phase::Prescan);
        Some(scan(
            json!([{"id":"char_provisional","canonical_name":"Mai","aliases":[],"gender":"unknown","traits":"","evidence":[{"chapter":7,"quote":"Mai chạy nhanh."}]}]),
        ))
    });
    let (client, consent) = server.client(&input.key);
    let dir = scratch();
    let pipeline = Pipeline::open(dir.path().join("checkpoint.sqlite3")).unwrap();
    assert!(matches!(
        pipeline.run(&input, &client, &consent, None, |_| false),
        Err(PipelineError::InvalidReply {
            phase: Phase::Prescan,
            ..
        })
    ));
    assert_eq!(
        pipeline.history(&input.key, Phase::Prescan).unwrap()[0].state,
        "invalid"
    );
    assert_eq!(server.calls(), [Phase::Prescan]);
}
