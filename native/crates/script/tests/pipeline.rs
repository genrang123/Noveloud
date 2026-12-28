use std::collections::BTreeMap;

use reader_script::Value;
use reader_script::analysis::{
    AnalysisContext, AnalysisMode, ListenerKind, Pov, PovType, SegmentType, TempEntity,
};
use reader_script::identities::{
    CROWD, Character, EXTRA_FEMALE, Gender, IdentityMap, NARRATOR, is_group, name_key,
};
use reader_script::prompt::{TRANSLATION, prepare_prompt};
use reader_script::reconcile::{Action, ReconcileContext, remap_segment};
use reader_script::segmentation::plan;
use reader_script::translation::{
    Passage, attach_translation, batch_payload, check_alignment, passages_from_analysis,
    plan_batches, validate_batch, validate_translation,
};
use serde_json::json;

fn person(id: &str, name: &str) -> Character {
    Character {
        id: id.into(),
        canonical_name: name.into(),
        aliases: vec![],
        gender: "female".into(),
        traits: "".into(),
    }
}

fn identities() -> IdentityMap {
    IdentityMap::new([person("char_z", "Lan"), person("char_a", "Aiko")]).unwrap()
}

#[test]
fn scoped_codes_bind_fixed_pov_and_restore_analysis_defaults() {
    let source = "Tôi đi. “Chào!” 🪻";
    let chunks = plan(source, &[]).unwrap();
    let chunk = &chunks[0];
    assert_eq!(chunk.sentences.len(), 3);
    let mut ids = identities();
    let payload = json!({
        "pov_character_id": "char_z", "registry": [], "system_roles": {"SYS_NARRATOR": "Narrator"},
        "manual_context": [{"speaker_id": "char_z", "text_vi": "char_a stays a source literal"}],
    });
    let wire = ids.encode_payload(payload.as_object().unwrap()).unwrap();
    assert_eq!(wire["registry"][0]["id"], "c2");
    assert_eq!(wire["pov_character_id"], "c2");
    assert_eq!(wire["system_roles"]["n"], "Narrator");
    assert_eq!(
        wire["manual_context"][0]["text_vi"],
        "char_a stays a source literal"
    );
    assert!(ids.expand("c1", false, true).is_err());
    let context = AnalysisContext {
        chunk,
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: Some(&Pov {
            pov_type: PovType::FirstPerson,
            pov_character_id: Some("char_z".into()),
        }),
        mode: AnalysisMode::Metadata,
    };
    let raw = json!({"segments": [
        {"first":1,"last":1,"type":"narration","speaker_id":"n"},
        {"first":2,"last":2,"type":"dialogue","speaker_id":"c2","addressee_kind":"self","addressee_id":"c2"},
        {"first":3,"last":3,"type":"narration","speaker_id":"n"}
    ], "temp_entities": [], "aliases": [{"sentence":2,"quote":"Tôi","alias":"Tôi","canonical_id":"c2"}]});
    let analysis = context.validate_wire(&raw).unwrap();
    assert_eq!(analysis.segments[0].speaker_id, "char_z");
    assert_eq!(analysis.segments[0].emotion, "neutral");
    assert_eq!(
        analysis.segments[1].addressee_kind,
        ListenerKind::SelfAddress
    );
    assert_eq!(analysis.segments[1].addressee_id, None);
    assert_eq!(analysis.aliases[0].sentence, 1);
    assert_eq!(
        context.validate_receipt(&json!(analysis)).unwrap(),
        analysis
    );
    assert_eq!(
        passages_from_analysis(source, chunk, &analysis).unwrap()[2].text,
        "🪻"
    );
    let mut bad = raw.clone();
    bad["segments"][1]["speaker_id"] = json!("n");
    assert_eq!(
        context.validate_wire(&bad).unwrap_err().path.as_deref(),
        Some("/segments/1/speaker_id")
    );
    bad = raw.clone();
    bad["segments"][0]["pov_type"] = json!("first_person");
    assert_eq!(context.validate_wire(&bad).unwrap_err().code, "pov");
    bad = raw;
    bad["segments"][1]["addressee_id"] = json!("c1");
    assert_eq!(context.validate_wire(&bad).unwrap_err().code, "identity");
}

