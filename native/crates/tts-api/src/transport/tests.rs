use super::*;
use crate::test_http::{MockServer, cancel_and_expect_disconnect, http_reply, json_ok, sample_wav};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Write,
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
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
fn endpoint_and_credential_validation_blocks_unsafe_inputs() {
    for (provider, base) in [
        (Provider::ElevenLabs, "http://api.elevenlabs.io"),
        (Provider::ElevenLabs, "https://evil.example"),
        (Provider::ElevenLabs, "https://api.elevenlabs.io:8443"),
        (Provider::MiniMax, "https://api.elevenlabs.io"),
        (Provider::OpenAI, "https://user:pass@api.openai.com/v1"),
        (Provider::OpenAI, "https://api.openai.com@evil.example/v1"),
        (
            Provider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta?key=leak",
        ),
        (
            Provider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta#frag",
        ),
        (Provider::Compatible, "http://192.168.1.50:8000/v1"),
        (Provider::Compatible, "http://example.invalid/v1"),
        (Provider::Compatible, "https://example.invalid/v1/../secret"),
        (Provider::Compatible, "http://127.0.0.1:0/v1"),
        (
            Provider::Compatible,
            "https://example.invalid/v1\r\nX-Inject: 1",
        ),
        (Provider::Compatible, "https://example.invalid\\v1"),
    ] {
        assert_eq!(
            http::validate_base(provider, base),
            Err(Failure::Unsupported),
            "{provider:?} {base}"
        );
    }

    for (provider, base) in [
        (Provider::ElevenLabs, "https://api.elevenlabs.io"),
        (Provider::MiniMax, "https://api.minimax.io"),
        (Provider::OpenAI, "https://api.openai.com/v1"),
        (
            Provider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta",
        ),
        (Provider::Compatible, "https://tts.example.invalid/v1"),
        (Provider::Compatible, "http://127.0.0.1:8080/v1"),
        (Provider::Compatible, "http://localhost:8080"),
        (Provider::Compatible, "http://[::1]:8080/v1"),
    ] {
        assert!(
            http::validate_base(provider, base).is_ok(),
            "{provider:?} {base}"
        );
    }

    for provider in [
        Provider::ElevenLabs,
        Provider::MiniMax,
        Provider::OpenAI,
        Provider::Gemini,
    ] {
        let missing_key = Access {
            provider,
            base: "http://127.0.0.1:9",
            key: "",
            model: "m",
        };
        assert_eq!(probe(&missing_key).unwrap_err(), Failure::Unauthorized);
    }

    let bad_key = Access {
        provider: Provider::OpenAI,
        base: "http://127.0.0.1:9/v1",
        key: "sk-bad\r\nX-Evil: 1",
        model: "tts-1",
    };
    assert_eq!(probe(&bad_key).unwrap_err(), Failure::Unauthorized);

    assert!(is_realtime_model("gpt-realtime-2.1-mini"));
    assert!(is_realtime_model("gpt-realtime"));
    assert!(!is_realtime_model("gpt-4o-mini-tts"));
}

