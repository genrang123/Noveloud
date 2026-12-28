use super::*;
use anyhow::Result;
use reader_pipeline::StartMode;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
mod series;

pub(super) fn respond(listener: &TcpListener, response: Option<Value>) -> Result<()> {
    let (socket, _) = read_call(listener)?;
    answer(socket, response)
}
fn read_call(listener: &TcpListener) -> Result<(std::net::TcpStream, Value)> {
    let (socket, _) = listener.accept()?;
    // On Windows the second connection inherits the nonblocking accept mode.
    // Read its whole HTTP request even when the body arrives after the headers.
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(&socket);
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line)?, 0);
        if line == "\r\n" {
            break;
        }
        let line = line.to_ascii_lowercase();
        assert!(!line.starts_with("authorization:"));
        if let Some(raw) = line.strip_prefix("content-length:") {
            length = raw.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body: Value = serde_json::from_slice(&body)?;
    assert!(!body.to_string().contains("PRIVATE_EDIT"));
    assert_eq!(body["max_tokens"], 131072);
    Ok((socket, body))
}
fn answer(mut socket: std::net::TcpStream, response: Option<Value>) -> Result<()> {
    let Some(response) = response else {
        return Ok(());
    };
    let wire=json!({"choices":[{"message":{"content":response.to_string()},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":30}}).to_string();
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        wire.len(),
        wire
    )?;

    Ok(())
}

#[test]
fn ai_resends_share_one_job_budget_and_obey_pause_and_cancel() {
    use std::sync::atomic::Ordering::{Acquire, Release};
    assert!(!jobs::Control::default().reserve_ai_resend());
    assert!(!jobs::Control::for_job(false).reserve_ai_resend());
    let control = Arc::new(jobs::Control::for_job(true));
    let clients: Vec<_> = (0..12)
        .map(|_| {
            let control = control.clone();
            thread::spawn(move || control.reserve_ai_resend())
        })
        .collect();
    let approved = clients
        .into_iter()
        .map(|t| t.join().unwrap())
        .filter(|&v| v)
        .count();
    assert_eq!(approved, 3);
    assert!(!control.can_resend_ai());

    let next = Arc::new(jobs::Control::for_job(true));
    assert!(next.reserve_ai_resend());
    next.pause.store(true, Release);
    let worker = next.clone();
    let waiting = thread::spawn(move || worker.wait_for_ai_retry());
    let start = std::time::Instant::now();
    while !next.waiting.load(Acquire) {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
    }
    next.cancel.store(true, Release);
    assert!(!waiting.join().unwrap());
    assert!(!next.reserve_ai_resend());
}

#[test]
fn interrupted_new_book_requires_exact_confirmation_and_preserves_source() -> Result<()> {
    use reader_pipeline::{Phase, PipelineError, Retry};
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let root = tempfile::tempdir()?;
    let source = root.path().join("tệp thử.txt");
    std::fs::write(
        &source,
        "Chapter 1
Mira Straße, also called Mira or Miri, saw a light.

Chapter 2
A boat arrived.",
    )?;
    let file = analysis::Prepared::open(&source, root.path())?;
    std::fs::write(&source, "Replacement text must stay local.")?;
    let job = jobs::ContextJob {
        language: "en",
        workspace: root.path().into(),
        tx: None,
        control: Arc::default(),
    };
    let options = analysis::Options {
        endpoint,
        model: "local-fixture".into(),
        target: "en",
        analysis_only: false,
        send_address: false,
        parallel: false,
        source_language: "en",
        credential: false,
        schema: false,
        streaming: false,
    };
    let server = thread::spawn(move || -> Result<()> {
        respond(
            &listener,
            Some(
                json!({"new_or_updated_characters":[{"id":"char_mira","canonical_name":"Mira Straße","aliases":["Mira","Miri"],"gender":"female","traits":"","evidence":[{"chapter":1,"quote":"Mira Straße, also called Mira or Miri"}]}],"chapter_povs":[{"chapter":1,"pov_type":"third_person","pov_character_id":null},{"chapter":2,"pov_type":"first_person","pov_character_id":"char_mira"}]}),
            ),
        )?;
        for id in 1..=2 {
            if id == 2 {
                respond(&listener, None)?;
            }
            respond(
                &listener,
                Some(
                    json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],"temp_entities":[]}),
                ),
            )?;
        }
        Ok(())
    });
    let run = |retry| options.run(&job, retry, Some(&file), StartMode::Continue, None);
    let error = run(None).err().unwrap();
    assert!(
        matches!(
            error.downcast_ref::<PipelineError>(),
            Some(PipelineError::Request {
                phase: Phase::Analysis,
                source: reader_ai::AiError::Uncertain(_)
            })
        ),
        "{error:#}"
    );
    assert!(!root.path().join("Books").exists());
    assert!(
        options
            .run(&job, None, Some(&file), StartMode::All, None)
            .is_err()
    );
    let error = run(None).err().unwrap();
    let Some(PipelineError::Request {
        phase,
        source: reader_ai::AiError::NeedsConfirmation(attempt),
    }) = error.downcast_ref()
    else {
        panic!("{error:#}")
    };
    let jobs::Outcome::Analyzed(project, meter) = run(Some(Retry::Resend {
        phase: *phase,
        attempt: *attempt,
    }))?
    else {
        panic!()
    };
    server.join().unwrap()?;
    assert!(meter.contains("2 reused"));
    let db = rusqlite::Connection::open_with_flags(
        project.join("project.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let names = db
        .prepare("SELECT folded FROM aliases ORDER BY folded")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(names, ["mira", "mira strasse", "miri"]);
    assert_eq!(
        db.query_row("SELECT count(*) FROM characters", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    assert_eq!(db.query_row("SELECT count(*) FROM chapter_povs p JOIN characters c ON p.pov_character_id=c.public_id WHERE p.chapter=2 AND p.pov_type='first_person' AND c.name='Mira Straße'",[],|r|r.get::<_,i64>(0))?,1);
    drop(db);
    let log = analysis::usage(root.path())?;
    assert_eq!(log.len(), 4);
    assert!(
        log.iter().any(|s| s.contains("Sent · HTTP 200")
            && s.contains("First token")
            && s.contains(" ms"))
    );
    assert!(
        analysis::usage_localized(root.path(), false)?
            .iter()
            .any(|s| s.contains("Đã gửi · HTTP 200"))
    );
    let totals = analysis::productions(root.path(), true)?;
    assert_eq!(totals.len(), 1);
    assert!(totals[0].contains("4 attempts · 1 uncertain · 0 errors · 1 missing"));
    assert!(totals[0].contains("In 300+  Out 90+  Cache —  Reasoning —"));
    assert_eq!(
        log.iter().filter(|row| row.contains("uncertain")).count(),
        1
    );
    let book = library(&root.path().join("Books"))?.books.remove(0);
    assert_eq!(book.chapters.len(), 2);
    let directory = book.directory(root.path())?;
    assert!(directory.editable());
    assert_eq!(directory.people()[0].aliases, ["Mira", "Miri"]);
    let (_, backup) = directory.save(
        root.path(),
        0,
        reader_storage::editing::ProfileDraft {
            name: "Mira Đỗ".into(),
            aliases: "Mira\nMiri".into(),
            gender: "female".into(),
            traits: "Keeps watch".into(),
        },
    )?;
    assert!(backup.unwrap().is_file());
    let updated = book.directory(root.path())?;
    assert_eq!(updated.people()[0].aliases, ["Mira", "Mira Straße", "Miri"]);
    assert_eq!(updated.people()[0].voice_role, "Mira Straße");
    assert_eq!(analysis::usage(root.path())?, log);
    let db = rusqlite::Connection::open_with_flags(
        project.join("project.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    assert_eq!(db.query_row("SELECT c.name FROM chapter_povs p JOIN characters c ON p.pov_character_id=c.public_id WHERE p.chapter=2 AND p.pov_type='first_person' AND c.public_id=?",[&directory.people()[0].id],|r|r.get::<_,String>(0))?,"Mira Đỗ");
    drop(db);
    assert!(
        book.read(book.chapters[1].id, "original")?
            .rows
            .iter()
            .any(|r| r.source.contains("boat arrived"))
    );
    assert_eq!(
        std::fs::read_to_string(source)?,
        "Replacement text must stay local."
    );
    Ok(())
}

#[test]
fn production_totals_span_the_entire_run_even_if_only_100_attempts_are_visible() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("ai-trial");
    std::fs::create_dir(&dir)?;
    let db = rusqlite::Connection::open(dir.join("checkpoint.sqlite3"))?;
    db.execute_batch("CREATE TABLE ai_attempts(id INTEGER PRIMARY KEY,book,language,run,state,usage,created_utc,chapter,name);
    WITH RECURSIVE nums(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM nums WHERE i<101)
    INSERT INTO ai_attempts SELECT i,'book-a','vi','import-1','done','{\"input\":10,\"output\":4,\"cached\":6,\"reasoning\":2}',CURRENT_TIMESTAMP,1,'translation' FROM nums;
    INSERT INTO ai_attempts VALUES(102,'book-b','vi','import-1','http_error','{}',CURRENT_TIMESTAMP,1,'translation'),(103,'book-a','ja','import-1','uncertain','{}',CURRENT_TIMESTAMP,1,'translation');")?;
    drop(db);
    assert_eq!(analysis::usage(root.path())?.len(), 100);
    assert!(
        analysis::usage(root.path())?
            .iter()
            .all(|s| s.contains("Send unknown · HTTP —") && s.contains("Total —"))
    );
    let groups = analysis::productions(root.path(), true)?;
    assert_eq!(groups.len(), 3);
    assert!(groups[0].contains("1 uncertain") && groups[0].contains("In —"));
    assert!(groups[1].contains("1 errors"));
    assert!(
        groups[2].contains("101 attempts")
            && groups[2].contains("In 1010  Out 404  Cache 606  Reasoning 202")
    );
    Ok(())
}

#[test]
fn explicit_reruns_inherit_only_completed_upstream_receipts() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let root = tempfile::tempdir()?;
    let job = jobs::ContextJob {
        language: "en",
        workspace: root.path().into(),
        tx: None,
        control: Arc::default(),
    };
    let options = analysis::Options {
        endpoint,
        model: "local-fixture".into(),
        target: "vi",
        source_language: "en",
        credential: false,
        schema: false,
        streaming: false,
        analysis_only: false,
        send_address: false,
        parallel: false,
    };
    let run = |mode| options.run(&job, None, None, mode, None);
    assert!(run(StartMode::All).is_err());
    let server = thread::spawn(move || -> Result<()> {
        for (index, count) in [3, 1, 2, 3].into_iter().enumerate() {
            let replies = [
                json!({"new_or_updated_characters":[],"chapter_povs":[{"chapter":1,"pov_type":"third_person","pov_character_id":null}]}),
                json!({"segments":(1..=3).map(|id|json!({"first":id,"last":id,"type":"narration","speaker_id":"n"})).collect::<Vec<_>>(),"temp_entities":[]}),
                json!({"translations":(1..=3).map(|id|json!({"id":id,"text_vi":format!("Bản {index} câu {id}.")})).collect::<Vec<_>>()}),
            ];
            for result in replies.into_iter().skip(3 - count) {
                respond(&listener, Some(result))?;
            }
        }
        Ok(())
    });
    let analysis = analysis::Options {
        analysis_only: true,
        ..options.clone()
    };
    assert!(matches!(
        analysis.run(&job, None, None, StartMode::Continue, None)?,
        jobs::Outcome::Inspection(_)
    ));
    assert_eq!(analysis::usage(root.path())?.len(), 2);
    assert!(!root.path().join("Books").exists());
    let mut prior = None;
    let mut previous = None;
    for (mode, reused) in [
        (StartMode::Continue, 2),
        (StartMode::Translate, 2),
        (StartMode::Analyze, 1),
        (StartMode::All, 0),
    ] {
        let jobs::Outcome::Analyzed(path, summary) =
            options.produce(&job, None, None, mode, previous.as_ref(), previous.as_ref())?
        else {
            panic!()
        };
        assert!(summary.contains(&format!("{reused} reused")));
        assert!(summary.contains(&format!("{} in /", (3 - reused) * 100)));
        if let Some((old, digest)) = &prior {
            assert_eq!(&std::fs::read(old)?, digest);
            assert!(summary.contains("Copied 1 manual"));
            let next = library(path.parent().unwrap())?
                .books
                .into_iter()
                .find(|b| b.belongs_to(&path))
                .unwrap();
            let rows = next.read(next.chapters[0].id, "vi")?.rows;
            assert!(rows[1].edited && !rows[0].edited && !rows[2].edited);
            assert_eq!(rows[1].translation.as_deref(), Some("PRIVATE_EDIT 🌊"));
            assert_eq!(
                rows[1].pauses,
                [(7, "shorter".into()), (14, "longer".into())]
            );
            let expected = format!("Bản {} câu 2.", 3 - reused);
            assert_eq!(
                rows[1].edit.as_ref().unwrap().generated(),
                Some(expected.as_str())
            );
        } else {
            let book = library(path.parent().unwrap())?.books.pop().unwrap();
            let writer = Demo::native_writer(root.path(), &book, "vi")?;
            let rows = book.read(book.chapters[0].id, "vi")?.rows;
            let (tx, rx) = std::sync::mpsc::channel();
            writer.submit(
                rows[1].edit.clone().unwrap(),
                Change::Save("PRIVATE_EDIT 🌊".into()),
                move |r| tx.send(r).unwrap(),
            );
            rx.recv_timeout(Duration::from_secs(5))??;
            let line =
                book.direction(root.path(), book.chapters[0].id, rows[1].id.unwrap(), "vi")?;
            let mut draft = line.draft();
            draft.interior = vec![(7, "shorter".into())];
            draft.pause = "longer".into();
            line.save(root.path(), draft)?;
            previous = Some(book);
            let first = path.join("project.db");
            prior = Some((first.clone(), std::fs::read(first)?));
        }
    }
    server.join().unwrap()?;
    let jobs::Outcome::Analyzed(clean, meter) = run(StartMode::Continue)? else {
        panic!()
    };
    assert!(meter.contains("3 reused"));
    let clean = library(clean.parent().unwrap())?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&clean))
        .unwrap();
    let clean_row = &clean.read(1, "vi")?.rows[1];
    assert!(!clean_row.edited && clean_row.pauses.is_empty());
    assert_eq!(analysis::usage(root.path())?.len(), 9);
    let totals = analysis::productions(root.path(), true)?;
    assert_eq!(totals.len(), 4);
    for (line, n) in totals.iter().zip([3, 2, 1, 3]) {
        assert!(line.contains(&format!("{n} attempts")));
        assert!(line.contains(&format!("In {}  Out {}", 100 * n, 30 * n)));
    }
    let ids = totals
        .iter()
        .map(|s| s.split_whitespace().next().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 4);
    // A lost inherited receipt must stop before any connection attempt.
    rusqlite::Connection::open(root.path().join("ai-trial/checkpoint.sqlite3"))?
        .execute("DELETE FROM ai_attempts WHERE name='pipeline/prescan'", [])?;
    let error = run(StartMode::Translate).err().unwrap();
    assert!(
        format!("{error:#}").contains("inherited receipt missing"),
        "{error:#}"
    );
    assert_eq!(analysis::usage(root.path())?.len(), 7);
    Ok(())
}

#[test]
fn offline_trial_reopens_a_translated_project_without_resending() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        for response in [
            json!({"new_or_updated_characters":[],"chapter_povs":[{"chapter":1,"pov_type":"third_person","pov_character_id":null}]}),
            json!({"segments":(1..=3).map(|id|json!({"first":id,"last":id,"type":"narration","speaker_id":"n"})).collect::<Vec<_>>(),"temp_entities":[]}),
            json!({"translations":[{"id":1,"text_vi":"Bến đò yên ắng khi đêm xuống."},{"id":2,"text_vi":"Mira thắp đèn rồi mang xuống mép nước."},{"id":3,"text_vi":"Một ánh đèn khác lóe lên bên kia vịnh."}]}),
        ] {
            respond(&listener, Some(response))?;
        }
        Ok(())
    });
    let root = tempfile::tempdir()?;
    let job = jobs::ContextJob {
        language: "en",
        workspace: root.path().into(),
        tx: None,
        control: Arc::default(),
    };
    let options = analysis::Options {
        endpoint,
        model: "local-fixture".into(),
        target: "vi",
        source_language: "en",
        credential: false,
        schema: false,
        streaming: false,
        analysis_only: false,
        send_address: false,
        parallel: false,
    };
    let jobs::Outcome::Analyzed(path, meter) =
        options.run(&job, None, None, StartMode::Continue, None)?
    else {
        panic!()
    };
    server.join().unwrap()?;
    assert!(meter.contains("300 in / 90 out"));
    let jobs::Outcome::Analyzed(_, meter) =
        options.run(&job, None, None, StartMode::Continue, None)?
    else {
        panic!()
    };
    assert!(meter.contains("3 reused") && meter.contains("0 in / 0 out"));
    let copies = tempfile::tempdir()?;
    let backup = copies.path().join("backup");
    let restored = copies.path().join("restored");
    reader_recovery::backup_library(root.path(), &backup)?;
    reader_recovery::restore_library(&backup, &restored, reader_recovery::RestoreMode::Exact)?;
    assert_eq!(analysis::usage(root.path())?, analysis::usage(&restored)?);
    assert_eq!(
        analysis::productions(root.path(), false)?,
        analysis::productions(&restored, false)?
    );
    let recovered = jobs::ContextJob {
        workspace: restored,
        language: "en",
        tx: None,
        control: Arc::default(),
    };
    let jobs::Outcome::Analyzed(_, meter) =
        options.run(&recovered, None, None, StartMode::Continue, None)?
    else {
        panic!()
    };
    assert!(meter.contains("3 reused") && meter.contains("0 in / 0 out"));
    let book = library(path.parent().unwrap())?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&path))
        .unwrap();
    let result = book.read(book.chapters[0].id, "vi")?;
    assert_eq!(
        result
            .rows
            .iter()
            .map(|r| r.source.as_str())
            .collect::<String>(),
        analysis::SOURCE
    );
    assert_eq!(
        result.rows[1].translation.as_deref(),
        Some("Mira thắp đèn rồi mang xuống mép nước.")
    );
    assert!(Demo::native_writer(&root.path().join("another"), &book, "vi").is_err());
    assert!(Demo::native_writer(root.path(), &book, "original").is_err());
    let writer = Demo::native_writer(root.path(), &book, "vi")?;
    let save = |row: &Row, change| -> Result<_> {
        let (tx, rx) = std::sync::mpsc::channel();
        writer.submit(row.edit.clone().unwrap(), change, move |result| {
            tx.send(result).unwrap()
        });
        rx.recv_timeout(Duration::from_secs(5))?
    };
    let backup = save(
        &result.rows[1],
        Change::Save("Mira mang đèn ra bến.".into()),
    )?
    .unwrap();
    assert!(backup.is_file());
    assert!(save(&result.rows[1], Change::Save("Stale".into())).is_err());
    let edited = book.read(book.chapters[0].id, "vi")?;
    assert_eq!(
        edited.rows[1].translation.as_deref(),
        Some("Mira mang đèn ra bến.")
    );
    assert!(edited.rows[1].edited);
    assert_eq!(
        edited.rows[1].edit.as_ref().unwrap().generated(),
        result.rows[1].translation.as_deref()
    );
    let before = std::fs::read(path.join("project.db"))?;
    let different = root.path().join("other.txt");
    std::fs::write(&different, "This is another book.")?;
    let other = analysis::Prepared::open(&different, root.path())?;
    let rejection = options
        .run(&job, None, Some(&other), StartMode::Continue, Some(&book))
        .err()
        .unwrap();
    assert!(format!("{rejection:#}").contains("Different source file"));
    let other_lang = analysis::Options {
        target: "fr",
        ..options.clone()
    };
    assert!(
        other_lang
            .run(&job, None, None, StartMode::Continue, Some(&book))
            .is_err()
    );
    let jobs::Outcome::Analyzed(copy, meter) =
        options.run(&job, None, None, StartMode::Continue, Some(&book))?
    else {
        panic!()
    };
    assert!(meter.contains("Copied 1 manual") && meter.contains("3 reused"));
    assert_eq!(analysis::usage(root.path())?.len(), 3);
    assert_eq!(std::fs::read(path.join("project.db"))?, before);
    let copied = library(copy.parent().unwrap())?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&copy))
        .unwrap();
    assert_eq!(
        copied.read(1, "vi")?.rows[1].translation,
        edited.rows[1].translation
    );
    // Simulate an older split. A later conflicting edit must roll back the first
    // match as well, without creating another book or another AI attempt.
    let books = root.path().join("Books");
    let count = library(&books)?.books.len();
    let copy_db = copy.join("project.db");
    let mutate_copy = |sql: &str| -> Result<()> {
        rusqlite::Connection::open(&copy_db)?.execute_batch(sql)?;
        Ok(())
    };
    mutate_copy(
        "UPDATE translations SET edited='First edit' WHERE span=1;
        UPDATE spans SET end=end-1 WHERE id=2;
        UPDATE spans SET start=start-1 WHERE id=3;",
    )?;
    let saved = std::fs::read(&copy_db)?;
    let error = options
        .run(&job, None, None, StartMode::Continue, Some(&copied))
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("Passage boundaries changed"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&copy_db)?, saved);
    mutate_copy("UPDATE translations SET stale=1 WHERE span=1")?;
    let blocked = options
        .run(&job, None, None, StartMode::Translate, Some(&copied))
        .err()
        .unwrap();
    assert!(format!("{blocked:#}").contains("Review manual translations"));
    mutate_copy("UPDATE chapters SET text='Altered' WHERE id=1")?;
    let blocked = options
        .run(&job, None, None, StartMode::Translate, Some(&copied))
        .err()
        .unwrap();
    assert!(format!("{blocked:#}").contains("Chapter source changed"));
    assert_eq!(library(&books)?.books.len(), count);
    assert_eq!(analysis::productions(root.path(), true)?.len(), 1);
    assert_eq!(analysis::usage(root.path())?.len(), 3);
    let db =
        rusqlite::Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_eq!(
        db.query_row("SELECT pov_type FROM chapter_povs", [], |r| r
            .get::<_, String>(0))?,
        "third_person"
    );
    drop(db);
    save(&edited.rows[1], Change::Generated)?;
    assert_eq!(
        book.read(book.chapters[0].id, "vi")?.rows[1].translation,
        result.rows[1].translation
    );
    if std::env::var_os("READER_TRIAL_TTS").is_some() {
        let render = jobs::Narration {
            engine: "vieneu".into(),
            cuda: false,
            destination: root.path().join("Mira.m4b"),
        };
        render.finish(&job, &path, "vi")?;
        let info =
            reader_export::AudioTools::default().probe(&render.destination, &job.control.cancel)?;
        assert!(info.duration_seconds > 1.);
        eprintln!("AI fixture → VieNeu → M4B: {:.2}s", info.duration_seconds);
    }
    Ok(())
}