#[test]
fn wire_listener_defaults_preserve_speaker_and_require_real_character_ids() {
    let source = "“Đi thôi!”";
    let chunks = plan(source, &[]).unwrap();
    let ids = identities();
    let context = AnalysisContext {
        chunk: &chunks[0],
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: Some(&Pov {
            pov_type: PovType::ThirdPerson,
            pov_character_id: None,
        }),
        mode: AnalysisMode::Metadata,
    };
    let mut raw = json!({"segments":[{"first":1,"last":1,"type":"dialogue","speaker_id":"f",
        "emotion":"happy","addressee_kind":"character"}],"temp_entities":[]});
    assert!(context.validate_wire(&raw).is_err());
    for id in ["f", "m", "SYS_EXTRA_FEMALE", "SYS_EXTRA_MALE"] {
        raw["segments"][0]["addressee_id"] = json!(id);
        let analysis = context.validate_wire(&raw).unwrap();
        let row = &analysis.segments[0];
        assert_eq!(row.speaker_id, EXTRA_FEMALE);
        assert_eq!(row.emotion, "happy");
        assert_eq!(row.addressee_kind, ListenerKind::Unknown);
        assert_eq!(row.addressee_id, None);
        assert_eq!(
            context.validate_receipt(&json!(analysis)).unwrap(),
            analysis
        );
    }
    for id in ["c99", "TEMP_missing", "g", "n", "SYS_NARRATOR"] {
        raw["segments"][0]["addressee_id"] = json!(id);
        assert!(context.validate_wire(&raw).is_err());
    }
    raw["segments"][0]["addressee_id"] = json!("c2");
    let valid = context.validate_wire(&raw).unwrap();
    assert_eq!(valid.segments[0].addressee_id.as_deref(), Some("char_z"));
    raw["segments"][0]["addressee_kind"] = json!("group");
    assert!(context.validate_wire(&raw).is_err());
    raw["segments"][0]
        .as_object_mut()
        .unwrap()
        .remove("addressee_id");
    for (kind, expected) in [
        ("group", ListenerKind::Group),
        ("unknown", ListenerKind::Unknown),
        ("self", ListenerKind::SelfAddress),
    ] {
        raw["segments"][0]["addressee_kind"] = json!(kind);
        let result = context.validate_wire(&raw).unwrap();
        assert_eq!(result.segments[0].addressee_kind, expected);
        assert_eq!(result.segments[0].addressee_id, None);
    }
}

#[test]
fn aliases_check_all_registered_owners_but_do_not_register_each_other() {
    let mut a = person("char_a", "Sudō");
    a.aliases = vec!["SUDOU".into(), "Straße".into()];
    let mut ids =
        IdentityMap::new([a, person("char_b", "Lan"), person("char_c", "Strasse")]).unwrap();
    let payload = json!({"registry":[{"id":"char_a"},{"id":"char_b"}]});
    ids.encode_payload(payload.as_object().unwrap()).unwrap();
    let source = "Sudo\u{304} Kim STRASSE.";
    let chunks = plan(source, &[]).unwrap();
    let context = AnalysisContext {
        chunk: &chunks[0],
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: Some(&Pov {
            pov_type: PovType::ThirdPerson,
            pov_character_id: None,
        }),
        mode: AnalysisMode::Metadata,
    };
    let mut raw = json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],
    "temp_entities":[], "aliases":[
        {"sentence":1,"quote":source,"alias":"Sudo\u{304}","canonical_id":"c1"},
        {"sentence":1,"quote":source,"alias":"Kim","canonical_id":"c1"},
        {"sentence":1,"quote":source,"alias":"Kim","canonical_id":"c2"}
    ]});
    let checked = context.validate_wire(&raw).unwrap();
    assert_eq!(context.validate_receipt(&json!(checked)).unwrap(), checked);
    raw["aliases"][2]["alias"] = json!("STRASSE");
    raw["aliases"][2]["canonical_id"] = json!("c1");
    let error = context.validate_wire(&raw).unwrap_err();
    assert_eq!(error.path.as_deref(), Some("/aliases/2"));
    assert_eq!(error.message, "Alias belongs to another character");
}