#[test]
fn elevenlabs_probe_paginates_dedups_and_synthesizes_chunked_audio() {
    let server = MockServer::start(|req, sock| {
        assert_eq!(
            req.headers.get("xi-api-key").map(String::as_str),
            Some("el-key")
        );
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/v1/models") => json_ok(json!([
                {"model_id": "eleven_multilingual_v2", "can_do_text_to_speech": true},
                {"model_id": "eleven_turbo_v2_5", "can_do_text_to_speech": true},
                {"model_id": "scribe_v1", "can_do_text_to_speech": false}
            ])),
            ("GET", "/v2/voices?page_size=100") => json_ok(json!({
                "voices": [
                    {
                        "voice_id": "v1",
                        "name": "Minh",
                        "labels": {"gender": "male", "age": "young", "description": "warm", "language": "vi"},
                        "verified_languages": [{"locale": "vi-VN", "language": "vi"}],
                        "preview_url": "https://cdn.example.invalid/v1.mp3"
                    },
                    {
                        "voice_id": "v2",
                        "name": "Minh",
                        "labels": {"language": "en"},
                        "preview_url": "https://cdn.example.invalid/v2.mp3?token=secret"
                    }
                ],
                "has_more": true,
                "next_page_token": "tok-2"
            })),
            ("GET", "/v2/voices?page_size=100&next_page_token=tok-2") => json_ok(json!({
                "voices": [
                    {"voice_id": "v2", "name": "Duplicate ID"},
                    {"voice_id": "v3", "name": "Lan", "labels": {"language": "vi"}}
                ],
                "has_more": false
            })),
            ("POST", "/v1/text-to-speech/v1?output_format=mp3_44100_128") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(body["text"], "Xin chào");
                assert!(body.get("speed").is_none());
                assert!(body.get("style").is_none());
                if body["model_id"] == "eleven_multilingual_v2" {
                    assert!(body.get("language_code").is_none());
                } else {
                    assert_eq!(body["language_code"], "vi");
                }
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nID3\x04\r\n4\r\n\x00\x00\x00\x00\r\n0\r\n\r\n".to_vec()
            }
            other => panic!("unexpected ElevenLabs request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = server.base("");
    let access = Access {
        provider: Provider::ElevenLabs,
        base: &base,
        key: "el-key",
        model: "eleven_multilingual_v2",
    };
    let cat = probe(&access).unwrap();
    assert!(cat.verified);
    assert_eq!(
        cat.models,
        vec!["eleven_multilingual_v2", "eleven_turbo_v2_5"]
    );
    assert_eq!(cat.voices.len(), 3);
    assert_eq!(cat.voices[0].id, "v1");
    assert_eq!(cat.voices[0].name, "Minh");
    assert_eq!(cat.voices[1].id, "v2");
    assert_eq!(cat.voices[1].name, "Minh");
    assert_eq!(
        cat.voices[0].preview_url.as_deref(),
        Some("https://cdn.example.invalid/v1.mp3")
    );
    assert_eq!(cat.voices[1].preview_url, None);

    let cancel = AtomicBool::new(false);
    let audio = synthesize(
        &access,
        &speech("v1", "Xin chào", "vi-VN", "happy"),
        &cancel,
    )
    .unwrap();
    assert_eq!(audio.pcm_hz, None);
    assert_eq!(audio.bytes, b"ID3\x04\x00\x00\x00\x00");

    let turbo = Access {
        model: "eleven_turbo_v2_5",
        ..access
    };
    assert!(synthesize(&turbo, &speech("v1", "Xin chào", "vi-VN", ""), &cancel).is_ok());

    assert_eq!(
        synthesize(&access, &speech("../bad", "Hi", "en", ""), &cancel).unwrap_err(),
        Failure::MissingVoice
    );
}

#[test]
fn elevenlabs_pagination_rejects_token_loop() {
    let server = MockServer::start(|req, sock| {
        let reply = if req.target == "/v1/models" {
            json_ok(json!([{"model_id": "eleven_multilingual_v2"}]))
        } else {
            json_ok(json!({
                "voices": [{"voice_id": "v1", "name": "A"}],
                "has_more": true,
                "next_page_token": "same-token"
            }))
        };
        let _ = sock.write_all(&reply);
    });
    let base = server.base("");
    let access = Access {
        provider: Provider::ElevenLabs,
        base: &base,
        key: "el-key",
        model: "eleven_multilingual_v2",
    };
    assert_eq!(probe(&access).unwrap_err(), Failure::Uncertain);
    assert_eq!(server.count(), 3);
}

