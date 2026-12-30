use super::*;
use anyhow::Context;
use rusqlite::{Connection, params};
use slint::{Image, Model, Rgb8Pixel, SharedPixelBuffer};
use std::{io::Cursor, path::Path, sync::Mutex, time::Instant};

#[derive(Default, Clone, PartialEq)]
struct Place {
    chapter: i64,
    edition: String,
    milliseconds: u64,
    audio: String,
    scroll: f32,
    recent: i64,
}

impl Place {
    fn selected(&self, book: &Book) -> Option<(usize, usize)> {
        Some((
            book.chapters.iter().position(|c| c.id == self.chapter)?,
            book.languages.iter().position(|l| l == &self.edition)?,
        ))
    }
}

#[derive(Default)]
pub(super) struct Shelf {
    db: Option<PathBuf>,
    places: Vec<Place>,
    last: Option<Instant>,
    active: Option<(usize, Place)>,
    cancel: Arc<AtomicBool>,
    scanning: Option<Vec<String>>,
    covers: Arc<CoverCache>,
}

impl Drop for Shelf {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Shelf {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let db = Connection::open(root.join("reading.sqlite3"))?;
        db.busy_timeout(Duration::from_millis(80))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS reading(
            book TEXT PRIMARY KEY, chapter INTEGER NOT NULL, edition TEXT NOT NULL,
            milliseconds INTEGER NOT NULL, audio TEXT NOT NULL, scroll REAL NOT NULL, recent INTEGER NOT NULL)")?;
        let mut shelf = Self::default();
        // A live SQLite writer prevents the Windows snapshot guard from opening this file.
        shelf.db = Some(root.join("reading.sqlite3"));
        Ok(shelf)
    }
    pub fn invalidate(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.scanning = None;
    }
    pub fn clear(&mut self, ui: &Studio) {
        self.cancel.store(true, Ordering::Release);
        self.scanning = None;
        self.places.clear();
        self.active = None;
        ui.set_shelf_order(Default::default());
        ui.set_shelf_items(Default::default());
        ui.set_library_state(1);
    }
    fn reader(db: &Connection) -> impl FnMut(&Book) -> Option<Place> + '_ {
        const SQL: &str =
            "SELECT chapter,edition,milliseconds,audio,scroll,recent FROM reading WHERE book=?";
        let mut stmt = None;
        move |book| {
            if stmt.is_none() {
                stmt = db.prepare(SQL).ok();
            }
            let place = stmt
                .as_mut()?
                .query_row([book.cache_id(0)], |r| {
                    Ok(Place {
                        chapter: r.get(0)?,
                        edition: r.get(1)?,
                        milliseconds: r.get::<_, i64>(2)?.max(0) as u64,
                        audio: r.get(3)?,
                        scroll: r.get(4)?,
                        recent: r.get(5)?,
                    })
                })
                .ok()?;
            place.selected(book)?;
            Some(place)
        }
    }
    pub fn populate(&mut self, ui: &Studio, books: &[Arc<Book>]) -> usize {
        let db = self.db.as_ref().and_then(|path| {
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()
        });
        self.places = if let Some(db) = db {
            let _ = db.busy_timeout(Duration::ZERO);
            let mut read = Self::reader(&db);
            books.iter().map(|b| read(b).unwrap_or_default()).collect()
        } else {
            vec![Place::default(); books.len()]
        };
        let cards = books
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let mut c = ShelfItem {
                    title: b.title.clone().into(),
                    project: b
                        .project_root()
                        .map(|p| p.display().to_string().into())
                        .unwrap_or_default(),
                    author: b.author.as_deref().unwrap_or_default().into(),
                    number: i as i32,
                    run: b.run.to_string().into(),
                    chapters: b.chapters.len() as i32,
                    translated: -1,
                    recorded: -1,
                    ..Default::default()
                };
                self.describe(&mut c, b);
                c
            })
            .collect();
        ui.set_shelf_items(model(cards));
        self.places
            .iter()
            .enumerate()
            .max_by_key(|(_, p)| p.recent)
            .filter(|(_, p)| p.recent > 0)
            .map_or(0, |(i, _)| i)
    }
    fn describe(&self, c: &mut ShelfItem, book: &Book) {
        let place = &self.places[c.number as usize];
        let (index, edition) = place.selected(book).unwrap_or_default();
        c.edition = book.languages[edition].to_uppercase().into();
        c.started = place.recent > 0;
        c.fraction = place.scroll.clamp(0., 1.);
        c.chapter = (index + 1).min(book.chapters.len()) as i32;
        c.subtitle = book
            .chapters
            .get(index)
            .map(|v| v.title.clone().into())
            .unwrap_or_default();
        c.elapsed = if place.milliseconds > 0 {
            clock(Duration::from_millis(place.milliseconds)).into()
        } else {
            Default::default()
        };
    }
    pub fn restore(&self, index: usize, book: &Book) -> Option<(usize, usize)> {
        self.places.get(index)?.selected(book)
    }
    pub fn begin(&mut self, index: usize, chapter: i64, edition: &str) -> f32 {
        let mut p = self
            .places
            .get(index)
            .filter(|p| p.chapter == chapter && p.edition == edition)
            .cloned()
            .unwrap_or_default();
        p.chapter = chapter;
        p.edition = edition.to_string();
        let scroll = p.scroll.clamp(0., 1.);
        self.active = Some((index, p));
        scroll
    }
    pub fn audio(&mut self, ui: &Studio, track: &Track) -> Option<Duration> {
        let (_, p) = self.active.as_mut()?;
        let valid = p.audio == track.identity;
        p.audio.clone_from(&track.identity);
        let time = Duration::from_millis(p.milliseconds);
        if !time.is_zero() && (!valid || time >= track.timeline.duration()) {
            p.milliseconds = 0;
            p.scroll = 0.;
            ui.invoke_restore_scroll(0.);
            if !valid {
                ui.set_warning(tr(
                    ui,
                    "Bản thu đã thay đổi. Hãy nghe lại từ đầu.",
                    "The recording changed. Play from the beginning.",
                ));
            }
            return None;
        }
        (!time.is_zero()).then_some(time)
    }
    pub fn save(
        &mut self,
        ui: &Studio,
        books: &[Arc<Book>],
        position: Duration,
        force: bool,
    ) -> Result<()> {
        if !force
            && self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return Ok(());
        }
        self.last = Some(Instant::now());
        let Some((i, p)) = &mut self.active else {
            return Ok(());
        };
        let i = *i;
        let Some((db, b)) = self.db.as_ref().zip(books.get(i)) else {
            return Ok(());
        };
        if ui.get_playable() {
            p.milliseconds = position.as_millis() as u64;
        }
        if !ui.get_continuous()
            && ui.get_panel() == 0
            && !ui.get_full_player()
            && !ui.get_editing()
            && ui.get_readable()
        {
            p.scroll = ui.get_read_scroll();
        }
        if p == &self.places[i] || (ui.get_panel() != 0 && p.recent == 0 && position.is_zero()) {
            return Ok(());
        }
        let db = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(Duration::from_millis(80))?;
        let recent=db.query_row("INSERT OR REPLACE INTO reading VALUES(?,?,?,?,?,?,(SELECT coalesce(max(recent),0)+1 FROM reading)) RETURNING recent",params![b.cache_id(0),p.chapter,p.edition,p.milliseconds as i64,p.audio,p.scroll],|r|r.get(0))?;
        p.recent = recent;
        self.places[i] = p.clone();
        if let Some(mut c) = ui.get_shelf_items().row_data(i) {
            let old = c.edition.clone();
            self.describe(&mut c, b);
            if ui.get_playable() && !position.is_zero() {
                c.fraction = ui.get_position().clamp(0., 1.);
            }
            if old != c.edition {
                self.scanning = None;
                self.cancel.store(true, Ordering::Release);
                c.translated = -1;
                c.recorded = -1;
                c.length = Default::default();
            }
            ui.get_shelf_items().set_row_data(i, c);
        }
        Ok(())
    }
    pub(super) fn project_thumbnail(&self, book: &Book) -> Option<Arc<image::RgbImage>> {
        use sha2::{Digest, Sha256};
        // Project actions can run mid-scan. Recheck the file without changing the scan's prefix.
        let bytes = book.cover_bytes().ok()??;
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        if let Ok(entries) = self.covers.entries.lock()
            && let Some(cover) = entries.iter().find(|e| e.digest == digest)
        {
            return Some(cover.pixels.clone());
        }
        thumbnail_bytes(&bytes).map(Arc::new)
    }
    pub fn scan(&mut self, ui: &Studio, books: &[Arc<Book>], tx: Dispatcher, root: PathBuf) {
        let editions = books
            .iter()
            .enumerate()
            .map(|(i, b)| b.languages[self.restore(i, b).unwrap_or_default().1].clone())
            .collect::<Vec<_>>();
        let mut order: Vec<_> = (0..books.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.places[i].recent));
        ui.set_shelf_order(model(order.iter().map(|&i| i as i32).collect()));
        if self.scanning.as_ref() == Some(&editions) {
            return;
        }
        self.scanning = Some(editions.clone());
        self.cancel.store(true, Ordering::Release);
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let books = books.to_vec();
        let covers = self.covers.clone();
        thread::spawn(move || {
            covers.scan(&books, &order, &cancel, |i, cover| {
                tx.send(Event::Shelf(cancel.clone(), i, Detail::Cover(cover)));
            });
            for i in order {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let result = measure(&books[i], &editions[i], &root, &cancel);
                tx.send(Event::Shelf(cancel.clone(), i, Detail::Stats(result.ok())));
            }
        });
    }
    pub fn apply(&self, ui: &Studio, cancel: &Arc<AtomicBool>, i: usize, detail: Detail) {
        if cancel.load(Ordering::Acquire) || !Arc::ptr_eq(cancel, &self.cancel) {
            return;
        }
        let Some(mut c) = ui.get_shelf_items().row_data(i) else {
            return;
        };
        match detail {
            Detail::Cover(rgb) => {
                c.cover = Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                ));
                c.has_cover = true;
            }
            Detail::Stats(Some((translated, recorded, length))) => {
                c.translated = translated;
                c.recorded = recorded;
                c.length = if length.is_zero() {
                    Default::default()
                } else {
                    clock(length).into()
                };
            }
            Detail::Stats(None) => {
                c.recorded = -2;
                c.translated = -2;
            }
        }
        ui.get_shelf_items().set_row_data(i, c);
    }
}