#[test]
fn validates_protected_ranges_and_temp_evidence() {
    let source = "Aiko attends. “Lan!”";
    let chunks = plan(source, &[(5, 13)]).unwrap();
    let chunk = &chunks[0];
    let ids = identities();
    let context = AnalysisContext {
        chunk,
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: None,
        mode: AnalysisMode::Metadata,
    };
    let pov = json!({"pov_type":"third_person","pov_character_id":null});
    let mut raw = pov.clone();
    raw["temp_entities"] = json!([]);
    let mut first = pov.clone();
    first.as_object_mut().unwrap().extend(
        json!({"first":1,"last":chunk.sentences.len(),"type":"narration","speaker_id":"n"})
            .as_object()
            .unwrap()
            .clone(),
    );
    raw["segments"] = json!([first.clone()]);
    assert_eq!(
        context.validate_wire(&raw).unwrap_err().code,
        "protected_boundary"
    );
    let mut rows = vec![];
    for sentence in &chunk.sentences {
        first["first"] = json!(sentence.id);
        first["last"] = json!(sentence.id);
        rows.push(first.clone());
    }
    raw["segments"] = json!(rows);
    raw["segments"][0]["speaker_id"] = json!("TEMP_a");
    assert_eq!(
        context.validate_wire(&raw).unwrap_err().code,
        "temp_identity"
    );
    raw["temp_entities"] = json!([{ "temp_id":"TEMP_a","description":"Aiko","sample_context":"Aiko attends.","gender":"female","canonical_name":"Aiko" }]);
    assert!(context.validate_wire(&raw).is_ok());
    raw["temp_entities"][0]["description"] = json!("Other Name");
    assert_eq!(context.validate_wire(&raw).unwrap_err().code, "evidence");
}

#[test]
fn wire_evidence_restores_source_whitespace_and_offsets_without_rewriting_receipts() {
    let source = "Người\u{a0}bán  hàng gọi Mai. Mai đáp.";
    let chunks = plan(source, &[]).unwrap();
    let chunk = &chunks[0];
    let ids = identities();
    let context = AnalysisContext {
        chunk,
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: Some(&Pov {
            pov_type: PovType::ThirdPerson,
            pov_character_id: None,
        }),
        mode: AnalysisMode::Metadata,
    };
    let raw = json!({
        "segments":[{"first":1,"last":2,"type":"narration","speaker_id":"n"}],
        "temp_entities":[{"temp_id":"TEMP_1","gender":"unknown","canonical_name":"",
            "description":" Người bán\thàng ","sample_context":"Người bán hàng gọi Mai.\n\n"}],
        "facts":[{"sentence":1,"quote":" Người bán hàng ","kind":"diễn biến","claim":"Gọi Mai","provenance":"stated"}],
        "aliases":[{"sentence":1,"quote":"\ngọi   Mai.\t","alias":"Mai","canonical_id":"char_z"}],
        "pauses":[{"sentence":2,"after_quote":"bán hàng\n","level":"longer"}]
    });
    let output = context.validate_wire(&raw).unwrap();
    let entity = &output.temp_entities[0];
    assert_eq!(entity.sample_context, "Người\u{a0}bán  hàng gọi Mai.");
    assert_eq!(entity.description, "Người\u{a0}bán  hàng");
    assert_eq!(output.facts[0].quote, entity.description);
    assert_eq!(output.aliases[0].quote, "gọi Mai.");
    let pause = &output.pauses[0];
    assert_eq!(pause.sentence, 1);
    assert_eq!(pause.after_quote, "bán  hàng");
    let mut id = pause.sentence;
    let (start, end) = reader_script::analysis::anchor(chunk, &mut id, &pause.after_quote).unwrap();
    assert_eq!(
        source
            .chars()
            .skip(start)
            .take(end - start)
            .collect::<String>(),
        pause.after_quote
    );
    assert_eq!(context.validate_receipt(&json!(output)).unwrap(), output);
    let mut receipt = json!(output);
    receipt["temp_entities"][0]["sample_context"] =
        raw["temp_entities"][0]["sample_context"].clone();
    assert!(context.validate_receipt(&receipt).is_err());
    for (path, bad) in [
        ("/temp_entities/0/sample_context", "Người bán hàng gọi Mai!"),
        ("/temp_entities/0/description", "Người bán xe"),
        ("/facts/0/quote", "Ngườibán hàng"),
        ("/facts/0/quote", "\t\n"),
        ("/facts/0/quote", "Mai. Mai"),
        ("/aliases/0/quote", "bán hàng"),
        ("/pauses/0/after_quote", "gọi Mài"),
    ] {
        let mut invalid = raw.clone();
        *invalid.pointer_mut(path).unwrap() = json!(bad);
        assert_eq!(
            context.validate_wire(&invalid).unwrap_err().code,
            "evidence",
            "{path}"
        );
    }
    let mut ambiguous = raw.clone();
    ambiguous["temp_entities"][0]["sample_context"] = json!("Mai\n");
    ambiguous["temp_entities"][0]["description"] = json!("Mai");
    assert!(context.validate_wire(&ambiguous).is_err());
    let mut ambiguous = raw.clone();
    ambiguous["facts"][0]["sentence"] = json!(99);
    ambiguous["facts"][0]["quote"] = json!("\nMai\n");
    assert!(context.validate_wire(&ambiguous).is_err());
}

