use super::*;
use crate::Provider;
use crate::test_http::{MockServer, http_reply, json_ok};
use serde_json::json;
use std::{
    collections::VecDeque,
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[test]
fn elevenlabs_public_discovery_is_read_only_paginated_and_non_granting() {
    let server = MockServer::start(|req, sock| {
        assert_eq!(req.method, "GET");
        assert!(req.body.is_empty());
        assert_eq!(
            req.headers.get("xi-api-key").map(String::as_str),
            Some("synth-el-key")
        );
        assert!(!req.target.contains("synth-el-key"));
        assert!(!req.target.contains("/voices/add"));
        let reply = match req.target.as_str() {
            "/v1/shared-voices?page_size=2&page=0&search=warm+narrator&language=vi&gender=female&featured=true" => {
                json_ok(json!({
                    "voices": [
                        {
                            "voice_id": "pub_v1",
                            "public_owner_id": "owner-private-do-not-expose",
                            "name": "Thu\r\nHa",
                            "gender": "FEMALE",
                            "age": "young",
                            "accent": "southern",
                            "category": "professional",
                            "use_case": "audiobook",
                            "description": "Warm\tstoryteller",
                            "language": "vi",
                            "featured": true,
                            "free_users_allowed": false,
                            "fiat_rate": 0.42,
                            "preview_url": "https://cdn.example.invalid/signed.mp3?token=secret",
                            "verified_languages": [
                                {
                                    "locale": "vi-VN",
                                    "language": "vi",
                                    "preview_url": "https://cdn.example.invalid/clean_v1.mp3"
                                }
                            ]
                        },
                        {
                            "voice_id": "pub_v2",
                            "name": "Minh",
                            "language": "vi",
                            "preview_url": "http://insecure.example.invalid/v2.mp3"
                        }
                    ],
                    "has_more": true,
                    "last_sort_id": "sort-1",
                    "total_count": 5
                }))
            }
            "/v1/shared-voices?page_size=2&page=1&search=warm+narrator&language=vi&gender=female&featured=true" => {
                json_ok(json!({
                    "voices": [
                        {"voice_id": "pub_v2", "name": "Duplicate"},
                        {"voice_id": "pub_v3", "name": "Lan", "locale": "vi-VN", "free_users_allowed": true}
                    ],
                    "has_more": true,
                    "last_sort_id": "sort-2",
                    "total_count": 5
                }))
            }
            other => panic!("unexpected ElevenLabs public discovery request: {other}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = server.base("");
    let access = Access {
        provider: Provider::ElevenLabs,
        base: &base,
        key: "synth-el-key",
        model: "eleven_multilingual_v2",
    };
    let query = ElevenLabsPublicQuery {
        page: 0,
        page_size: 2,
        max_pages: 2,
        max_voices: 10,
        search: Some("warm narrator".to_owned()),
        language: Some("vi".to_owned()),
        gender: Some("female".to_owned()),
        featured: Some(true),
        ..Default::default()
    };

    let page = discover_elevenlabs_public(&access, &query, None).unwrap();
    assert_eq!(page.page, 0);
    assert_eq!(page.pages_fetched, 2);
    assert!(page.has_more);
    assert!(page.truncated);
    assert_eq!(page.next_page, Some(2));
    assert_eq!(page.total_count, Some(5));
    assert_eq!(page.voices.len(), 3);

    let first = &page.voices[0];
    assert_eq!(first.voice.id, "pub_v1");
    assert_eq!(first.voice.name, "Thu Ha");
    assert_eq!(first.voice.gender, "female");
    assert_eq!(first.voice.tone, "Warm storyteller");
    assert_eq!(first.voice.languages, vec!["vi-VN", "vi"]);
    assert_eq!(
        first.voice.preview_url.as_deref(),
        Some("https://cdn.example.invalid/clean_v1.mp3")
    );
    assert_eq!(first.category, "professional");
    assert_eq!(first.accent, "southern");
    assert_eq!(first.use_case, "audiobook");
    assert!(first.featured);
    assert_eq!(first.free_users_allowed, Some(false));
    assert_eq!(
        first.access,
        PublicVoiceAccess::ReadOnlyRequiresAccountGrant
    );
    assert!(!first.grants_local_access());
    assert_eq!(page.voices[1].voice.preview_url, None);
    assert_eq!(page.voices[2].voice.id, "pub_v3");
    assert_eq!(page.voices[2].free_users_allowed, Some(true));

    // Privacy check: no owner ID, no pricing/rate, no API key in debug representation.
    let debug_text = format!("{page:?}");
    assert!(!debug_text.contains("owner-private-do-not-expose"));
    assert!(!debug_text.contains("synth-el-key"));
    assert!(!debug_text.contains("token=secret"));
}

#[test]
fn elevenlabs_public_discovery_enforces_limits_loops_cancel_and_redirects() {
    let sink_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&sink_hits);
    let sink = MockServer::start(move |_, sock| {
        hits.fetch_add(1, Ordering::SeqCst);
        let _ = sock.write_all(&json_ok(json!({"voices": []})));
    });
    let redirect_hdr = format!("Location: {}/leak\r\n", sink.base(""));

    let replies = Arc::new(Mutex::new(VecDeque::from([
        // 1) Mid-page voice cap test: 3 voices returned when max_voices=2.
        json_ok(json!({
            "voices": [
                {"voice_id": "v1", "name": "One"},
                {"voice_id": "v2", "name": "Two"},
                {"voice_id": "v3", "name": "Three"}
            ],
            "has_more": true
        })),
        // 2) Exact page-boundary voice cap test: 2 voices returned when max_voices=2, max_pages=3.
        json_ok(json!({
            "voices": [
                {"voice_id": "b1", "name": "B1"},
                {"voice_id": "b2", "name": "B2"}
            ],
            "has_more": true
        })),
        // 3) Cursor loop test (2 pages with same last_sort_id).
        json_ok(json!({
            "voices": [{"voice_id": "c1", "name": "C1"}],
            "has_more": true,
            "last_sort_id": "loop-cursor"
        })),
        json_ok(json!({
            "voices": [{"voice_id": "c2", "name": "C2"}],
            "has_more": true,
            "last_sort_id": "loop-cursor"
        })),
        // 4) Redirect test.
        http_reply("307 Temporary Redirect", "text/plain", &redirect_hdr, b""),
    ])));
    let queue = Arc::clone(&replies);
    let server = MockServer::start(move |_, sock| {
        let reply = queue.lock().unwrap().pop_front().unwrap();
        let _ = sock.write_all(&reply);
    });

    let base = server.base("");
    let access = Access {
        provider: Provider::ElevenLabs,
        base: &base,
        key: "synth-el-key",
        model: "eleven_multilingual_v2",
    };

    // Strict pre-flight validation must reject before any network I/O.
    let bad_cases = [
        ElevenLabsPublicQuery {
            page: MAX_PUBLIC_PAGE_INDEX + 1,
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            page_size: MAX_PAGE_SIZE + 1,
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            max_pages: MAX_PUBLIC_PAGES_PER_CALL + 1,
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            max_voices: MAX_PUBLIC_VOICES_PER_CALL + 1,
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            search: Some("bad\r\nheader".to_owned()),
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            search: Some("a".repeat(MAX_QUERY_TEXT_BYTES + 1)),
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            language: Some("vi;evil".to_owned()),
            ..Default::default()
        },
        ElevenLabsPublicQuery {
            gender: Some("female&extra=1".to_owned()),
            ..Default::default()
        },
    ];
    for q in &bad_cases {
        assert_eq!(
            discover_elevenlabs_public(&access, q, None).unwrap_err(),
            Failure::Unsupported
        );
    }
    let wrong_provider = Access {
        provider: Provider::Gemini,
        ..access
    };
    assert_eq!(
        discover_elevenlabs_public(&wrong_provider, &ElevenLabsPublicQuery::default(), None)
            .unwrap_err(),
        Failure::Unsupported
    );
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        discover_elevenlabs_public(&access, &ElevenLabsPublicQuery::default(), Some(&cancelled))
            .unwrap_err(),
        Failure::Cancelled
    );
    assert_eq!(server.count(), 0);

    // 1) Mid-page voice cap stops cleanly with truncated=true and next_page=None.
    let mid_cap = discover_elevenlabs_public(
        &access,
        &ElevenLabsPublicQuery {
            max_voices: 2,
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(mid_cap.voices.len(), 2);
    assert!(mid_cap.truncated);
    assert!(mid_cap.has_more);
    assert_eq!(mid_cap.next_page, None);
    assert_eq!(server.count(), 1);

    // 2) Boundary voice cap does not issue a wasted second page request.
    let boundary_cap = discover_elevenlabs_public(
        &access,
        &ElevenLabsPublicQuery {
            max_pages: 3,
            max_voices: 2,
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(boundary_cap.voices.len(), 2);
    assert_eq!(boundary_cap.pages_fetched, 1);
    assert!(boundary_cap.truncated);
    assert_eq!(boundary_cap.next_page, Some(1));
    assert_eq!(server.count(), 2);

    // 3) Repeated sort cursor fails with Failure::Uncertain.
    assert_eq!(
        discover_elevenlabs_public(
            &access,
            &ElevenLabsPublicQuery {
                max_pages: 3,
                ..Default::default()
            },
            None,
        )
        .unwrap_err(),
        Failure::Uncertain
    );
    assert_eq!(server.count(), 4);

    // 4) Redirect is blocked and never touches sink.
    assert_eq!(
        discover_elevenlabs_public(&access, &ElevenLabsPublicQuery::default(), None).unwrap_err(),
        Failure::Unsupported
    );
    assert_eq!(sink_hits.load(Ordering::SeqCst), 0);
}

#[test]
fn gemini_extended_discovery_paginates_merges_presets_and_verifies_models() {
    let server = MockServer::start(|req, sock| {
        assert_eq!(req.method, "GET");
        assert!(req.body.is_empty());
        assert_eq!(
            req.headers.get("x-goog-api-key").map(String::as_str),
            Some("synth-gem-key")
        );
        assert!(!req.target.contains("key="));
        assert!(!req.target.contains("synth-gem-key"));
        let reply = match req.target.as_str() {
            "/v1beta/models?pageSize=100" => json_ok(json!({
                "models": [
                    {"name": "models/gemini-2.5-flash-preview-tts", "supportedGenerationMethods": ["generateContent"]}
                ]
            })),
            "/v1beta/voices?pageSize=2" => json_ok(json!({
                "voices": [
                    {
                        "id": "Kore",
                        "displayName": "Kore Studio",
                        "description": "Firm\nnarrator",
                        "languageCodes": ["vi-VN", "en-US"],
                        "ssmlGender": "SSML_VOICE_GENDER_FEMALE"
                    },
                    {
                        "name": "voices/voice_custom_01",
                        "display_name": "Custom Narrator",
                        "language_codes": ["vi-VN"],
                        "preview_url": "https://generativelanguage.googleapis.com/samples/c1.wav"
                    }
                ],
                "nextPageToken": "tok-2"
            })),
            "/v1beta/voices?pageSize=2&pageToken=tok-2" => json_ok(json!({
                "voices": [
                    {
                        "id": "voice_custom_01",
                        "displayName": "Duplicate Custom"
                    },
                    {
                        "id": "Puck",
                        "displayName": "Puck"
                    }
                ],
                "next_page_token": ""
            })),
            other => panic!("unexpected Gemini discovery request: {other}"),
        };
        let _ = sock.write_all(&reply);
    });

    // Works with `/v1beta` base and resolves cleanly.
    let base_v1beta = server.base("/v1beta");
    let access = Access {
        provider: Provider::Gemini,
        base: &base_v1beta,
        key: "synth-gem-key",
        model: "gemini-2.5-flash-preview-tts",
    };
    let opts = GeminiDiscoveryOptions {
        page_size: 2,
        merge_presets: true,
        ..Default::default()
    };
    let probe = probe_gemini_catalog(&access, &opts, None).unwrap();
    assert!(probe.catalog.verified);
    assert_eq!(probe.catalog.models, vec!["gemini-2.5-flash-preview-tts"]);
    assert_eq!(probe.source, GeminiVoiceSource::Extended);
    assert_eq!(probe.pages_fetched, 2);
    assert_eq!(probe.extended_count, 3);
    // 30 prebuilt voices minus Kore and Puck already present = 28 merged presets -> 31 total.
    assert_eq!(probe.preset_count, 28);
    assert_eq!(probe.catalog.voices.len(), 31);
    assert_eq!(probe.catalog.voices[0].id, "Kore");
    assert_eq!(probe.catalog.voices[0].name, "Kore Studio");
    assert_eq!(probe.catalog.voices[0].tone, "Firm narrator");
    assert_eq!(probe.catalog.voices[0].gender, "female");
    assert_eq!(probe.catalog.voices[0].languages, vec!["vi-VN", "en-US"]);
    assert_eq!(probe.catalog.voices[1].id, "voice_custom_01");
    assert_eq!(probe.catalog.voices[1].gender, "");
    // Puck omitted languages and tone in API response -> enriched from documented prebuilt table.
    assert_eq!(probe.catalog.voices[2].id, "Puck");
    assert_eq!(probe.catalog.voices[2].tone, "Upbeat");
    assert!(probe.catalog.voices[2].languages.contains(&"vi".to_owned()));

    // Works with root base (appends `/v1beta/voices`) and `merge_presets: false`.
    let base_root = server.base("");
    let root_access = Access {
        base: &base_root,
        ..access
    };
    let extended_only = discover_gemini_voices(
        &root_access,
        &GeminiDiscoveryOptions {
            page_size: 2,
            merge_presets: false,
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(extended_only.voices.len(), 3);
    assert_eq!(extended_only.preset_count, 0);

    // Rejects non-`/v1beta` base path without touching network.
    let bad_base = server.base("/v1");
    let bad_access = Access {
        base: &bad_base,
        ..access
    };
    let before = server.count();
    assert_eq!(
        discover_gemini_voices(&bad_access, &GeminiDiscoveryOptions::default(), None).unwrap_err(),
        Failure::Unsupported
    );
    assert_eq!(server.count(), before);
}

#[test]
fn gemini_discovery_distinguishes_preset_fallback_from_hard_errors() {
    let replies = Arc::new(Mutex::new(VecDeque::from([
        // 1) 404 on page 1 -> PresetFallback(EndpointUnavailable)
        http_reply("404 Not Found", "application/json", "", b"{}"),
        // 2) 403 PERMISSION_DENIED on page 1 -> PresetFallback(PermissionDenied)
        http_reply(
            "403 Forbidden",
            "application/json",
            "",
            br#"{"error":{"code":403,"status":"PERMISSION_DENIED","message":"Voices endpoint not enabled"}}"#,
        ),
        // 3) 200 OK with empty voices -> PresetFallback(EmptyCatalog)
        json_ok(json!({"voices": []})),
        // 4) 401 Unauthorized -> Err(Unauthorized)
        http_reply("401 Unauthorized", "application/json", "", b"{}"),
        // 5) 403 API_KEY_INVALID -> Err(Unauthorized)
        http_reply(
            "403 Forbidden",
            "application/json",
            "",
            br#"{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"reason":"API_KEY_INVALID"}]}}"#,
        ),
        // 6) 403 Quota -> Err(Quota)
        http_reply(
            "403 Forbidden",
            "application/json",
            "",
            br#"{"error":{"code":403,"message":"Insufficient quota"}}"#,
        ),
        // 7) 429 Rate limit -> Err(RateLimited(12))
        http_reply(
            "429 Too Many Requests",
            "application/json",
            "Retry-After: 12\r\n",
            br#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"Rate limit per minute"}}"#,
        ),
        // 8) Page 1 OK + Page 2 404 -> Err(Uncertain), must NEVER fall back mid-pagination
        json_ok(json!({
            "voices": [{"id": "custom_a"}],
            "nextPageToken": "p2"
        })),
        http_reply("404 Not Found", "application/json", "", b"{}"),
        // 9) Token loop -> Err(Uncertain)
        json_ok(json!({
            "voices": [{"id": "loop_a"}],
            "nextPageToken": "same-tok"
        })),
        json_ok(json!({
            "voices": [{"id": "loop_b"}],
            "nextPageToken": "same-tok"
        })),
        // 10) Duplicate non-advancing page -> Err(Uncertain)
        json_ok(json!({
            "voices": [{"id": "dup_a"}],
            "nextPageToken": "t1"
        })),
        json_ok(json!({
            "voices": [{"id": "dup_a"}],
            "nextPageToken": "t2"
        })),
        // 11) Exceeding max_voices -> Err(Uncertain)
        json_ok(json!({
            "voices": [{"id": "m1"}, {"id": "m2"}, {"id": "m3"}]
        })),
    ])));
    let queue = Arc::clone(&replies);
    let server = MockServer::start(move |_, sock| {
        let reply = queue.lock().unwrap().pop_front().unwrap();
        let _ = sock.write_all(&reply);
    });

    let base = server.base("/v1beta");
    let access = Access {
        provider: Provider::Gemini,
        base: &base,
        key: "synth-gem-key",
        model: "gemini-2.5-flash-preview-tts",
    };
    let opts = GeminiDiscoveryOptions::default();

    let r1 = discover_gemini_voices(&access, &opts, None).unwrap();
    assert_eq!(
        r1.source,
        GeminiVoiceSource::PresetFallback(GeminiFallbackReason::EndpointUnavailable)
    );
    assert_eq!(r1.voices.len(), gemini_prebuilt_voices().len());
    assert_eq!(r1.extended_count, 0);

    let r2 = discover_gemini_voices(&access, &opts, None).unwrap();
    assert_eq!(
        r2.source,
        GeminiVoiceSource::PresetFallback(GeminiFallbackReason::PermissionDenied)
    );
    assert_eq!(r2.voices.len(), 30);

    let r3 = discover_gemini_voices(&access, &opts, None).unwrap();
    assert_eq!(
        r3.source,
        GeminiVoiceSource::PresetFallback(GeminiFallbackReason::EmptyCatalog)
    );
    assert_eq!(r3.voices.len(), 30);

    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::Unauthorized
    );
    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::Unauthorized
    );
    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::Quota
    );
    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::RateLimited(12)
    );
    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::Uncertain
    );
    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::Uncertain
    );
    assert_eq!(
        discover_gemini_voices(&access, &opts, None).unwrap_err(),
        Failure::Uncertain
    );
    assert_eq!(
        discover_gemini_voices(
            &access,
            &GeminiDiscoveryOptions {
                max_voices: 2,
                ..Default::default()
            },
            None,
        )
        .unwrap_err(),
        Failure::Uncertain
    );
}

#[test]
fn compatible_safe_relative_path_validation_blocks_attacks() {
    for (raw, expected, origin_rel) in [
        ("audio/voices", "audio/voices", false),
        ("custom/v1.2/voices.json", "custom/v1.2/voices.json", false),
        ("voices.csv/", "voices.csv", false),
        ("/api/voices", "/api/voices", true),
        ("/v1/tts_voices-2/", "/v1/tts_voices-2", true),
    ] {
        let parsed = validate_compatible_voices_path(raw).unwrap();
        assert_eq!(parsed.as_str(), expected, "{raw}");
        assert_eq!(parsed.is_origin_relative(), origin_rel, "{raw}");
    }

    let over_len = "a".repeat(MAX_CUSTOM_PATH_BYTES + 1);
    let over_seg = "a".repeat(MAX_CUSTOM_SEGMENT_BYTES + 1);
    let too_deep = (0..=MAX_CUSTOM_PATH_SEGMENTS)
        .map(|i| format!("s{i}"))
        .collect::<Vec<_>>()
        .join("/");

    for bad in [
        "",
        "/",
        "   ",
        " /voices",
        "/voices ",
        "/my voices",
        "https://evil.example/voices",
        "http://127.0.0.1:9999/voices",
        "file:///etc/passwd",
        "http:voices",
        "//evil.example/voices",
        "/v1//voices",
        "../secret",
        "/v1/../secret",
        "./voices",
        "/.env",
        "/voices.",
        "/foo..bar/voices",
        "/voices?api_key=leak",
        "/voices#frag",
        "/user@evil.example/voices",
        "/%2e%2e/secret",
        "/voices%2fextra",
        "/voices\\secret",
        "/voices\r\nX-Inject: 1",
        over_len.as_str(),
        over_seg.as_str(),
        too_deep.as_str(),
    ] {
        assert_eq!(
            validate_compatible_voices_path(bad),
            Err(Failure::Unsupported),
            "expected rejection for {bad:?}"
        );
    }
}

#[test]
fn compatible_custom_endpoint_discovery_json_csv_redirects_and_limits() {
    let sink_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&sink_hits);
    let sink = MockServer::start(move |_, sock| {
        hits.fetch_add(1, Ordering::SeqCst);
        let _ = sock.write_all(&json_ok(json!({"voices": ["stolen"]})));
    });
    let redirect_hdr = format!("Location: {}/steal\r\n", sink.base(""));

    let server = MockServer::start(move |req, sock| {
        assert_eq!(req.method, "GET");
        assert!(req.body.is_empty());
        let reply = match req.target.as_str() {
            "/v1/models" => json_ok(json!({"data": [{"id": "kokoro-v1"}]})),
            "/v1/audio/voices" => http_reply("404 Not Found", "application/json", "", b"{}"),
            "/api/custom/voices" => {
                assert_eq!(
                    req.headers.get("authorization").map(String::as_str),
                    Some("Bearer synth-local-tok")
                );
                json_ok(json!({
                    "items": [
                        "af_bella",
                        {
                            "id": "vi_linh",
                            "displayName": "Linh\r\nStudio",
                            "languageCodes": ["vi-VN", "en"],
                            "gender": "FEMALE",
                            "description": "Clear\treading",
                            "previewUrl": "https://cdn.example.invalid/linh.mp3"
                        },
                        {
                            "id": "vi_linh",
                            "displayName": "Duplicate"
                        }
                    ]
                }))
            }
            "/v1/custom/voices.json" => {
                assert!(!req.headers.contains_key("authorization"));
                json_ok(json!(["voice_a", "voice_b", "voice_c"]))
            }
            "/exports/voices.csv" => http_reply(
                "200 OK",
                "text/csv; charset=utf-8",
                "",
                "\u{feff}voice_id,name,language,gender,tone\r\nv1,An,vi-VN|en,male,Warm\r\nv1,Dup,en,male,Dup\r\n"
                    .as_bytes(),
            ),
            "/exports/unsafe.csv" => http_reply(
                "200 OK",
                "text/csv",
                "",
                b"id,name,api_key\r\nv1,An,secret\r\n",
            ),
            "/exports/page.html" => http_reply(
                "200 OK",
                "text/html",
                "",
                b"<!doctype html><html><body>Login</body></html>",
            ),
            "/exports/error200" => json_ok(json!({"error": "disguised failure"})),
            "/exports/redirect" => {
                http_reply("307 Temporary Redirect", "text/plain", &redirect_hdr, b"")
            }
            "/exports/missing" => http_reply("404 Not Found", "application/json", "", b"{}"),
            other => panic!("unexpected Compatible discovery request: {other}"),
        };
        let _ = sock.write_all(&reply);
    });

    let base = server.base("/v1");
    let auth_access = Access {
        provider: Provider::Compatible,
        base: &base,
        key: "synth-local-tok",
        model: "kokoro-v1",
    };
    let anon_access = Access {
        key: "",
        ..auth_access
    };

    // Unsafe custom path must fail before any network request.
    assert_eq!(
        discover_compatible_voices(
            &auth_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("https://evil.example/voices".to_owned()),
                max_voices: 0,
            },
            None,
        )
        .unwrap_err(),
        Failure::Unsupported
    );
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        discover_compatible_voices(
            &auth_access,
            &CompatibleDiscoveryOptions::default(),
            Some(&cancelled),
        )
        .unwrap_err(),
        Failure::Cancelled
    );
    assert_eq!(server.count(), 0);

    // Default `audio/voices` missing returns endpoint_available = false without error.
    let default_missing =
        discover_compatible_voices(&anon_access, &CompatibleDiscoveryOptions::default(), None)
            .unwrap();
    assert!(!default_missing.endpoint_available);
    assert!(!default_missing.used_custom_path);
    assert_eq!(default_missing.endpoint_path, "audio/voices");
    assert!(default_missing.voices.is_empty());

    // Origin-relative custom path resolves from origin root (`/api/custom/voices`) and probes models.
    let probe = probe_compatible_catalog(
        &auth_access,
        &CompatibleDiscoveryOptions {
            custom_voices_path: Some("/api/custom/voices".to_owned()),
            max_voices: 0,
        },
        None,
    )
    .unwrap();
    assert!(probe.catalog.verified);
    assert!(probe.used_custom_path);
    assert!(probe.voices_endpoint_available);
    assert_eq!(probe.endpoint_path, "/api/custom/voices");
    assert_eq!(probe.catalog.models, vec!["kokoro-v1"]);
    assert_eq!(probe.catalog.voices.len(), 2);
    assert_eq!(probe.catalog.voices[0].id, "af_bella");
    assert_eq!(probe.catalog.voices[1].id, "vi_linh");
    assert_eq!(probe.catalog.voices[1].name, "Linh Studio");
    assert_eq!(probe.catalog.voices[1].gender, "female");
    assert_eq!(probe.catalog.voices[1].tone, "Clear reading");
    assert_eq!(probe.catalog.voices[1].languages, vec!["vi-VN", "en"]);
    assert_eq!(
        probe.catalog.voices[1].preview_url.as_deref(),
        Some("https://cdn.example.invalid/linh.mp3")
    );

    // Base-relative custom path resolves under `/v1` (`custom/voices.json` -> `/v1/custom/voices.json`).
    let rel = discover_compatible_voices(
        &anon_access,
        &CompatibleDiscoveryOptions {
            custom_voices_path: Some("custom/voices.json".to_owned()),
            max_voices: 10,
        },
        None,
    )
    .unwrap();
    assert_eq!(rel.endpoint_path, "custom/voices.json");
    assert_eq!(rel.voices.len(), 3);

    // Strict max_voices cap rejects oversized response.
    assert_eq!(
        discover_compatible_voices(
            &anon_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("custom/voices.json".to_owned()),
                max_voices: 2,
            },
            None,
        )
        .unwrap_err(),
        Failure::Uncertain
    );

    // CSV custom path parses safely and rejects credential columns.
    let csv_res = discover_compatible_voices(
        &anon_access,
        &CompatibleDiscoveryOptions {
            custom_voices_path: Some("/exports/voices.csv".to_owned()),
            max_voices: 10,
        },
        None,
    )
    .unwrap();
    assert_eq!(csv_res.voices.len(), 1);
    assert_eq!(csv_res.voices[0].id, "v1");
    assert_eq!(csv_res.voices[0].name, "An");
    assert_eq!(csv_res.voices[0].languages, vec!["vi-VN", "en"]);
    assert_eq!(csv_res.voices[0].gender, "male");
    assert_eq!(csv_res.voices[0].tone, "Warm");
    assert_eq!(csv_res.voices[0].preview_url, None);

    assert_eq!(
        discover_compatible_voices(
            &anon_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("/exports/unsafe.csv".to_owned()),
                max_voices: 10,
            },
            None,
        )
        .unwrap_err(),
        Failure::Uncertain
    );

    // HTML login page and disguised HTTP 200 error JSON are rejected.
    assert_eq!(
        discover_compatible_voices(
            &anon_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("/exports/page.html".to_owned()),
                max_voices: 10,
            },
            None,
        )
        .unwrap_err(),
        Failure::Uncertain
    );
    assert_eq!(
        discover_compatible_voices(
            &anon_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("/exports/error200".to_owned()),
                max_voices: 10,
            },
            None,
        )
        .unwrap_err(),
        Failure::Uncertain
    );

    // Explicit custom path returning 404 fails loudly with Failure::Unsupported.
    assert_eq!(
        discover_compatible_voices(
            &anon_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("/exports/missing".to_owned()),
                max_voices: 10,
            },
            None,
        )
        .unwrap_err(),
        Failure::Unsupported
    );

    // Redirect on custom path is blocked and never leaks Bearer token to sink.
    assert_eq!(
        discover_compatible_voices(
            &auth_access,
            &CompatibleDiscoveryOptions {
                custom_voices_path: Some("/exports/redirect".to_owned()),
                max_voices: 10,
            },
            None,
        )
        .unwrap_err(),
        Failure::Unsupported
    );
    assert_eq!(sink_hits.load(Ordering::SeqCst), 0);
}
