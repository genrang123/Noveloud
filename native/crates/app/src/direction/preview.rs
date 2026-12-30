//! Read-only draft & role audio preview planning plus Production cast-table assignment.
use super::super::*;
use anyhow::{Context, ensure};
use reader_storage::editing::{Direction, DirectionDraft};
use slint::Model;

/// Map an unsaved `DirectionDraft` onto an in-memory synthesis override without touching SQLite.
pub fn direction_override(
    d: &Direction,
    draft: &DirectionDraft,
    span_id: i64,
    migrated: bool,
) -> Result<jobs::DirectionOverride> {
    let (role, voice_role, emotion) = if d.dialogue() {
        let (role, voice_role) = match draft.speaker.as_str() {
            "SYS_CROWD" => (
                "crowd".to_owned(),
                if migrated {
                    "SYS_CROWD".to_owned()
                } else {
                    String::new()
                },
            ),
            "SYS_EXTRA_MALE" => ("extra_male".to_owned(), draft.speaker.clone()),
            "SYS_EXTRA_FEMALE" => ("extra_female".to_owned(), draft.speaker.clone()),
            id => {
                let person = d
                    .people()
                    .iter()
                    .find(|p| p.id == id)
                    .context("Unknown character")?;
                ("character".to_owned(), person.voice_role.clone())
            }
        };
        (role, voice_role, draft.emotion.clone())
    } else {
        let voice_role = if draft.speaker == "SYS_NARRATOR" {
            String::new()
        } else {
            d.people()
                .iter()
                .find(|p| p.id == draft.speaker)
                .context("Unknown character")?
                .voice_role
                .clone()
        };
        ("narrator".to_owned(), voice_role, String::new())
    };
    let mut pauses = draft.interior.clone();
    pauses.sort_by_key(|(offset, _)| *offset);
    let end = d.text.trim_end().chars().count();
    if !draft.pause.is_empty() && end > 0 && pauses.last().is_none_or(|(last, _)| *last < end) {
        pauses.push((end, draft.pause.clone()));
    }
    Ok(jobs::DirectionOverride {
        span_id,
        text: d.text.clone(),
        dialogue: d.dialogue(),
        role,
        voice_role,
        emotion,
        pauses,
    })
}

pub fn preview_direction(
    ui: &Studio,
    book: Arc<Book>,
    chapter: usize,
    edition: usize,
    span_id: i64,
    d: &Direction,
    engine: String,
) -> Result<jobs::DraftPreview> {
    ensure!(!engine.is_empty(), "Select an engine");
    let draft = super::draft(ui, d)?;
    let target =
        jobs::PreviewTarget::Direction(direction_override(d, &draft, span_id, book.migrated())?);
    let cuda = ui.get_cuda() && matches!(engine.as_str(), "vieneu" | jobs::OMNI_LOCAL);
    Ok(jobs::DraftPreview {
        book,
        chapter,
        edition,
        target,
        engine,
        cuda,
        voice: ui.get_voice_id().trim().into(),
        roles: jobs::roles(&ui.get_casting())?,
        markup: ui.get_markup(),
        pause_ms: ui.get_pause_index().clamp(0, 4) as u32 * 250,
    })
}

pub fn preview_role(
    ui: &Studio,
    book: Arc<Book>,
    chapter: usize,
    edition: usize,
    action: &str,
    engine: String,
) -> Result<jobs::DraftPreview> {
    let role = action
        .strip_prefix("preview-role:")
        .filter(|s| !s.trim().is_empty())
        .context("Unknown role")?;
    ensure!(
        ui.get_speakers().iter().any(|speaker| speaker == role),
        "Unknown role"
    );
    ensure!(!engine.is_empty(), "Select an engine");
    let cuda = ui.get_cuda() && matches!(engine.as_str(), "vieneu" | jobs::OMNI_LOCAL);
    Ok(jobs::DraftPreview {
        book,
        chapter,
        edition,
        target: jobs::PreviewTarget::Role(role.to_owned()),
        engine,
        cuda,
        voice: ui.get_voice_id().trim().into(),
        roles: jobs::roles(&ui.get_casting())?,
        markup: ui.get_markup(),
        pause_ms: ui.get_pause_index().clamp(0, 4) as u32 * 250,
    })
}