#[test]
fn minimax_probe_synthesizes_filters_emotion_and_maps_json_errors() {
    let wav_hex = encode_hex(&sample_wav(24_000));
    let pcm_hex = encode_hex(&[0x01, 0x02, 0x03, 0x04]);
    let responses = Arc::new(Mutex::new(VecDeque::from([
        json_ok(json!({
            "system_voice": [{"voice_id": "Vietnamese_gentle", "voice_name": "Gentle", "description": ["calm"]}],
            "voice_cloning": [{"voice_id": "clone_1", "description": ["custom"]}],
            "base_resp": {"status_code": 0, "status_msg": "success"}
        })),
        json_ok(json!({
            "data": {"audio": wav_hex, "status": 2},
            "extra_info": {"audio_format": "wav", "audio_sample_rate": 32000},
            "base_resp": {"status_code": 0}
        })),
        json_ok(json!({
            "data": {"audio": pcm_hex, "status": 2},
            "extra_info": {"audio_format": "pcm", "audio_sample_rate": 32000},
            "base_resp": {"status_code": 0}
        })),
        json_ok(json!({"base_resp": {"status_code": 1008, "status_msg": "insufficient balance"}})),
        json_ok(json!({"base_resp": {"status_code": 1004, "status_msg": "auth failed"}})),
        json_ok(json!({"base_resp": {"status_code": 2013, "status_msg": "invalid voice_id"}})),
        http_reply(
            "200 OK",
            "text/event-stream",
            "",
            format!(
                "data: {{\"data\":{{\"audio\":\"{}\",\"status\":1}},\"base_resp\":{{\"status_code\":0}}}}\n\ndata: {{\"data\":{{\"audio\":\"{}\",\"status\":2}},\"extra_info\":{{\"audio_format\":\"pcm\",\"audio_sample_rate\":24000}},\"base_resp\":{{\"status_code\":0}}}}\n\n",
                encode_hex(&[0x10, 0x20]),
                encode_hex(&[0x30, 0x40])
            )
            .as_bytes(),
        ),
    ])));
    let queue = Arc::clone(&responses);
    let server = MockServer::start(move |req, sock| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer mm-key")
        );
        let reply = queue.lock().unwrap().pop_front().unwrap();
        let _ = sock.write_all(&reply);
    });

    let base = server.base("");
    let access_28 = Access {
        provider: Provider::MiniMax,
        base: &base,
        key: "mm-key",
        model: "speech-2.8-hd",
    };
    let cat = probe(&access_28).unwrap();
    assert!(cat.verified);
    assert!(cat.models.contains(&"speech-2.8-hd".to_owned()));
    assert_eq!(cat.voices.len(), 2);
    assert_eq!(cat.voices[0].languages, vec!["vi"]);

    let cancel = AtomicBool::new(false);
    let wav = synthesize(
        &access_28,
        &speech("Vietnamese_gentle", "Chào buổi sáng", "vi-VN", "whisper"),
        &cancel,
    )
    .unwrap();
    assert_eq!(wav.pcm_hz, None);
    assert_eq!(wav.bytes, sample_wav(24_000));

    let access_26 = Access {
        model: "speech-2.6-hd",
        ..access_28
    };
    let pcm = synthesize(
        &access_26,
        &speech("Vietnamese_gentle", "Thì thầm", "vi", "whisper"),
        &cancel,
    )
    .unwrap();
    assert_eq!(pcm.pcm_hz, Some(32_000));
    assert_eq!(pcm.bytes, vec![0x01, 0x02, 0x03, 0x04]);

    let recorded = server.requests.lock().unwrap();
    let req_28: Value = serde_json::from_slice(&recorded[1].body).unwrap();
    let req_26: Value = serde_json::from_slice(&recorded[2].body).unwrap();
    assert!(req_28["voice_setting"].get("emotion").is_none());
    assert_eq!(req_26["voice_setting"]["emotion"], "whisper");
    assert_eq!(req_28["language_boost"], "Vietnamese");
    drop(recorded);

    assert_eq!(
        synthesize(
            &access_28,
            &speech("Vietnamese_gentle", "A", "vi", ""),
            &cancel
        )
        .unwrap_err(),
        Failure::Quota
    );
    assert_eq!(
        synthesize(
            &access_28,
            &speech("Vietnamese_gentle", "A", "vi", ""),
            &cancel
        )
        .unwrap_err(),
        Failure::Unauthorized
    );
    assert_eq!(
        synthesize(
            &access_28,
            &speech("Vietnamese_gentle", "A", "vi", ""),
            &cancel
        )
        .unwrap_err(),
        Failure::MissingVoice
    );

    let sse = synthesize(
        &access_28,
        &speech("Vietnamese_gentle", "A", "vi", ""),
        &cancel,
    )
    .unwrap();
    assert_eq!(sse.pcm_hz, Some(24_000));
    assert_eq!(sse.bytes, vec![0x10, 0x20, 0x30, 0x40]);
}