pub(super) enum Detail {
    Cover(Arc<image::RgbImage>),
    Stats(Option<(i32, i32, Duration)>),
}

// At most 48 × 252 × 360 × 3 bytes of RGB pixels (under 13 MiB) per shelf.
const COVER_LIMIT: usize = 48;

struct CachedCover {
    digest: [u8; 32],
    pixels: Arc<image::RgbImage>,
}

#[derive(Default)]
struct CoverCache {
    entries: Mutex<Vec<CachedCover>>,
}

impl CoverCache {
    fn scan(
        &self,
        books: &[Arc<Book>],
        order: &[usize],
        cancel: &AtomicBool,
        mut send: impl FnMut(usize, Arc<image::RgbImage>),
    ) {
        // Keep the first distinct covers in reading order. A long sequential scan
        // must not evict its own prefix before the next refresh.
        let mut used = 0;
        for &i in order {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            if let Some(cover) = self.load(&books[i], &mut used, cancel)
                && !cancel.load(Ordering::Acquire)
            {
                send(i, cover);
            }
        }
        let mut entries = self.entries.lock().unwrap();
        if !cancel.load(Ordering::Acquire) {
            entries.truncate(used);
        }
    }

    fn load(
        &self,
        book: &Book,
        used: &mut usize,
        cancel: &AtomicBool,
    ) -> Option<Arc<image::RgbImage>> {
        use sha2::{Digest, Sha256};
        if *used == COVER_LIMIT {
            return thumbnail(book).map(Arc::new);
        }
        // Refresh and library switches both clear the shelf. Only reuse pixels
        // after a fresh guarded read, even for the same path and file size.
        let bytes = book.cover_bytes().ok()??;
        let digest = Sha256::digest(&bytes).into();
        {
            let mut entries = self.entries.lock().unwrap();
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            if let Some(index) = entries.iter().position(|e| e.digest == digest) {
                let pixels = entries[index].pixels.clone();
                if index >= *used {
                    entries.swap(*used, index);
                    *used += 1;
                }
                return Some(pixels);
            }
        }
        let pixels = Arc::new(thumbnail_bytes(&bytes)?);
        let mut entries = self.entries.lock().unwrap();
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        if entries.len() == COVER_LIMIT {
            entries.pop();
        }
        entries.insert(
            *used,
            CachedCover {
                digest,
                pixels: pixels.clone(),
            },
        );
        *used += 1;
        Some(pixels)
    }
}

