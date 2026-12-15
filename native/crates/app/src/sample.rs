//! Embedded first-run books work without installing an inference runtime.
use anyhow::{Context, Result, ensure};
use rodio::Source;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub fn create(root: &Path, en: bool) -> Result<PathBuf> {
    let (lang, title, text, audio): (&str, &str, &str, &[u8]) = if en {
        (
            "en",
            "The night crossing",
            super::analysis::SOURCE,
            include_bytes!("../../../ui/samples/en.mp3"),
        )
    } else {
        (
            "vi",
            "Chuyến đò đêm",
            include_str!("../../../ui/samples/vi.txt"),
            include_bytes!("../../../ui/samples/vi.mp3"),
        )
    };
    let library = root.join("Books");
    fs::create_dir_all(&library)?;
    let staging = tempfile::tempdir_in(root)?;
    let source = staging.path().join(format!("{title}.txt"));
    fs::write(&source, text)?;
    let project = reader_importer::import_book(&source, staging.path(), lang, lang)?;
    let mut db = Connection::open(project.join("project.db"))?;
    db.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
    let tx = db.transaction()?;
    let chapter: i64 = tx.query_row(
        "SELECT id FROM active_chapters WHERE included=1 AND text=?",
        [text],
        |r| r.get(0),
    )?;
    let folder = project.join("audio").join(lang);
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{chapter:04}.mp3"));
    fs::write(&path, audio)?;
    let sha = format!("{:x}", Sha256::digest(audio));
    let size = i64::try_from(audio.len())?;
    let mtime = i64::try_from(
        fs::metadata(&path)?
            .modified()?
            .duration_since(UNIX_EPOCH)?
            .as_nanos(),
    )?;
    let decoder = rodio::Decoder::try_from(Cursor::new(audio))?;
    ensure!(decoder.channels() == 1, "Invalid sample");
    let rate = decoder.sample_rate();
    let pcm = decoder.collect::<Vec<_>>();
    let frames = i64::try_from(pcm.len())?;
    let peaks: Vec<u8> = pcm
        .chunks(300)
        .map(|samples| (samples.iter().map(|s| s.abs()).fold(0f32, f32::max) * 255.) as u8)
        .collect();
    tx.execute(
        "UPDATE chapters SET title=? WHERE id=?",
        params![title, chapter],
    )?;
    tx.execute("INSERT INTO spans(chapter,start,end,role,segment_type,speaker_id) VALUES (?,0,?,'narrator','narration','SYS_NARRATOR')",params![chapter,i64::try_from(text.chars().count())?])?;
    let span = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO audio VALUES (?,?,?,1)",
        params![chapter, lang, sha],
    )?;
    tx.execute(
        "INSERT INTO chapter_audio_index VALUES (?,?,?,?,?,?,?,?,1)",
        params![chapter, lang, sha, size, mtime, rate, frames, peaks],
    )?;
    tx.execute(
        "INSERT INTO chapter_audio_cues VALUES (?,?,0,?,0,?)",
        params![chapter, lang, span, frames],
    )?;
    let receipt = serde_json::json!({"fingerprint":sha,"file":[size,mtime],"sha256":sha});
    tx.execute(
        "INSERT INTO settings VALUES (?,?)",
        params![
            format!("chapter_audio_receipt:{lang}:{chapter}"),
            receipt.to_string()
        ],
    )?;
    tx.commit()?;
    db.close().map_err(|(_, e)| e)?;
    let dest = library.join(project.file_name().context("Missing project folder")?);
    ensure!(!dest.try_exists()?, "Destination exists");
    fs::rename(project, &dest)?;
    Ok(dest)
}

#[test]
fn samples_include_verified_audio_without_a_voice_runtime() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for en in [false, true] {
        let path = create(tmp.path(), en)?;
        let book = reader_storage::library(&tmp.path().join("Books"))?
            .books
            .into_iter()
            .find(|b| b.belongs_to(&path))
            .unwrap();
        let reading = book.read(book.chapters[0].id, &book.languages[0])?;
        let track = reading.track.unwrap();
        assert!(track.timeline.duration().as_secs() >= 7);
        assert_eq!(track.timeline.cues.len(), 1);
        assert!(track.peaks.iter().any(|&p| p > 0));
    }
    Ok(())
}