#[test]
fn minimax_chunked_stream_requires_completion_without_replaying_the_post() {
    // Cross both an HTTP chunk boundary inside a hex pair and the SSE reader's buffer.
    let audio = vec![0x31; 8192];
    for complete in [true, false] {
        let event = format!(
            "data: {{\"data\":{{\"audio\":\"{}\",\"status\":1}}}}\n\n",
            encode_hex(&audio)
        );
        let server = MockServer::start(move |req, socket| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, "/v1/t2a_v2");
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            let (first, rest) = event.split_at(event.find("3131").unwrap() + 1);
            let mut chunk = |data: &str| write!(socket, "{:x}\r\n{data}\r\n", data.len()).unwrap();
            chunk(first);
            chunk(rest);
            if complete {
                chunk("data: {\"data\":{\"status\":2}}\n\n");
            }
            chunk("");
        });
        let access = Access {
            provider: Provider::MiniMax,
            base: &server.base(""),
            key: "synthetic",
            model: "speech-2.8-hd",
        };
        let result = synthesize(
            &access,
            &speech("test", "hello", "en", ""),
            &AtomicBool::new(false),
        );
        if complete {
            assert_eq!(result.unwrap().bytes, audio);
        } else {
            assert_eq!(result.unwrap_err(), Failure::Uncertain);
        }
        assert_eq!(server.count(), 1);
    }
}

#[test]
fn openai_probe_and_speech_synthesize() {
    let wav = sample_wav(24_000);
    let server = MockServer::start(move |req, sock| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer oa-key")
        );
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/v1/models") => json_ok(json!({
                "data": [
                    {"id": "gpt-4o"},
                    {"id": "gpt-realtime-2.1-mini"},
                    {"id": "gpt-4o-mini-tts"},
                    {"id": "tts-1"}
                ]
            })),
            ("POST", "/v1/audio/speech") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(body["response_format"], "wav");
                if body["model"] == "gpt-4o-mini-tts" {
                    assert!(body["instructions"].as_str().unwrap().contains("happy"));
                } else {
                    assert!(body.get("instructions").is_none());
                }
                http_reply("200 OK", "audio/wav", "", &wav)
            }
            other => panic!("unexpected OpenAI request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = server.base("/v1");
    let access = Access {
        provider: Provider::OpenAI,
        base: &base,
        key: "oa-key",
        model: "gpt-4o-mini-tts",
    };
    let cat = probe(&access).unwrap();
    assert!(cat.verified);
    assert_eq!(
        cat.models,
        vec!["gpt-realtime-2.1-mini", "gpt-4o-mini-tts", "tts-1"]
    );
    assert!(
        cat.voices
            .iter()
            .any(|v| v.id == "alloy" && v.languages.contains(&"vi".to_owned()))
    );
    assert_eq!(server.count(), 1);

    let cancel = AtomicBool::new(false);
    let audio = synthesize(&access, &speech("alloy", "Hello", "en", "happy"), &cancel).unwrap();
    assert_eq!(audio.pcm_hz, None);
    assert_eq!(audio.bytes, sample_wav(24_000));

    let tts1 = Access {
        model: "tts-1",
        ..access
    };
    assert!(synthesize(&tts1, &speech("alloy", "Hello", "en", "happy"), &cancel).is_ok());
}