pub(super) fn thumbnail(book: &Book) -> Option<image::RgbImage> {
    let bytes = book.cover_bytes().ok()??;
    thumbnail_bytes(&bytes)
}

pub(super) fn thumbnail_bytes(bytes: &[u8]) -> Option<image::RgbImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(6000);
    limits.max_image_height = Some(6000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.thumbnail(252, 360).to_rgba8();
    Some(image::RgbImage::from_fn(
        rgba.width(),
        rgba.height(),
        |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            image::Rgb([r, g, b].map(|v| 255 - (((255 - v) as u16 * a as u16) / 255) as u8))
        },
    ))
}

fn measure(
    book: &Book,
    lang: &str,
    root: &Path,
    cancel: &AtomicBool,
) -> Result<(i32, i32, Duration)> {
    let mut translated = 0;
    let mut recorded = 0;
    let mut duration = Duration::ZERO;
    let cancelled = || cancel.load(Ordering::Acquire);
    anyhow::ensure!(!cancelled(), "Cancelled");
    let mut local = renders::RecordingIndex::open(root)?;
    if local.is_none()
        && lang == "original"
        && book.plain_unrecorded_original(cancelled).unwrap_or(false)
    {
        return Ok((0, 0, Duration::ZERO));
    }
    let mut revision = None;
    let mut start = 0;
    while start < book.chapters.len() {
        anyhow::ensure!(!cancelled(), "Cancelled");
        let mut check = None;
        let mut batch = book.read_batch(start, lang, cancelled, |ch, rows| {
            // Sample once while storage holds this batch's guarded snapshot.
            if book.chapters.len() > 1 {
                check.get_or_insert_with(|| check_project_revision(book, &mut revision));
            }
            if lang != "original"
                && ch.source_language.split('-').next() != Some(lang)
                && !rows.is_empty()
                && rows.iter().all(|r| {
                    !r.stale
                        && r.translation
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                })
            {
                translated += 1;
            }
            local
                .as_ref()
                .map(|_| renders::key(&book.cache_id(ch.id), lang, rows))
        })?;
        if let Some(result) = check {
            result?;
        }
        start += batch.len();
        if let Some(index) = &mut local
            && batch.len() > 1
        {
            index.retain_matches(batch.iter_mut().map(|(key, _)| key), cancel)?;
        }
        for (key, pending) in batch {
            anyhow::ensure!(!cancelled(), "Cancelled");
            let cached = match local.as_ref().zip(key) {
                Some((index, key)) => index.load(&key, cancel)?,
                None => None,
            };
            let track = match cached {
                Some(t) => Some(t),
                None => pending.verify(cancelled).context("Unverified recording")?,
            };
            if let Some(track) = track {
                recorded += 1;
                duration = duration.saturating_add(track.timeline.duration());
            }
        }
    }
    Ok((translated, recorded, duration))
}