#[test]
fn whitespace_fallback_rejects_overlapping_matches_and_preserves_literal_symbols() {
    let source = "Ha Ha Ha + (Mai).";
    let chunks = plan(source, &[]).unwrap();
    let ids = identities();
    let context = AnalysisContext {
        chunk: &chunks[0],
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: Some(&Pov {
            pov_type: PovType::ThirdPerson,
            pov_character_id: None,
        }),
        mode: AnalysisMode::Metadata,
    };
    let mut raw = json!({
        "segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],
        "temp_entities":[],"pauses":[{"sentence":1,"after_quote":"Ha  Ha","level":"shorter"}]
    });
    assert_eq!(context.validate_wire(&raw).unwrap_err().code, "evidence");
    raw["pauses"][0]["after_quote"] = json!("Ha  +  (Mai).\n");
    assert_eq!(
        context.validate_wire(&raw).unwrap().pauses[0].after_quote,
        "Ha + (Mai)."
    );
    raw["pauses"][0]["after_quote"] = json!("Ha.*Mai");
    assert_eq!(context.validate_wire(&raw).unwrap_err().code, "evidence");
}

#[test]
fn repairs_single_unambiguous_quote_boundary() {
    let source = "She paused. “Hello!” Then she left.";
    let chunk = &plan(source, &[]).unwrap()[0];
    let ids = identities();
    let context = AnalysisContext {
        chunk,
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: None,
        mode: AnalysisMode::Metadata,
    };
    let raw = json!({"pov_type":"third_person","pov_character_id":null,"temp_entities":[],"segments":[
        {"first":1,"last":2,"type":"narration","speaker_id":"n","pov_type":"third_person","pov_character_id":null},
        {"first":2,"last":2,"type":"dialogue","speaker_id":"f","pov_type":"third_person","pov_character_id":null},
        {"first":3,"last":3,"type":"narration","speaker_id":"n","pov_type":"third_person","pov_character_id":null}
    ]});
    let normalized = context.validate_wire(&raw).unwrap();
    assert_eq!(
        normalized
            .segments
            .iter()
            .map(|row| (row.first, row.last))
            .collect::<Vec<_>>(),
        [(1, 1), (2, 2), (3, 3)]
    );
}

