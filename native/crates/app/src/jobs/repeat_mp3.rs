//! One receipt for the last published MP3 in this Studio process. Never keep
//! the audio, its handles or the author's text and voice settings in the slot.
use super::{ContextJob, Control, Render, RenderConfig, chapter_cache};
use anyhow::{Context, Result, ensure};
use reader_export::{AudioIndex, ExportOptions, SAMPLE_RATE};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Clone)]
pub(super) struct Receipt {
    key: [u8; 32],
    sha256: String,
    size: u64,
}

static LAST: Mutex<Option<(PathBuf, Receipt)>> = Mutex::new(None);

pub(super) fn published(path: &Path, receipt: Option<Receipt>) {
    if let Ok(mut last) = LAST.lock() {
        *last = receipt.map(|r| (path.to_owned(), r));
    }
}

pub(super) struct Inputs {
    hash: Sha256,
    sources: Vec<(PathBuf, String)>,
    frames: u64,
    all_cached: bool,
}

fn local_folder(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|s| crate::data_location::valid_folder(s.strip_prefix(r"\\?\").unwrap_or(s)))
}

impl Inputs {
    pub(super) fn new(
        render: &Render,
        ctx: &ContextJob,
        config: RenderConfig,
        batch: bool,
        job: Option<&str>,
    ) -> Option<Self> {
        let job = job?;
        // Bound the number of simultaneous read guards. A queued selection
        // can have scope 2 even when it only contains a subset of the book.
        if !cfg!(windows)
            || render.format != 0
            || render.scope != 2
            || !(2..=64).contains(&render.book.chapters.len())
            || render.preview
            || render.reuse
            || batch
            || config.force_chapter.is_some()
            || ctx.control.preserved_voices.get().is_some()
            || render.engine.starts_with("tts:")
        {
            return None;
        }
        let folder = render.destination.parent()?;
        if !local_folder(folder)
            || !local_folder(&ctx.workspace)
            || !local_folder(render.book.project_root().ok()?)
        {
            return None;
        }
        render.book.validate_active().ok()?;
        let mut hash = Sha256::new();
        serde_json::to_writer(
            &mut hash,
            &(
                &ctx.workspace,
                folder,
                job,
                &render.book.title,
                &render.engine,
                &render.voice,
                &render.roles,
                render.markup,
                render.pause_ms,
                render.cover,
            ),
        )
        .ok()?;
        Some(Self {
            hash,
            sources: vec![],
            frames: 0,
            all_cached: true,
        })
    }

    pub(super) fn chapter(
        &mut self,
        key: &str,
        title: &str,
        audio: &chapter_cache::CachedChapter,
        reused: bool,
    ) {
        // The chapter key covers the actual narration plan, including voices,
        // pauses and edits. A new take can have a different digest for that key.
        self.hash.update(key.as_bytes());
        self.hash.update((title.len() as u64).to_le_bytes());
        self.hash.update(title.as_bytes());
        self.hash.update(audio.sha256.as_bytes());
        self.hash.update(audio.frame_count.to_le_bytes());
        self.sources
            .push((audio.path.clone(), audio.sha256.clone()));
        self.frames = self.frames.saturating_add(audio.frame_count);
        self.all_cached &= reused;
    }

    pub(super) fn guard(
        self,
        options: &ExportOptions,
        cover: Option<&Path>,
        control: &Control,
    ) -> Option<Guarded> {
        // For short exports hashing the bundled tools twice on a miss can
        // cost more than the saved work. Only the final FLAC join is eligible.
        if self.frames < 15 * 60 * u64::from(SAMPLE_RATE)
            || self.sources.len() < 2
            || !options.silence_ms.is_empty()
            || !options.pauses_ms.is_empty()
        {
            return None;
        }
        control.checkpoint().ok()?;
        let (Some(ffmpeg), Some(ffprobe)) = options.tools.verify_both().ok()? else {
            return None;
        };
        let mut files = vec![ffmpeg, ffprobe];
        // The run protects content-addressed blobs against cleanup. Close the
        // gap between cache lookup and FFmpeg opening them by rechecking under
        // Windows deny-write/deny-delete handles, held through the whole encode.
        for (path, expected) in self.sources {
            control.checkpoint().ok()?;
            files.push(read_guard(&path).ok()?);
            if chapter_cache::sha256_file_cancellable(&path, &control.cancel).ok()? != expected {
                return None;
            }
        }
        let artwork = if let Some(path) = cover {
            files.push(read_guard(path).ok()?);
            Some(chapter_cache::sha256_file_cancellable(path, &control.cancel).ok()?)
        } else {
            None
        };
        Some(Guarded {
            key: finish_key(self.hash, options, artwork.as_deref())?,
            _files: files,
            all_cached: self.all_cached,
        })
    }
}

fn finish_key(
    mut hash: Sha256,
    options: &ExportOptions,
    artwork: Option<&str>,
) -> Option<[u8; 32]> {
    serde_json::to_writer(
        &mut hash,
        &(
            options.stereo,
            options.speed.to_bits(),
            options.bitrate_kbps,
            &options.author,
            options.max_waveform_peaks,
            artwork,
        ),
    )
    .ok()?;
    Some(hash.finalize().into())
}

fn read_guard(path: &Path) -> Result<File> {
    ensure!(
        path.parent().is_some_and(local_folder),
        "Not a local folder"
    );
    chapter_cache::check_regular_file(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        // Skip offline files and cloud placeholders before opening them.
        const OFFLINE_OR_RECALL: u32 = 0x1000 | 0x40000 | 0x400000;
        let flags = path.symlink_metadata()?.file_attributes();
        ensure!(flags & OFFLINE_OR_RECALL == 0, "Offline file");
        let file = File::options()
            .read(true)
            .share_mode(1)
            .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.file_attributes() & (0x400 | OFFLINE_OR_RECALL) == 0,
            "Unsafe file"
        );
        Ok(file)
    }
    #[cfg(not(windows))]
    anyhow::bail!("Windows read guards required")
}

pub(super) struct Guarded {
    key: [u8; 32],
    _files: Vec<File>,
    all_cached: bool,
}

impl Guarded {
    pub(super) fn receipt(self, index: &AudioIndex) -> Receipt {
        Receipt {
            key: self.key,
            sha256: index.sha256.clone(),
            size: index.file_size,
        }
    }

    pub(super) fn reuse(&self, stage: &Path, control: &Control) -> Option<Receipt> {
        if !self.all_cached {
            return None;
        }
        let (source, receipt) = LAST.lock().ok()?.clone()?;
        if receipt.key != self.key || source.parent() != stage.parent()?.parent() {
            return None;
        }
        receipt.copy(&source, stage, control).ok()?;
        Some(receipt)
    }
}

impl Receipt {
    fn copy(&self, source: &Path, stage: &Path, control: &Control) -> Result<()> {
        control.checkpoint()?;
        let mut input = read_guard(source)?;
        ensure!(input.metadata()?.len() == self.size, "MP3 size changed");
        let mut output = tempfile::NamedTempFile::new_in(stage.parent().context("Missing stage")?)?;
        let mut buf = [0u8; 65_536];
        loop {
            control.checkpoint()?;
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
        }
        drop(input);
        output.as_file().sync_all()?;
        ensure!(
            output.as_file().metadata()?.len() == self.size
                && chapter_cache::sha256_file_cancellable(output.path(), &control.cancel)?
                    == self.sha256,
            "MP3 changed"
        );
        control.checkpoint()?;
        output.persist_noclobber(stage)?;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::{Arc, atomic::Ordering},
        thread,
    };

    #[test]
    fn stale_locked_and_cancelled_sources_leave_no_stage() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let source = dir.join("previous.mp3");
        let target = dir.join("output.mp3");
        let control = Control::default();
        let receipt = Receipt {
            key: [0; 32],
            sha256: format!("{:x}", Sha256::digest(b"original")),
            size: 8,
        };
        let copy = || receipt.copy(&source, &target, &control);
        assert!(copy().is_err());
        for bytes in ["short", "modified"] {
            fs::write(&source, bytes)?;
            assert!(copy().is_err());
            assert!(!target.exists());
        }
        fs::write(&source, b"original")?;
        let writer = File::options().write(true).open(&source)?;
        assert!(copy().is_err());
        drop(writer);
        let guard = read_guard(&source)?;
        assert!(fs::write(&source, b"modified").is_err());
        assert!(fs::remove_file(&source).is_err());
        drop(guard);
        control.cancel.store(true, Ordering::Release);
        assert!(copy().is_err());
        assert!(!target.exists());
        control.cancel.store(false, Ordering::Release);
        // Concurrent publication must keep exactly one independent copy.
        thread::scope(|scope| {
            let other = scope.spawn(copy);
            let first = copy();
            assert_ne!(first.is_ok(), other.join().unwrap().is_ok());
        });
        fs::write(&source, b"modified")?;
        assert_eq!(fs::read(&target)?, b"original");
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        Ok(())
    }

    #[test]
    fn path_tools_cannot_authorize_a_copy() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let mut options = ExportOptions::default();
        options.tools.ffmpeg = dir.join("ffmpeg.exe");
        options.tools.ffprobe = dir.join("ffprobe.exe");
        assert!(matches!(options.tools.verify_both()?, (None, None)));
        let chapter = dir.join("input.flac");
        fs::write(&chapter, b"audio")?;
        let control = Control::default();
        let digest = chapter_cache::sha256_file_cancellable(&chapter, &control.cancel)?;
        let inputs = Inputs {
            hash: Sha256::new(),
            sources: vec![(chapter, digest); 2],
            frames: 3600 * u64::from(SAMPLE_RATE),
            all_cached: true,
        };
        assert!(inputs.guard(&options, None, &control).is_none());
        Ok(())
    }

    #[test]
    fn only_full_local_books_with_identical_inputs_can_match() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let books = dir.join("Books");
        fs::create_dir(&books)?;
        let source = dir.join("sample.txt");
        fs::write(
            &source,
            "Chapter 1\nHello.\n\nChapter 2\nWorld.\n\nChapter 3\nEnd.\n",
        )?;
        let project = reader_importer::import_book(&source, &books, "en", "en")?;
        let ctx = ContextJob {
            workspace: dir.clone(),
            control: Default::default(),
            tx: None,
            language: "en",
        };
        let mut render = Render {
            book: Arc::new(reader_storage::open_project(&project)?),
            chapter: 0,
            edition: 0,
            scope: 2,
            format: 0,
            stereo: false,
            markup: false,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: "local".into(),
            cuda: false,
            voice: "voice".into(),
            roles: Default::default(),
            pause_ms: 0,
            cover: true,
            destination: dir.join("book.mp3"),
        };
        let inputs = |r: &Render| Inputs::new(r, &ctx, RenderConfig::default(), false, Some("job"));
        let key = |r: &Render, title: &str, digest: &str, opt: &ExportOptions, art: &str| {
            let mut inputs = inputs(r).unwrap();
            let chapter = chapter_cache::CachedChapter {
                path: dir.join("chapter.flac"),
                sha256: digest.into(),
                frame_count: 100,
                cues: vec![],
            };
            inputs.chapter("narration", title, &chapter, true);
            finish_key(inputs.hash, opt, Some(art)).unwrap()
        };
        let options = ExportOptions::default();
        let original = key(&render, "title", "audio", &options, "cover");
        render.destination = dir.join("renamed.mp3");
        assert_eq!(original, key(&render, "title", "audio", &options, "cover"));
        render.destination = books.join("other.mp3");
        assert_ne!(original, key(&render, "title", "audio", &options, "cover"));
        render.destination = dir.join("book.mp3");
        assert_ne!(original, key(&render, "edit", "audio", &options, "cover"));
        assert_ne!(original, key(&render, "title", "other", &options, "cover"));
        assert_ne!(
            original,
            key(&render, "title", "audio", &options, "changed")
        );
        for changed in [
            ExportOptions {
                author: Some("author".into()),
                ..options.clone()
            },
            ExportOptions {
                stereo: true,
                ..options.clone()
            },
            ExportOptions {
                speed: 1.25,
                ..options.clone()
            },
            ExportOptions {
                bitrate_kbps: Some(96),
                ..options.clone()
            },
        ] {
            assert_ne!(original, key(&render, "title", "audio", &changed, "cover"));
        }
        render.voice.push('2');
        assert_ne!(original, key(&render, "title", "audio", &options, "cover"));
        render.voice.pop();
        render.pause_ms = 100;
        assert_ne!(original, key(&render, "title", "audio", &options, "cover"));
        render.preview = true;
        assert!(inputs(&render).is_none());
        render.preview = false;
        render.reuse = true;
        assert!(inputs(&render).is_none());
        render.reuse = false;
        let forced = RenderConfig {
            force_chapter: Some(1),
            ..Default::default()
        };
        assert!(Inputs::new(&render, &ctx, forced, false, Some("job")).is_none());
        render.scope = 1;
        assert!(inputs(&render).is_none());
        render.scope = 2;
        render.engine = "tts:remote".into();
        assert!(inputs(&render).is_none());
        render.engine = "local".into();
        Arc::make_mut(&mut render.book).chapters.pop();
        assert_eq!(render.book.chapters.len(), 2);
        assert!(inputs(&render).is_none());
        Ok(())
    }
}