#[test]
fn gemini_probe_paginates_uses_header_auth_and_decodes_pcm() {
    let pcm_bytes = vec![0x11, 0x22, 0x33, 0x44];
    let pcm_b64 = STANDARD.encode(&pcm_bytes);
    let server = MockServer::start(move |req, sock| {
        assert_eq!(
            req.headers.get("x-goog-api-key").map(String::as_str),
            Some("gem-key")
        );
        assert!(!req.target.contains("key="));
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/v1beta/models?pageSize=100") => json_ok(json!({
                "models": [
                    {"name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"]}
                ],
                "nextPageToken": "p2"
            })),
            ("GET", "/v1beta/models?pageSize=100&pageToken=p2") => json_ok(json!({
                "models": [
                    {"name": "models/gemini-2.5-flash-preview-tts", "supportedGenerationMethods": ["generateContent"]}
                ]
            })),
            ("POST", "/v1beta/models/gemini-2.5-flash-preview-tts:generateContent") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(body["contents"][0]["parts"][0]["text"], "Chào bạn");
                assert_eq!(
                    body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                        ["voiceName"],
                    "Kore"
                );
                assert!(
                    body["systemInstruction"]["parts"][0]["text"]
                        .as_str()
                        .unwrap()
                        .contains("calm")
                );
                json_ok(json!({
                    "candidates": [{
                        "content": {
                            "parts": [{
                                "inlineData": {
                                    "mimeType": "audio/L16;codec=pcm;rate=24000",
                                    "data": pcm_b64
                                }
                            }]
                        },
                        "finishReason": "STOP"
                    }]
                }))
            }
            other => panic!("unexpected Gemini request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = server.base("/v1beta");
    let access = Access {
        provider: Provider::Gemini,
        base: &base,
        key: "gem-key",
        model: "gemini-2.5-flash-preview-tts",
    };
    let cat = probe(&access).unwrap();
    assert!(cat.verified);
    assert_eq!(cat.models, vec!["gemini-2.5-flash-preview-tts"]);
    assert_eq!(cat.voices.len(), 30);

    let cancel = AtomicBool::new(false);
    let audio = synthesize(&access, &speech("Kore", "Chào bạn", "vi", "calm"), &cancel).unwrap();
    assert_eq!(audio.pcm_hz, Some(24_000));
    assert_eq!(audio.bytes, pcm_bytes);

    let bad_replies = Arc::new(Mutex::new(VecDeque::from([
        json_ok(json!({
            "candidates": [{"finishReason": "SAFETY", "content": {"parts": []}}]
        })),
        json_ok(json!({
            "candidates": [{"finishReason": "MAX_TOKENS", "content": {"parts": []}}]
        })),
        json_ok(json!({
            "candidates": [{
                "finishReason": "STOP",
                "content": {"parts": [{"inlineData": {"mimeType": "audio/L16;rate=24000;channels=2", "data": STANDARD.encode([1u8, 2, 3, 4])}}]}
            }]
        })),
    ])));
    let bad_q = Arc::clone(&bad_replies);
    let bad_server = MockServer::start(move |_, sock| {
        let reply = bad_q.lock().unwrap().pop_front().unwrap();
        let _ = sock.write_all(&reply);
    });
    let bad_base = bad_server.base("/v1beta");
    let bad_access = Access {
        base: &bad_base,
        ..access
    };
    assert_eq!(
        synthesize(&bad_access, &speech("Kore", "A", "vi", ""), &cancel).unwrap_err(),
        Failure::InvalidAudio
    );
    assert_eq!(
        synthesize(&bad_access, &speech("Kore", "A", "vi", ""), &cancel).unwrap_err(),
        Failure::TooLong
    );
    assert_eq!(
        synthesize(&bad_access, &speech("Kore", "A", "vi", ""), &cancel).unwrap_err(),
        Failure::InvalidAudio
    );
}