#[test]
fn translation_validates_exhaustive_ids_and_keeps_metadata_immutable() {
    let source = "First line. Second line. Third line.";
    let chunk = &plan(source, &[]).unwrap()[0];
    let ids = identities();
    let context = AnalysisContext {
        chunk,
        source,
        identities: &ids,
        prior_temps: &BTreeMap::new(),
        chapter_pov: None,
        mode: AnalysisMode::Metadata,
    };
    let raw = json!({"pov_type":"third_person","pov_character_id":null,"temp_entities":[],"segments":[
        {"first":1,"last":2,"type":"narration","speaker_id":"n","pov_type":"third_person","pov_character_id":null},
        {"first":3,"last":3,"type":"dialogue","speaker_id":"f","pov_type":"third_person","pov_character_id":null}
    ]});
    let metadata = context.validate_wire(&raw).unwrap();
    let reply = json!({"translations":[{"id":1,"text":"本当。"},{"id":2,"text_vi":"次。"},{"id":3,"text_vi":"Hello!"}], "invalid":false});
    let translated = attach_translation(&reply, &metadata).unwrap();
    assert_eq!(
        translated.segments[0].text_vi.as_deref(),
        Some("本当。次。")
    );
    assert_eq!(
        translated.segments[0].source_range(chunk),
        metadata.segments[0].source_range(chunk)
    );
    assert_eq!(metadata.segments[0].text_vi, None);
    let ranges = [(1, 2), (3, 3)];
    for malformed in [
        json!({"translations":[{"id":1,"text_vi":" "},{"id":2,"text_vi":"x"}]}),
        json!({"translations":[{"id":2,"text_vi":"x"},{"id":2,"text_vi":"y"}]}),
        json!({"translations":[{"id":1,"text":"x","text_vi":"x"},{"id":2,"text_vi":"y"}]}),
        json!({"translations":[{"id":1,"text_vi":"x"},{"id":2,"text_vi":"y"}],"invalid":true}),
    ] {
        assert!(validate_translation(&malformed, &ranges).is_err());
    }
}

#[test]
fn batch_payload_matches_clone_and_extend_in_wire_order() {
    let passages = ["Left. ", "One. ", "Two. ", "Right."].map(|text| Passage {
        text,
        segment_type: SegmentType::Narration,
    });
    let number: Value = serde_json::from_str("123456789012345678901234567890.0123").unwrap();
    let segments = json!([
        {"first":1},
        {"id":9,"first":4,"custom":number,"last":5},
        {"first":6,"speaker_id":"n"},
        {"first":7}
    ]);
    for base in [
        json!({"chapter":"A", "protected_boundaries":[1,6], "segments":segments}),
        json!({
            "sentences":[{"id":9,"text":"old"}], "registry":[], "previous_context":"old",
            "protected_boundaries":[1,6], "segments":segments, "chapter_context":{"facts":[]}
        }),
        json!({
            "following_context":["old"], "segments":segments, "custom":{"weight":number},
            "preceding_translations":null, "protected_boundaries":[1,6], "registry":[],
            "sentences":[], "previous_context":"old", "target_locale":"vi-VN"
        }),
    ] {
        let base = base.as_object().unwrap();
        let mut expected = base.clone();
        expected.extend([
            (
                "sentences".into(),
                json!([{"id":1,"text":"One. "},{"id":2,"text":"Two. "}]),
            ),
            (
                "segments".into(),
                json!([
                    {"id":1,"first":1,"custom":number,"last":1},
                    {"first":2,"speaker_id":"n","id":2,"last":2}
                ]),
            ),
            ("protected_boundaries".into(), json!([2])),
            ("previous_context".into(), json!("Left. ")),
            ("preceding_translations".into(), json!(["Sửa tay."])),
            ("following_context".into(), json!(["Right."])),
        ]);
        let actual = batch_payload(base, &passages, 1..3, &["Sửa tay.".into()]).unwrap();
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            serde_json::to_vec(&expected).unwrap(),
        );
    }
}

