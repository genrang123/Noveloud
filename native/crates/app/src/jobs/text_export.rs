use super::{Book, ContextJob, Render, Row, text_for};
use anyhow::{Result, ensure};
use reader_storage::Chapter;
use std::{borrow::Cow, cell::Cell, collections::VecDeque, io::Write, sync::atomic::Ordering};

pub(super) struct Chapters<'a> {
    book: Cow<'a, Book>,
    single: Option<&'a Chapter>,
    edition: &'a str,
    bilingual: bool,
    ready: VecDeque<Result<Vec<u8>>>,
}

impl<'a> Chapters<'a> {
    pub(super) fn new(render: &'a Render, chapters: &[&'a Chapter], edition: &'a str) -> Self {
        let mut book = Cow::Borrowed(render.book.as_ref());
        if chapters.len() > 1 && chapters.len() != book.chapters.len() {
            // Batches follow the book's order. Never read past a selected volume.
            book.to_mut().chapters = chapters.iter().copied().cloned().collect();
        }
        Self {
            book,
            single: match chapters {
                [chapter] => Some(chapter),
                _ => None,
            },
            edition,
            bilingual: render.format == 3,
            ready: VecDeque::new(),
        }
    }

    // The project can change while paused. Discard both prefetched text and
    // deferred errors before waiting, including at the caller's progress boundary.
    pub(super) fn checkpoint(&mut self, ctx: &ContextJob) -> Result<()> {
        if ctx.control.pause.load(Ordering::Acquire) || ctx.control.cancelled() {
            self.ready.clear();
            ctx.control.checkpoint()?;
        }
        Ok(())
    }

    pub(super) fn write_next(
        &mut self,
        index: usize,
        file: &mut impl Write,
        ctx: &ContextJob,
    ) -> Result<()> {
        if let Some(chapter) = self.single {
            // Keep a single (possibly very large) chapter streaming directly to disk.
            let rows = self.book.read_rows(chapter.id, self.edition)?;
            write_chapter(
                file,
                chapter,
                &rows,
                self.edition,
                self.bilingual,
                ctx,
                || ctx.control.checkpoint(),
            )?;
            return Ok(());
        }
        loop {
            self.checkpoint(ctx)?;
            if let Some(text) = self.ready.pop_front() {
                file.write_all(&text?)?;
                return Ok(());
            }
            // Keep the completed prefix even if a later read fails. The caller reports
            // progress and observes errors in chapter order, outside the read guard.
            let stop = Cell::new(false);
            let mut bytes = 0;
            let result = self.book.read_rows_batch(
                index,
                self.edition,
                || stop.get() || ctx.control.cancelled(),
                |chapter, rows| {
                    let text = write_chapter(
                        Vec::new(),
                        chapter,
                        rows,
                        self.edition,
                        self.bilingual,
                        ctx,
                        || {
                            ensure!(!ctx.control.cancelled(), "Cancelled");
                            Ok(())
                        },
                    );
                    // Storage bounds source bytes, but translations can be much larger.
                    bytes += text.as_ref().map_or(0, Vec::len);
                    stop.set(
                        text.is_err()
                            || bytes >= 1024 * 1024
                            || ctx.control.pause.load(Ordering::Acquire),
                    );
                    self.ready.push_back(text);
                },
            );
            // A local stop returns "Cancelled" before the next read. The next
            // checkpoint handles real cancellation outside the read guard.
            if let Some(error) = result.err()
                && !stop.get()
            {
                self.ready.push_back(Err(error));
            }
            ensure!(!self.ready.is_empty(), "Missing chapter");
        }
    }
}