#[test]
fn compatible_handles_missing_catalog_optional_key_and_flexible_voices() {
    let wav = sample_wav(24_000);
    let minimal = MockServer::start(move |req, sock| {
        assert!(!req.headers.contains_key("authorization"));
        let reply = match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/models") | ("GET", "/audio/voices") => {
                http_reply("404 Not Found", "application/json", "", b"{}")
            }
            ("POST", "/audio/speech") => http_reply("200 OK", "audio/wav", "", &wav),
            other => panic!("unexpected minimal request: {other:?}"),
        };
        let _ = sock.write_all(&reply);
    });
    let minimal_base = minimal.base("");
    let no_key = Access {
        provider: Provider::Compatible,
        base: &minimal_base,
        key: "",
        model: "kokoro",
    };
    let cat = probe(&no_key).unwrap();
    assert!(!cat.verified);
    assert!(cat.models.is_empty());
    assert!(cat.voices.is_empty());
    assert_eq!(minimal.count(), 2);

    let cancel = AtomicBool::new(false);
    let audio = synthesize(&no_key, &speech("af_bella", "Test", "en", ""), &cancel).unwrap();
    assert_eq!(audio.bytes, sample_wav(24_000));

    let rich = MockServer::start(|req, sock| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer local-tok")
        );
        let reply = match req.target.as_str() {
            "/v1/models" => json_ok(json!({"models": ["kokoro-v1"]})),
            "/v1/audio/voices" => json_ok(json!({
                "voices": [
                    "af_bella",
                    {"id": "vi_linh", "name": "Linh", "language": "vi-VN,en"}
                ]
            })),
            other => panic!("unexpected rich compatible request: {other}"),
        };
        let _ = sock.write_all(&reply);
    });
    let rich_base = rich.base("/v1");
    let with_v1 = Access {
        provider: Provider::Compatible,
        base: &rich_base,
        key: "local-tok",
        model: "kokoro-v1",
    };
    let cat = probe(&with_v1).unwrap();
    assert!(cat.verified);
    assert_eq!(cat.models, vec!["kokoro-v1"]);
    assert_eq!(cat.voices.len(), 2);
    assert_eq!(cat.voices[0].id, "af_bella");
    assert_eq!(cat.voices[1].languages, vec!["vi-VN", "en"]);

    let auth_fail = MockServer::start(|_, sock| {
        let _ = sock.write_all(&http_reply(
            "401 Unauthorized",
            "application/json",
            "",
            b"{}",
        ));
    });
    let auth_base = auth_fail.base("/v1");
    let auth_access = Access {
        provider: Provider::Compatible,
        base: &auth_base,
        key: "wrong",
        model: "kokoro-v1",
    };
    assert_eq!(probe(&auth_access).unwrap_err(), Failure::Unauthorized);
}

#[test]
fn redirects_are_blocked_and_never_forward_credentials() {
    let sink_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&sink_hits);
    let sink = MockServer::start(move |_, sock| {
        hits.fetch_add(1, Ordering::SeqCst);
        let _ = sock.write_all(&json_ok(json!({})));
    });
    let location = format!("Location: {}/steal\r\n", sink.base(""));
    let primary = MockServer::start(move |_, sock| {
        let _ = sock.write_all(&http_reply(
            "307 Temporary Redirect",
            "text/plain",
            &location,
            b"",
        ));
    });
    let primary_base = primary.base("/v1");
    let access = Access {
        provider: Provider::OpenAI,
        base: &primary_base,
        key: "super-secret-key",
        model: "tts-1",
    };
    assert_eq!(probe(&access).unwrap_err(), Failure::Unsupported);
    let cancel = AtomicBool::new(false);
    assert_eq!(
        synthesize(&access, &speech("alloy", "Hi", "en", ""), &cancel).unwrap_err(),
        Failure::Unsupported
    );
    assert_eq!(sink_hits.load(Ordering::SeqCst), 0);
}