// Checkpointed WAL edits can preserve the SQLite header, file size and mtime.
// Sample the filesystem change time under the same guard as the chapter rows.
#[derive(PartialEq)]
struct ProjectRevision {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(windows)]
    changed: Option<i64>,
    #[cfg(unix)]
    changed: (i64, i64),
}

fn check_project_revision(book: &Book, initial: &mut Option<ProjectRevision>) -> Result<()> {
    let mut output = book.project_root()?.to_owned();
    if book.run > 1 {
        output.push(".project-runs");
        output.push(format!("run-{:06}", book.run));
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(windows)]
    let file = std::fs::File::open(output.join("project.db"))?;
    #[cfg(windows)]
    let meta = file.metadata()?;
    #[cfg(not(windows))]
    let meta = std::fs::symlink_metadata(output.join("project.db"))?;
    let current = ProjectRevision {
        len: meta.len(),
        modified: meta.modified()?,
        #[cfg(windows)]
        changed: windows_change_time(&file),
        #[cfg(unix)]
        changed: (meta.ctime(), meta.ctime_nsec()),
    };
    if let Some(previous) = initial {
        anyhow::ensure!(*previous == current, "Project changed during scan");
    } else {
        *initial = Some(current);
    }
    Ok(())
}

#[cfg(windows)]
fn windows_change_time(file: &std::fs::File) -> Option<i64> {
    use std::os::windows::io::{AsRawHandle, RawHandle};

    #[repr(C)]
    #[derive(Default)]
    struct FileBasicInfo {
        creation: i64,
        access: i64,
        write: i64,
        change: i64,
        attributes: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut FileBasicInfo,
            size: u32,
        ) -> i32;
    }
    let mut info = FileBasicInfo::default();
    // SAFETY: The open handle outlives the call. Class 0 requests FILE_BASIC_INFO,
    // whose C layout and size match the writable buffer above.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            0,
            &mut info,
            size_of::<FileBasicInfo>() as u32,
        )
    };
    (ok != 0).then_some(info.change)
}

#[cfg(test)]
mod tests;

pub fn bind(ui: &Studio) {
    ui.on_match_books(|items, order, query, filter| {
        let q = search_key(&query);
        model(
            order
                .iter()
                .filter(|i| {
                    items.row_data(*i as usize).is_some_and(|c| {
                        (q.is_empty()
                            || search_key(&c.title).contains(&q)
                            || search_key(&c.author).contains(&q))
                            && match filter {
                                1 => c.started,
                                2 => c.audio_output || c.recorded > 0,
                                3 => c.has_edition || c.translated > 0,
                                4 => !c.audio_output && c.recorded == 0,
                                _ => true,
                            }
                    })
                })
                .collect(),
        )
    });
}