#[test]
fn batches_keep_whole_passages_with_context_and_detect_sustained_offset() {
    let source = (0..73)
        .map(|i| {
            if i == 0 {
                "🪻".repeat(2500)
            } else {
                "a".into()
            }
        })
        .collect::<Vec<_>>();
    let passages = source
        .iter()
        .map(|text| Passage {
            text,
            segment_type: SegmentType::Narration,
        })
        .collect::<Vec<_>>();
    let batches = plan_batches(&passages);
    assert_eq!(batches, [0..1, 1..41, 41..73]);
    let base = json!({"segments": (1..=73).map(|id| json!({"first":id,"last":id,"type":"narration","speaker_id":"n"})).collect::<Vec<_>>(),
        "protected_boundaries":[2], "registry":[], "chapter_context":{"source_excerpts":[]}});
    let batch = batch_payload(
        base.as_object().unwrap(),
        &passages,
        1..3,
        &["old answer".into()],
    )
    .unwrap();
    assert_eq!(
        batch["previous_context"].as_str().unwrap().chars().count(),
        2400
    );
    assert_eq!(batch["protected_boundaries"], json!([1]));
    let (_, wire) = prepare_prompt(TRANSLATION, "Translate.", &batch);
    assert_eq!(wire["segments"][0]["id"], 1);
    assert_eq!(wire["segments"][0]["text"], "a");
    let reply = json!({"translations":[{"id":1,"text_vi":"one"},{"id":2,"text_vi":"two"}]});
    assert_eq!(
        validate_batch(&reply, &passages[1..3]).unwrap(),
        ["one", "two"]
    );
    let source = (0..13)
        .map(|i| "word".repeat(if i % 2 == 0 { 2 } else { 40 }))
        .collect::<Vec<_>>();
    let passages = source
        .iter()
        .map(|text| Passage {
            text,
            segment_type: SegmentType::Dialogue,
        })
        .collect::<Vec<_>>();
    let wrong = source
        .iter()
        .cycle()
        .skip(1)
        .take(source.len())
        .cloned()
        .collect::<Vec<_>>();
    assert!(check_alignment(&passages, &source).is_ok());
    assert_eq!(
        check_alignment(&passages, &wrong).unwrap_err().code,
        "translation"
    );
}

fn temp(id: &str, description: &str) -> TempEntity {
    TempEntity {
        temp_id: id.into(),
        description: description.into(),
        sample_context: description.into(),
        gender: Gender::Female,
        canonical_name: String::new(),
    }
}

#[test]
fn reconciliation_distinguishes_repeated_labels_from_multiple_owners() {
    let mut a = person("char_a", "Sudō");
    a.aliases = vec!["SUDOU".into(), "Straße".into()];
    let ids = IdentityMap::new([a, person("char_b", "Lan"), person("char_c", "Strasse")]).unwrap();
    let temps = BTreeMap::from([
        ("TEMP_a".into(), temp("TEMP_a", "Sudou")),
        ("TEMP_b".into(), temp("TEMP_b", "Visitor")),
    ]);
    let source = "Visitor Sudou Sudō Lan STRASSE.";
    let context = ReconcileContext {
        source,
        identities: &ids,
        temps: &temps,
        verified_short_names: &BTreeMap::new(),
    };
    let mut raw = json!({"mappings":[
        {"temp_id":"TEMP_a","action":"fallback","speaker_id":"f","canonical_name":null,"gender":"unknown","aliases":[],"evidence":[]},
        {"temp_id":"TEMP_b","action":"promote","speaker_id":null,"canonical_name":"Sudou","gender":"unknown","aliases":[],"evidence":[{"quote":source}]}
    ]});
    let checked = context.validate_wire(&raw).unwrap();
    assert!(
        checked
            .mappings
            .iter()
            .all(|row| row.action == Action::Merge && row.speaker_id.as_deref() == Some("char_a"))
    );
    let mut saved = json!(checked);
    saved["mappings"][0]["action"] = json!("fallback");
    saved["mappings"][0]["speaker_id"] = json!(EXTRA_FEMALE);
    saved["mappings"][0]["review"] = json!("Keep for review");
    let receipt = context.validate_receipt(&saved).unwrap();
    assert_eq!(json!(receipt), saved);
    for alias in ["Lan", "STRASSE"] {
        raw["mappings"][1]["aliases"] = json!([alias]);
        let error = context.validate_wire(&raw).unwrap_err();
        assert_eq!(error.path.as_deref(), Some("/mappings/1"));
        assert_eq!(
            error.message,
            "Labels point to multiple registered characters"
        );
    }
}