#[test]
fn error_taxonomy_disconnect_http200_json_and_cancel() {
    let replies = Arc::new(Mutex::new(VecDeque::from([
        Vec::new(),
        http_reply("401 Unauthorized", "application/json", "", b"{}"),
        http_reply("402 Payment Required", "application/json", "", b"{}"),
        http_reply(
            "429 Too Many Requests",
            "application/json",
            "Retry-After: 17\r\n",
            br#"{"error":{"code":"rate_limit_exceeded"}}"#,
        ),
        http_reply(
            "429 Too Many Requests",
            "application/json",
            "",
            br#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}"#,
        ),
        http_reply(
            "429 Too Many Requests",
            "application/json",
            "Retry-After: 9\r\n",
            br#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded for requests per minute"}}"#,
        ),
        http_reply("413 Payload Too Large", "application/json", "", b"{}"),
        http_reply("503 Service Unavailable", "text/plain", "", b"busy"),
        http_reply(
            "200 OK",
            "application/json",
            "",
            br#"{"error":"disguised failure"}"#,
        ),
        http_reply(
            "200 OK",
            "application/octet-stream",
            "",
            br#"{"error":"undetected mime"}"#,
        ),
        http_reply("200 OK", "audio/wav", "", b""),
    ])));
    let queue = Arc::clone(&replies);
    let server = MockServer::start(move |_, sock| {
        let reply = queue.lock().unwrap().pop_front().unwrap();
        if !reply.is_empty() {
            let _ = sock.write_all(&reply);
        }
    });

    let base = server.base("/v1");
    let access = Access {
        provider: Provider::OpenAI,
        base: &base,
        key: "oa-key",
        model: "tts-1",
    };
    let cancel = AtomicBool::new(false);
    let unit = speech("alloy", "Hello", "en", "");

    let expected = [
        Failure::Uncertain,
        Failure::Unauthorized,
        Failure::Quota,
        Failure::RateLimited(17),
        Failure::Quota,
        Failure::RateLimited(9),
        Failure::TooLong,
        Failure::Uncertain,
        Failure::InvalidAudio,
        Failure::InvalidAudio,
        Failure::InvalidAudio,
    ];
    for want in expected {
        assert_eq!(synthesize(&access, &unit, &cancel).unwrap_err(), want);
    }

    let cancelled = AtomicBool::new(true);
    let before = server.count();
    let start = Instant::now();
    assert_eq!(
        synthesize(&access, &unit, &cancelled).unwrap_err(),
        Failure::Cancelled
    );
    assert!(start.elapsed() < Duration::from_millis(500));
    assert_eq!(server.count(), before);

    // Closed loopback port proves definite pre-send failure -> Failure::Unsent.
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let closed_base = format!("http://{closed_addr}/v1");
    let closed_access = Access {
        base: &closed_base,
        ..access
    };
    assert_eq!(
        synthesize(&closed_access, &unit, &cancel).unwrap_err(),
        Failure::Unsent
    );
}