/// Reuse `local::assign_role` for the Production casting table without affecting unrelated lines.
pub fn assign_role_action(ui: &Studio, action: &str) {
    if ui.get_busy()
        || ui.get_editing()
        || ui.get_panel() != 2
        || ui.get_lock_cast()
        || ui.get_voices().row_count() == 0
    {
        return;
    }
    let Some((raw_index, name)) = action
        .strip_prefix("assign-role:")
        .and_then(|rest| rest.split_once(':'))
    else {
        return;
    };
    let Ok(index) = raw_index.parse::<i32>() else {
        return;
    };
    if !ui.get_speakers().iter().any(|speaker| speaker == name) {
        return;
    }
    let voice = match index {
        0 => None,
        i if i > 0 => {
            let Some(id) = ui.get_voices().row_data((i - 1) as usize) else {
                return;
            };
            Some(id)
        }
        _ => return,
    };
    match local::assign_role(&ui.get_casting(), name, voice.as_deref()) {
        Ok(value) => {
            ui.set_casting(value.into());
            ui.set_cast_status(Default::default());
            ui.set_cast_error(false);
        }
        Err(_) => {
            ui.set_cast_status(tr(ui, "Phân vai không hợp lệ", "Invalid voice assignments"));
            ui.set_cast_error(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::{collections::BTreeMap, fs, io::Write, path::Path};

    fn fixture_book(root: &Path) -> Result<Book> {
        let folder = root.join("Books");
        fs::create_dir_all(&folder)?;
        let source = root.join("The Coastal Lighthouse.txt");
        fs::write(&source, "Light the beacon. The boat returned. We waited.")?;
        let project = reader_importer::import_book(&source, &folder, "en", "vi")?;
        let db = Connection::open(project.join("project.db"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES
                ('native_workspace','analysis-v1'),
                ('native_production',lower(hex(randomblob(32)))),
                ('native_cast_role:1','Nora');
            INSERT INTO characters(id,name,public_id,gender,traits) VALUES
                (1,'Nora Bennett','char_nora','female','Keeper'),
                (2,'Oliver','char_oliver','male','Sailor');
            INSERT INTO aliases VALUES
                ('Nora Bennett','nora bennett',1),
                ('Nora','nora',1),
                ('Oliver','oliver',2);
            INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion) VALUES
                (1,1,0,37,'character',1,'dialogue','char_nora','neutral'),
                (2,1,37,47,'narrator',NULL,'narration','SYS_NARRATOR','');
            UPDATE spans SET addressee_kind='character',addressee=2 WHERE id=1;
            INSERT INTO translations VALUES
                (1,'vi','Bật đèn. Thuyền về.','Thắp đèn 🌊 đi! Thuyền về rồi. ',0),
                (2,'vi','Chúng tôi đợi.',NULL,0);
            INSERT INTO chapter_povs VALUES(1,'third_person',NULL);
            INSERT INTO audio VALUES(1,'original','a',1),(1,'vi','b',1);",
        )?;
        drop(db);
        Ok(library(&folder)?.books.remove(0))
    }

    fn test_context(root: &Path) -> jobs::ContextJob {
        jobs::ContextJob {
            control: Arc::default(),
            tx: None,
            language: "en",
            workspace: root.to_owned(),
        }
    }

    #[test]
    fn draft_preview_plans_speaker_emotion_pauses_and_leaves_db_untouched() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let book = Arc::new(fixture_book(root)?);
        let db_path = book.project_root()?.join("project.db");
        let before = fs::read(&db_path)?;
        let ctx = test_context(root);
        let d = book.direction(root, 1, 1, "vi")?;
        let (rows, _) = book.read_parts(1, "vi")?;
        let break_offset = "Thắp đèn 🌊 đi!".chars().count();

        let mut draft = d.draft();
        draft.speaker = "char_oliver".into();
        draft.emotion = "angry".into();
        draft.interior = vec![(break_offset, "longer".into())];
        draft.pause = "shorter".into();

        let roles = BTreeMap::from([
            ("Nora".to_owned(), "v-nora".to_owned()),
            ("Oliver".to_owned(), "v-oliver".to_owned()),
        ]);
        let preview = jobs::DraftPreview {
            book: book.clone(),
            chapter: 0,
            edition: 0,
            target: jobs::PreviewTarget::Direction(direction_override(&d, &draft, 1, false)?),
            engine: "omnivoice".into(),
            cuda: false,
            voice: "v-default".into(),
            roles: roles.clone(),
            markup: false,
            pause_ms: 0,
        };
        let planned = preview.plan_rows(&rows, false, &ctx)?;
        assert_eq!(planned.len(), 2);
        assert_eq!(planned[0].text, "Thắp đèn 🌊 đi!");
        assert_eq!(planned[1].text, "Thuyền về rồi.");
        assert_eq!(planned[0].voice, "v-oliver");
        assert_eq!(planned[1].voice, "v-oliver");
        assert!(planned[0].dialogue && planned[1].dialogue);
        assert_eq!(planned[0].row_emotion, "angry");
        assert_eq!(planned[0].tag_emotion, None);
        assert_eq!(planned[0].gap_ms, 740);
        assert_eq!(planned[1].gap_ms, 360);

        // Production minimum pause applies over shorter draft pauses.
        let mut shorter = draft.clone();
        shorter.interior = vec![(break_offset, "shorter".into())];
        let mut min_preview = preview.clone();
        min_preview.target =
            jobs::PreviewTarget::Direction(direction_override(&d, &shorter, 1, false)?);
        min_preview.pause_ms = 500;
        let clamped = min_preview.plan_rows(&rows, false, &ctx)?;
        assert_eq!(clamped[0].gap_ms, 500);
        assert_eq!(clamped[1].gap_ms, 500);

        for id in ["SYS_EXTRA_FEMALE", "SYS_EXTRA_MALE"] {
            let mut extra = draft.clone();
            extra.speaker = id.into();
            let mut audition = preview.clone();
            audition.target =
                jobs::PreviewTarget::Direction(direction_override(&d, &extra, 1, false)?);
            assert!(audition.plan_rows(&rows, false, &ctx).is_err());
            audition.roles.insert(id.into(), "extra-voice".into());
            let spoken = audition.plan_rows(&rows, false, &ctx)?;
            assert!(!spoken.is_empty());
            assert!(spoken.iter().all(|part| part.voice == "extra-voice"));
        }

        // Renamed character still resolves through the immutable cast key ("Nora").
        let mut renamed = d.draft();
        renamed.speaker = "char_nora".into();
        let mut renamed_preview = preview.clone();
        renamed_preview.target =
            jobs::PreviewTarget::Direction(direction_override(&d, &renamed, 1, false)?);
        let nora_plan = renamed_preview.plan_rows(&rows, false, &ctx)?;
        assert_eq!(nora_plan[0].voice, "v-nora");

        // Single-voice mode falls back to default voice when role overrides are empty.
        let mut single = renamed_preview.clone();
        single.roles.clear();
        let single_plan = single.plan_rows(&rows, false, &ctx)?;
        assert_eq!(single_plan[0].voice, "v-default");

        // Explicit SML emotion and pause tags are honored when markup is enabled.
        let mut sml_override = direction_override(&d, &draft, 1, false)?;
        sml_override.text = "[emotion:sadness]Thắp đèn đi![/emotion][pause:1.5] Thuyền về.".into();
        let mut sml_preview = preview.clone();
        sml_preview.markup = true;
        sml_preview.target = jobs::PreviewTarget::Direction(sml_override);
        let sml_plan = sml_preview.plan_rows(&rows, false, &ctx)?;
        assert_eq!(sml_plan[0].tag_emotion, Some("sad"));
        assert_eq!(sml_plan[0].silence_ms, 1500);

        // Draft preview never mutates project.db, creates backups, or touches AI state.
        assert_eq!(fs::read(&db_path)?, before);
        assert!(!book.project_root()?.join(".native-backups").exists());
        assert!(!root.join("ai-trial").exists());
        Ok(())
    }

    #[test]
    fn draft_preview_enforces_locked_cast_and_role_preview_matches_cast_key() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let book = Arc::new(fixture_book(root)?);
        let db_path = book.project_root()?.join("project.db");
        let before = fs::read(&db_path)?;
        let ctx = test_context(root);

        let locked = local::Casting {
            voice: "v-base".into(),
            speakers: "Nora = v-nora".into(),
            locked: true,
        };
        local::save_cast(root, &book, 0, "espeak", &locked, None, false)?;

        let mismatched = jobs::DraftPreview {
            book: book.clone(),
            chapter: 0,
            edition: 0,
            target: jobs::PreviewTarget::Role("Nora".into()),
            engine: "espeak".into(),
            cuda: false,
            voice: "v-other".into(),
            roles: BTreeMap::from([("Nora".to_owned(), "v-nora".to_owned())]),
            markup: false,
            pause_ms: 0,
        };
        let err = mismatched.check_cast(&ctx).expect_err("locked cast guard");
        assert!(err.to_string().contains("locked cast"), "{err}");

        let matched = jobs::DraftPreview {
            voice: "v-base".into(),
            ..mismatched
        };
        matched.check_cast(&ctx)?;

        let (rows, _) = book.read_parts(1, "vi")?;
        let planned = matched.plan_rows(&rows, false, &ctx)?;
        assert_eq!(planned[0].voice, "v-nora");
        assert_eq!(planned[0].text, "Thắp đèn 🌊 đi!");

        let missing_role = jobs::DraftPreview {
            target: jobs::PreviewTarget::Role("Oliver".into()),
            ..matched
        };
        assert!(missing_role.plan_rows(&rows, false, &ctx).is_err());

        assert_eq!(fs::read(&db_path)?, before);
        assert_eq!(local::load_cast(root, &book, 0, "espeak")?, locked);
        Ok(())
    }

    #[test]
    fn silence_wav_and_quiet_edge_round_trip() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let silent = tmp.path().join("silent.wav");
        jobs::write_silence_wav(&silent, 350)?;
        assert_eq!(fs::metadata(&silent)?.len(), 44 + 350 * 24 * 2);
        assert_eq!(jobs::wav_quiet_edge_ms(&silent, 500, true)?, 350);
        assert_eq!(jobs::wav_quiet_edge_ms(&silent, 200, false)?, 200);

        // 100 ms leading silence + 100 ms audible tone + 150 ms trailing silence at 24 kHz.
        let shaped = tmp.path().join("shaped.wav");
        let rate = 24_000u32;
        let head_frames = 2_400usize;
        let tone_frames = 2_400usize;
        let tail_frames = 3_600usize;
        let total_frames = head_frames + tone_frames + tail_frames;
        let data_size = (total_frames * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        for _ in 0..head_frames {
            wav.extend_from_slice(&0i16.to_le_bytes());
        }
        for _ in 0..tone_frames {
            wav.extend_from_slice(&4000i16.to_le_bytes());
        }
        for _ in 0..tail_frames {
            wav.extend_from_slice(&0i16.to_le_bytes());
        }
        let mut f = fs::File::create(&shaped)?;
        f.write_all(&wav)?;
        f.flush()?;
        assert_eq!(jobs::wav_quiet_edge_ms(&shaped, 300, false)?, 100);
        assert_eq!(jobs::wav_quiet_edge_ms(&shaped, 300, true)?, 150);
        Ok(())
    }

    #[test]
    fn production_cast_table_assigns_preserves_edits_locks_and_advanced_options() -> Result<()> {
        use i_slint_core::accessibility::AccessibilityAction;
        i_slint_backend_testing::init_no_event_loop();
        let ui = Studio::new()?;
        connect_select(&ui);
        studio::connect_cast(&ui);
        let window = ui.window();
        window.set_size(slint::LogicalSize::new(960., 1200.));
        ui.set_en(true);
        ui.set_book_name("The Coastal Lighthouse".into());
        ui.set_chapter_name("Chapter 1".into());
        ui.set_editions(model(vec!["Tiếng Việt".into()]));
        ui.set_edition_index(0);
        ui.set_engines(model(vec!["vieneu".into(), "espeak".into()]));
        ui.set_engine_index(0);
        ui.set_voices(model(vec!["v1".into(), "v2".into()]));
        ui.set_speakers(model(vec!["Nora".into(), "Oliver".into()]));
        ui.set_speaker_labels(model(vec!["Nora Bennett".into(), "Oliver".into()]));
        ui.set_casting("  OtherChapter = v1  \nNora = v1".into());
        ui.set_reuse(false);
        ui.set_format_index(0);
        ui.set_panel(2);

        let ops = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let sink = ops.clone();
        let weak = ui.as_weak();
        ui.on_operation(move |op| {
            let s = op.to_string();
            sink.borrow_mut().push(s.clone());
            if s.starts_with("assign-role:")
                && let Some(ui) = weak.upgrade()
            {
                assign_role_action(&ui, &s);
            }
        });
        ui.show()?;
        let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
        tick();

        // Assign through the Production API path preserves unrelated lines and formatting.
        assign_role_action(&ui, "assign-role:2:Oliver");
        assert_eq!(
            ui.get_casting(),
            "  OtherChapter = v1  \nNora = v1\nOliver = v2"
        );
        assign_role_action(&ui, "assign-role:0:Nora");
        assert_eq!(ui.get_casting(), "  OtherChapter = v1  \nOliver = v2");

        // Locked cast refuses mutations.
        ui.set_lock_cast(true);
        assign_role_action(&ui, "assign-role:1:Nora");
        assert_eq!(ui.get_casting(), "  OtherChapter = v1  \nOliver = v2");
        ui.set_lock_cast(false);

        // Invalid cast draft is never overwritten and flags cast_error.
        ui.set_casting("broken".into());
        assign_role_action(&ui, "assign-role:1:Nora");
        assert_eq!(ui.get_casting(), "broken");
        assert!(ui.get_cast_error());

        // Role preview button uses immutable cast key even for a renamed character.
        ui.set_casting("Nora = v1".into());
        ui.set_cast_error(false);
        tick();
        crate::tests::info_button(window, "Preview · Nora Bennett")
            .accessible_action(&AccessibilityAction::Default);
        tick();
        assert_eq!(
            ops.borrow().last().map(String::as_str),
            Some("preview-role:Nora")
        );

        // Single-voice button clears overrides while unlocked.
        crate::tests::info_button(window, "Single voice")
            .accessible_action(&AccessibilityAction::Default);
        tick();
        assert!(ui.get_casting().is_empty());

        // Collapsing Advanced options preserves GPU, minimum pause, stereo and markup.
        crate::tests::info_button(window, "Advanced options")
            .accessible_action(&AccessibilityAction::Default);
        tick();
        ui.set_cuda(true);
        ui.set_pause_index(2);
        ui.set_stereo(true);
        ui.set_markup(true);
        tick();
        crate::tests::info_button(window, "Advanced options")
            .accessible_action(&AccessibilityAction::Default);
        tick();
        assert!(ui.get_cuda());
        assert_eq!(ui.get_pause_index(), 2);
        assert!(ui.get_stereo());
        assert!(ui.get_markup());

        ui.hide()?;
        Ok(())
    }

    #[test]
    fn direction_editor_populates_profiles_and_dispatches_draft_preview() -> Result<()> {
        use i_slint_core::accessibility::AccessibilityAction;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let book = fixture_book(root)?;
        let d = book.direction(root, 1, 1, "vi")?;

        i_slint_backend_testing::init_no_event_loop();
        let ui = Studio::new()?;
        studio::connect_cast(&ui);
        let window = ui.window();
        window.set_size(slint::LogicalSize::new(1060., 680.));
        ui.set_en(true);
        ui.set_chapter_name("Chapter 1".into());
        ui.set_engines(model(vec!["espeak".into()]));
        ui.set_casting("Nora = v-nora\nOliver = v-oliver".into());
        ui.set_direction_index(0);
        crate::direction::show(&ui, &d);
        ui.set_panel(6);

        assert_eq!(ui.get_profiles().row_count(), 2);
        assert_eq!(ui.get_profiles().row_data(0).unwrap().name, "Nora Bennett");
        assert_eq!(ui.get_profiles().row_data(0).unwrap().role, "Nora");
        assert_eq!(ui.get_profiles().row_data(0).unwrap().passages, 1);
        assert_eq!(ui.get_profiles().row_data(0).unwrap().chapter_count, 1);
        assert!(!ui.get_profile_dirty());

        let ops = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let sink = ops.clone();
        ui.on_operation(move |op| sink.borrow_mut().push(op.to_string()));
        ui.show()?;
        let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
        tick();

        crate::tests::info_button(window, "Preview")
            .accessible_action(&AccessibilityAction::Default);
        tick();
        assert_eq!(
            ops.borrow().last().map(String::as_str),
            Some("preview-direction")
        );

        let mut draft = ui.get_direction();
        draft.emotion = 3;
        ui.set_direction(draft);
        tick();
        assert!(ui.get_profile_dirty());

        crate::tests::info_button(window, "Preview draft")
            .accessible_action(&AccessibilityAction::Default);
        tick();
        assert_eq!(
            ops.borrow().last().map(String::as_str),
            Some("preview-direction")
        );
        assert!(ui.get_profile_dirty());

        crate::direction::close(&ui);
        assert_eq!(ui.get_profiles().row_count(), 0);
        ui.hide()?;
        Ok(())
    }
}