#[test]
fn reconciliation_requires_verbatim_merge_evidence_and_handles_fallback() {
    let source = "The visitor waited. Lan arrived. A second visitor left. The visitor, Lan, spoke. The students shouted.";
    let ids = identities();
    let temps = BTreeMap::from([
        ("TEMP_a".into(), temp("TEMP_a", "The visitor")),
        ("TEMP_group".into(), temp("TEMP_group", "The students")),
    ]);
    let context = ReconcileContext {
        source,
        identities: &ids,
        temps: &temps,
        verified_short_names: &BTreeMap::new(),
    };
    let mut raw = json!({"mappings":[
        {"temp_id":"TEMP_a","action":"merge","speaker_id":"c2","canonical_name":null,"gender":"unknown","aliases":[],"evidence":[{"quote":"Lan arrived."}]},
        {"temp_id":"TEMP_group","action":"fallback","speaker_id":"f","canonical_name":null,"gender":"unknown","aliases":[],"evidence":[]}
    ]});
    let checked = context.validate_wire(&raw).unwrap();
    assert_eq!(checked.mappings[0].action, Action::Fallback);
    assert_eq!(
        checked.mappings[0].speaker_id.as_deref(),
        Some(EXTRA_FEMALE)
    );
    assert!(checked.mappings[0].review.is_some());
    assert_eq!(checked.mappings[1].speaker_id.as_deref(), Some(CROWD));
    assert_eq!(context.validate_receipt(&json!(checked)).unwrap(), checked);
    raw["mappings"][0]["evidence"][0]["quote"] = json!("The visitor, Lan, spoke.");
    assert_eq!(
        context.validate_wire(&raw).unwrap().mappings[0]
            .speaker_id
            .as_deref(),
        Some("char_z")
    );
    raw["mappings"][0]["evidence"][0]["quote"] = json!("The   visitor, Lan, spoke.\n\n");
    let corrected = context.validate_wire(&raw).unwrap();
    assert_eq!(
        corrected.mappings[0].evidence[0].quote,
        "The visitor, Lan, spoke."
    );
    assert_eq!(corrected.mappings[0].speaker_id.as_deref(), Some("char_z"));
    raw["mappings"][0]["evidence"][0]["quote"] = json!("Invented evidence.");
    assert_eq!(context.validate_wire(&raw).unwrap_err().code, "evidence");
    let row = serde_json::from_value::<reader_script::analysis::Segment>(json!({
        "first":1,"last":1,"type":"narration","speaker_id":"TEMP_a","emotion":"neutral",
        "pov_type":"first_person","pov_character_id":"TEMP_a","addressee_kind":"character","addressee_id":"TEMP_group"
    })).unwrap();
    let resolved = BTreeMap::from([
        ("TEMP_a".into(), EXTRA_FEMALE.into()),
        ("TEMP_group".into(), CROWD.into()),
    ]);
    let (row, review) = remap_segment(&row, &resolved, &ids).unwrap();
    assert_eq!(row.speaker_id, NARRATOR);
    assert_eq!(row.pov_character_id, None);
    assert_eq!(row.addressee_kind, ListenerKind::Group);
    assert!(review.unresolved_temp);
    assert_eq!(name_key("  Sudo\u{304}\t Straße "), "sudou strasse");
    assert!(is_group("The nearby guards！"));
    assert_eq!(json!(row)["pov_character_id"], Value::Null);
}