#[test]
fn cancellation_disconnects_stalled_post_before_headers_and_during_body() {
    for (provider, prefix, expected) in [
        (Provider::Compatible, "", Failure::Cancelled),
        (
            Provider::Compatible,
            "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nID3\x04\r\n",
            Failure::Cancelled,
        ),
        (
            Provider::Compatible,
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 17\r\nContent-Length: 100\r\n\r\nbusy",
            Failure::RateLimited(17),
        ),
        (
            Provider::MiniMax,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 100\r\n\r\ndata: {",
            Failure::Cancelled,
        ),
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let server = MockServer::start(move |req, sock| {
            assert_eq!(req.method, "POST");
            sock.write_all(prefix.as_bytes()).unwrap();
            tx.send(cancel_and_expect_disconnect(sock, &flag)).unwrap();
        });
        let access = Access {
            provider,
            base: &server.base(""),
            key: "test-key",
            model: "synth",
        };
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = crate::ledger::Ledger::open(dir.path()).unwrap();
        let id = ledger.begin("job", "part").unwrap();
        let err = synthesize(&access, &speech("v1", "Hello", "en", ""), &cancel).unwrap_err();
        let returned = Instant::now();
        let started = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(returned.duration_since(started) < Duration::from_millis(500));
        assert_eq!(err, expected);
        assert_eq!(server.count(), 1);

        ledger.failed(id, &err).unwrap();
        drop(ledger);
        let mut reopened = crate::ledger::Ledger::open(dir.path()).unwrap();
        if err == Failure::Cancelled {
            assert_eq!(reopened.uncertain("job").unwrap(), Some(id));
            assert!(reopened.begin("job", "part").is_err());
        } else {
            // A definitive 429 rejection remains eligible for retry after cooldown.
            assert_eq!(reopened.uncertain("job").unwrap(), None);
        }
    }
}

#[test]
fn cancellation_checks_do_not_extend_header_or_body_timeouts() {
    for prefix in ["", "HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n1234"] {
        let server = MockServer::start(move |_, sock| {
            sock.write_all(prefix.as_bytes()).unwrap();
            crate::test_http::expect_disconnect(sock);
        });
        let access = Access {
            provider: Provider::Compatible,
            base: &server.base(""),
            key: "",
            model: "synth",
        };
        let session = http::Session::new(
            &access,
            http::AuthKind::BearerOptional,
            Duration::from_millis(200),
        )
        .unwrap();
        let url = session.url(&["audio", "speech"], &[]).unwrap();
        let cancel = AtomicBool::new(false);
        let start = Instant::now();
        let result = session
            .post_json(url, "audio/pcm", &json!({}), Some(&cancel))
            .and_then(|resp| http::read_body(resp, 8, Failure::InvalidAudio));
        drop(session);
        assert_eq!(result.unwrap_err(), Failure::Uncertain);
        assert!((Duration::from_millis(180)..Duration::from_secs(1)).contains(&start.elapsed()));
        assert_eq!(server.count(), 1);
    }
}

#[test]
fn declared_and_streamed_body_limits_are_enforced() {
    for response in [
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n",
    ] {
        let server = MockServer::start(move |_, sock| sock.write_all(response.as_bytes()).unwrap());
        let url = url::Url::parse(&server.base("/example")).unwrap();
        let client = http::HttpClient::new(&url, Duration::from_secs(1)).unwrap();
        let cancel = AtomicBool::new(false);
        let resp = client.download(&url, &cancel).unwrap();
        assert_eq!(
            http::read_body(resp, 4, Failure::InvalidAudio),
            Err(Failure::InvalidAudio)
        );
    }
}

#[test]
fn slow_transfer_finishes_once_and_truncated_audio_stays_uncertain() {
    for truncate in [false, true] {
        let server = MockServer::start(move |_, sock| {
            thread::sleep(Duration::from_millis(100));
            let reply = http_reply("200 OK", "audio/pcm", "", &[1, 2, 3, 4]);
            let (first, last) = reply.split_at(reply.len() - 2);
            sock.write_all(first).unwrap();
            thread::sleep(Duration::from_millis(100));
            if !truncate {
                sock.write_all(last).unwrap();
            }
        });
        let access = Access {
            provider: Provider::Compatible,
            base: &server.base(""),
            key: "",
            model: "synth",
        };
        let start = Instant::now();
        let result = synthesize(
            &access,
            &speech("v1", "Hello", "en", ""),
            &AtomicBool::new(false),
        );
        assert!(start.elapsed() >= Duration::from_millis(190));
        assert_eq!(server.count(), 1);
        if truncate {
            assert_eq!(result.unwrap_err(), Failure::Uncertain);
        } else {
            let audio = result.unwrap();
            assert_eq!(audio.bytes, [1, 2, 3, 4]);
            assert_eq!(audio.pcm_hz, Some(24_000));
        }
    }
}
