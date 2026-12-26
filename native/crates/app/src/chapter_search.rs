use super::{model, search_key};
use reader_storage::Book;
use slint::{Model, ModelRc, SharedString};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct ChapterSearch {
    book: Weak<Book>,
    labels: ModelRc<SharedString>,
    titles: Vec<String>,
    volumes: Vec<(Range<usize>, String)>,
}

impl ChapterSearch {
    pub(super) fn filter(
        &mut self,
        book: &Arc<Book>,
        filter: &str,
        filtered: &mut Vec<usize>,
    ) -> ModelRc<SharedString> {
        // Editions share one immutable book. A refresh replaces it even if IDs are unchanged.
        let source = Arc::downgrade(book);
        if !self.book.ptr_eq(&source) {
            *filtered = Vec::with_capacity(book.chapters.len());
            let mut labels = Vec::with_capacity(book.chapters.len());
            for volume in book.chapters.chunk_by(|a, b| a.volume == b.volume) {
                for (i, c) in volume.iter().enumerate() {
                    labels.push(format!("{:02}.{:02}   {}", c.volume, i + 1, c.title).into());
                }
            }
            *self = Self {
                book: source,
                labels: model(labels),
                ..Default::default()
            };
        }

        filtered.clear();
        let query = search_key(filter);
        if query.is_empty() {
            filtered.extend(0..book.chapters.len());
            return self.labels.clone();
        }

        // Opening a book needs labels only. Normalize each title on the first search.
        if self.titles.is_empty() {
            self.titles.reserve(book.chapters.len());
            for group in book
                .chapters
                .chunk_by(|a, b| a.volume_title == b.volume_title)
            {
                let start = self.titles.len();
                self.titles
                    .extend(group.iter().map(|c| search_key(&c.title)));
                self.volumes
                    .push((start..self.titles.len(), search_key(&group[0].volume_title)));
            }
        }
        for (range, volume) in &self.volumes {
            if volume.contains(&query) {
                filtered.extend(range.clone());
            } else {
                filtered.extend(range.clone().filter(|&i| self.titles[i].contains(&query)));
            }
        }
        if filtered.len() == book.chapters.len() {
            return self.labels.clone();
        }
        model(
            filtered
                .iter()
                .map(|&i| self.labels.row_data(i).unwrap())
                .collect(),
        )
    }
}

#[test]
fn chapter_search_keeps_original_numbers_and_tracks_the_book_snapshot() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("story.txt");
    std::fs::write(&source, "A short story.")?;
    let project = reader_importer::import_book(&source, tmp.path(), "en", "vi")?;
    let mut book = reader_storage::open_project(&project)?;
    let chapter = |id, volume, name: &str, title: &str| reader_storage::Chapter {
        id,
        volume,
        volume_title: name.into(),
        title: title.into(),
        source_language: "en".into(),
    };
    book.chapters = vec![
        chapter(1, 2, "Biển", "First"),
        chapter(2, 2, "Biển", "So\u{301}ng"),
        chapter(3, 5, "Biển", "Third"),
        chapter(4, 6, "Moon", "Biển"),
    ];
    let book = Arc::new(book);
    let mut search = ChapterSearch::default();
    let mut rows = vec![];
    let all = search.filter(&book, " \t", &mut rows);
    assert!(search.titles.is_empty());
    assert_eq!(all.row_data(2).unwrap(), "05.01   Third");
    let matches = search.filter(&book, "  SÓNG ", &mut rows);
    assert_eq!(rows, [1]);
    assert_eq!(matches.row_data(0).unwrap(), "02.02   So\u{301}ng");
    search.filter(&book, "song", &mut rows);
    assert!(rows.is_empty());
    assert_eq!(search.filter(&book, "biển", &mut rows), all);
    assert_eq!(rows, [0, 1, 2, 3]);
    assert_eq!(search.filter(&book, "", &mut rows), all);

    let mut refreshed = (*book).clone();
    refreshed.chapters[1].title = "New".into();
    let refreshed = Arc::new(refreshed);
    let matches = search.filter(&refreshed, "new", &mut rows);
    assert_eq!(rows, [1]);
    assert_eq!(matches.row_data(0).unwrap(), "02.02   New");
    let weak = Arc::downgrade(&refreshed);
    drop(refreshed);
    assert!(weak.upgrade().is_none());
    search.filter(&book, "new", &mut rows);
    assert!(rows.is_empty());
    Ok(())
}