fn write_chapter<W: Write>(
    mut output: W,
    chapter: &Chapter,
    rows: &[Row],
    edition: &str,
    bilingual: bool,
    ctx: &ContextJob,
    checkpoint: impl Fn() -> Result<()>,
) -> Result<W> {
    let code = chapter
        .source_language
        .split(['-', '_'])
        .next()
        .unwrap_or("");
    let original = edition == "original" || code == edition;
    ensure!(
        !bilingual || !original,
        "{}",
        ctx.local(
            "Chọn một bản dịch trước khi xuất song ngữ.",
            "Choose a translated edition for bilingual export."
        )
    );
    writeln!(output, "{}\n", chapter.title)?;
    for row in rows {
        checkpoint()?;
        let value = text_for(row, original, ctx)?;
        if bilingual && !row.source.trim().is_empty() {
            writeln!(output, "{}\n{}\n", row.source.trim(), value.trim())?;
        } else {
            write!(output, "{value}")?;
        }
    }
    writeln!(output, "\n")?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::{fs, path::Path, sync::Arc};

    fn fixture(root: &Path) -> Result<(Render, ContextJob)> {
        let project = root.join("book");
        fs::create_dir(&project)?;
        let db = Connection::open(project.join("project.db"))?;
        db.execute_batch(include_str!("../../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES('source_language','en-US'),('target_language','vi');
             INSERT INTO volumes(id,title) VALUES(1,'First'),(2,'Second');
             INSERT INTO chapters(id,title,text,included,volume_id) VALUES
                (1,'One',' A  B ',1,1),(3,'Skip','X',0,1),(7,'Two','C',1,1),(9,'Bad','D',1,2);
             INSERT INTO spans(id,chapter,start,end,role) VALUES
                (1,1,1,2,'narrator'),(2,1,4,5,'narrator'),(3,7,0,1,'narrator'),(4,9,0,2,'narrator');
             INSERT INTO translations VALUES
                (1,'vi','  Một ',NULL,0),(2,'vi','Generated',' Hai ',0),(3,'vi','Ba',NULL,0);",
        )?;
        drop(db);
        let book = reader_storage::open_project(&project)?;
        let render = Render {
            edition: book.languages.iter().position(|e| e == "vi").unwrap(),
            book: Arc::new(book),
            chapter: 0,
            scope: 1,
            format: 2,
            stereo: false,
            markup: false,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: String::new(),
            cuda: false,
            voice: String::new(),
            roles: Default::default(),
            pause_ms: 0,
            cover: false,
            destination: root.join("export.txt"),
        };
        let ctx = ContextJob {
            control: Arc::default(),
            tx: None,
            language: "en",
            workspace: root.to_owned(),
        };
        Ok((render, ctx))
    }

    #[test]
    fn txt_preserves_filtered_order_whitespace_edits_and_current_chapter() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut render, ctx) = fixture(dir.path())?;
        // A malformed chapter outside the volume must never enter a guarded batch.
        Arc::make_mut(&mut render.book).chapters.swap(1, 2);
        let export = |job: &Render| -> Result<String> {
            job.run(&ctx)?;
            let text = fs::read_to_string(&job.destination)?;
            fs::remove_file(&job.destination)?;
            Ok(text)
        };
        assert_eq!(export(&render)?, "One\n\n   Một    Hai  \n\nTwo\n\nBa\n\n");
        render.format = 3;
        assert_eq!(
            export(&render)?,
            "One\n\n A\nMột\n\n  B\nHai\n\n \n\nTwo\n\nC\nBa\n\n\n\n"
        );
        render.edition = render
            .book
            .languages
            .iter()
            .position(|e| e == "original")
            .unwrap();
        assert!(render.run(&ctx).is_err());
        assert!(!render.destination.exists());
        render.format = 2;
        assert_eq!(export(&render)?, "One\n\n A  B \n\nTwo\n\nC\n\n");
        render.scope = 0;
        render.chapter = 2;
        assert_eq!(export(&render)?, "Two\n\nC\n\n");
        assert_eq!(ctx.control.chapter_number.load(Ordering::Acquire), 2);
        Ok(())
    }

    #[test]
    fn txt_checks_the_source_language_of_each_chapter() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut render, ctx) = fixture(dir.path())?;
        Arc::make_mut(&mut render.book).chapters[1].source_language = "vi_VN".into();
        render.run(&ctx)?;
        assert_eq!(
            fs::read_to_string(&render.destination)?,
            "One\n\n   Một    Hai  \n\nTwo\n\nC\n\n"
        );
        fs::remove_file(&render.destination)?;
        render.format = 3;
        assert_eq!(
            render.run(&ctx).err().unwrap().to_string(),
            "Choose a translated edition for bilingual export."
        );
        assert_eq!(ctx.control.chapter_number.load(Ordering::Acquire), 1);
        assert!(!render.destination.exists());
        Ok(())
    }

    #[test]
    fn txt_reports_first_error_in_chapter_order_without_publishing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut render, ctx) = fixture(dir.path())?;
        render.scope = 2;
        for (sql, index, message) in [
            ("", 2, "Invalid span range"),
            (
                "UPDATE translations SET stale=1 WHERE span=3",
                1,
                "A translation needs review.",
            ),
            (
                "DELETE FROM translations WHERE span=3",
                1,
                "Missing translation.",
            ),
        ] {
            Connection::open(dir.path().join("book/project.db"))?.execute_batch(sql)?;
            assert_eq!(render.run(&ctx).err().unwrap().to_string(), message);
            assert_eq!(ctx.control.chapter_number.load(Ordering::Acquire), index);
            assert!(!render.destination.exists());
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn txt_resumes_after_short_batches_and_keeps_existing_output() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (render, ctx) = fixture(dir.path())?;
        let expanded = "ấ".repeat(400_000);
        Connection::open(dir.path().join("book/project.db"))?.execute(
            "UPDATE translations SET generated=? WHERE span=1",
            [&expanded],
        )?;
        render.run(&ctx)?;
        assert!(render.run(&ctx).is_err());
        assert_eq!(
            fs::read_to_string(&render.destination)?,
            format!("One\n\n {expanded}   Hai  \n\nTwo\n\nBa\n\n")
        );
        Ok(())
    }

    #[test]
    fn txt_prefetches_past_stale_audio_and_resumes_at_the_batch_limit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut render, ctx) = fixture(dir.path())?;
        let project = dir.path().join("book");
        Connection::open(project.join("project.db"))?.execute_batch(
            "INSERT INTO audio VALUES(1,'original','stale',0);
             WITH RECURSIVE ids(i) AS (SELECT 10 UNION ALL SELECT i+1 FROM ids WHERE i<140)
             INSERT INTO chapters(id,title,text,included) SELECT i,'Ch '||i,'line',1 FROM ids;",
        )?;
        let mut book = reader_storage::open_project(&project)?;
        book.chapters.retain(|chapter| chapter.volume == 1);
        render.edition = book.languages.iter().position(|e| e == "original").unwrap();
        render.book = Arc::new(book);
        render.scope = 2;
        let mut text = Chapters::new(&render, &render.chapters()?, "original");
        text.write_next(0, &mut std::io::sink(), &ctx)?;
        assert_eq!(text.ready.len(), 127);
        render.run(&ctx)?;
        let mut expected = String::from("One\n\n A  B \n\nTwo\n\nC\n\n");
        for i in 10..=140 {
            expected.push_str(&format!("Ch {i}\n\nline\n\n"));
        }
        assert_eq!(fs::read_to_string(&render.destination)?, expected);
        assert_eq!(ctx.control.chapter_number.load(Ordering::Acquire), 132);
        Ok(())
    }

    fn while_paused(
        ctx: &ContextJob,
        read: impl FnOnce() -> Result<()> + Send,
        change: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        use std::{
            thread,
            time::{Duration, Instant},
        };
        ctx.control.pause.store(true, Ordering::Release);
        thread::scope(|scope| {
            let reader = scope.spawn(read);
            let start = Instant::now();
            while !ctx.control.waiting.load(Ordering::Acquire)
                && start.elapsed() < Duration::from_secs(5)
            {
                thread::sleep(Duration::from_millis(5));
            }
            let waiting = ctx.control.waiting.load(Ordering::Acquire);
            let result = change();
            ctx.control.pause.store(false, Ordering::Release);
            assert!(waiting);
            result?;
            reader.join().unwrap()
        })
    }

    #[test]
    fn txt_resume_refreshes_prefetched_text_and_deferred_read_errors() -> Result<()> {
        for (initial, update, expected) in [
            (
                "",
                "UPDATE translations SET edited='New' WHERE span=3",
                "New",
            ),
            (
                "UPDATE spans SET end=99 WHERE id=3",
                "UPDATE spans SET end=1 WHERE id=3",
                "Ba",
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let (render, ctx) = fixture(dir.path())?;
            let db = dir.path().join("book/project.db");
            Connection::open(&db)?.execute_batch(initial)?;
            let mut text = Chapters::new(&render, &render.chapters()?, "vi");
            text.write_next(0, &mut std::io::sink(), &ctx)?;
            assert_eq!(text.ready.len(), 1);
            let mut output = Vec::new();
            while_paused(
                &ctx,
                || text.write_next(1, &mut output, &ctx),
                || {
                    Connection::open(&db)?.execute_batch(update)?;
                    Ok(())
                },
            )?;
            assert_eq!(String::from_utf8(output)?, format!("Two\n\n{expected}\n\n"));
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn txt_pause_releases_project_guard_and_allows_cancellation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (render, ctx) = fixture(dir.path())?;
        let mut text = Chapters::new(&render, &render.chapters()?, "vi");
        text.write_next(0, &mut std::io::sink(), &ctx)?;
        let result = while_paused(
            &ctx,
            || text.write_next(1, &mut std::io::sink(), &ctx),
            || {
                fs::File::options()
                    .write(true)
                    .open(dir.path().join("book/project.db"))?;
                ctx.control.cancel.store(true, Ordering::Release);
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "Cancelled");
        assert!(text.ready.is_empty());
        Ok(())
    }
}
