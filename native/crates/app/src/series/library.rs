//! Readable sources for saved volumes. Legacy rows only had a title and a digest.
use super::*;
use crate::queue::JobRecord;
use std::{collections::HashMap, fs};

#[derive(Clone)]
pub struct Entry {
    pub link: Link,
    pub project: Option<PathBuf>,
    pub path: Option<PathBuf>,
    pub chapters: usize,
    pub title: String,
    pub cast: usize,
    pub status: Option<crate::queue::JobState>,
}

fn epub(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("epub"))
        && path.is_file()
}
fn source_folder(root: &Path, key: &str) -> Result<PathBuf> {
    ensure!(
        key.len() == 64 && key.bytes().all(|x| x.is_ascii_hexdigit()),
        "Invalid source fingerprint"
    );
    Ok(root.join("SeriesSources").join(key))
}
fn stored(folder: &Path, key: &str) -> Option<PathBuf> {
    fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|entry| entry.path())
        .find(|path| matches(path, key))
}
fn matches(path: &Path, key: &str) -> bool {
    epub(path) && analysis::fingerprint(path).is_ok_and(|s| s == key)
}

/// Never replace or move the original. Race-safe publication also covers re-linking.
pub fn retain_epub(root: &Path, path: &Path, key: &str) -> Result<PathBuf> {
    ensure!(epub(path), "Chọn tệp EPUB");
    let folder = source_folder(root, key)?;
    if let Some(path) = stored(&folder, key) {
        return Ok(path);
    }
    let title =
        crate::production::file_stem(&path.file_stem().unwrap_or_default().to_string_lossy());
    fs::create_dir_all(&folder)?;
    let dest = folder.join(format!("{title}.epub"));
    let mut tmp = tempfile::Builder::new()
        .suffix(".epub")
        .tempfile_in(folder)?;
    std::io::copy(&mut fs::File::open(path)?, tmp.as_file_mut())?;
    ensure!(
        analysis::fingerprint(tmp.path())? == key,
        "Tệp EPUB không khớp với tập đã lưu"
    );
    ensure!(
        reader_importer::parse_epub(tmp.path())?
            .chapters
            .iter()
            .any(|c| c.included && !c.text.trim().is_empty()),
        "Không có chương để đọc"
    );
    tmp.as_file().sync_all()?;
    if let Err(e) = tmp.persist_noclobber(&dest)
        && !matches(&dest, key)
    {
        return Err(e.error.into());
    }
    Ok(dest)
}

fn locate(root: &Path, v: &Volume, folders: &BTreeSet<PathBuf>) -> Option<PathBuf> {
    if let Some(cached) = stored(&source_folder(root, &v.key).ok()?, &v.key) {
        return Some(cached);
    }
    for project in &v.projects {
        let original = project.join("source/original.epub");
        if matches(&original, &v.key) {
            return Some(original);
        }
    }
    // Only try a single leaf name in directories previously used by this series.
    let filename = format!("{}.epub", v.title);
    if filename.contains(['/', '\\', ':']) || Path::new(&filename).components().count() != 1 {
        return None;
    }
    folders
        .iter()
        .map(|dir| dir.join(&filename))
        .find(|p| matches(p, &v.key))
}

fn legacy_volumes(s: &Series) -> (HashMap<&Path, u32>, HashMap<&str, u32>) {
    let mut projects = HashMap::new();
    let mut identities = HashMap::new();
    // Volumes are ordered by number. Keep the first match for each legacy key.
    for (&n, v) in &s.volumes {
        identities.entry(v.key.as_str()).or_insert(n);
        for project in &v.projects {
            projects.entry(project.as_path()).or_insert(n);
        }
    }
    (projects, identities)
}

pub fn scan(root: &Path, s: &Series, jobs: &[JobRecord]) -> Vec<Entry> {
    let mut folders = BTreeSet::new();
    let mut states = BTreeMap::new();
    let mut legacy = None;
    for j in jobs {
        let payload =
            serde_json::from_str::<serde_json::Value>(&j.payload_json).unwrap_or_default();
        let number = job_link(j)
            .filter(|l| s.volume(l).is_ok())
            .map(|l| l.number)
            .or_else(|| {
                let (projects, identities) = legacy.get_or_insert_with(|| legacy_volumes(s));
                let project = projects.get(Path::new(&j.project_id));
                let identity = payload["identity"]
                    .as_str()
                    .and_then(|key| identities.get(key));
                project.into_iter().chain(identity).min().copied()
            });
        if let Some(n) = number {
            if let Some(parent) = payload["source"]
                .as_str()
                .map(Path::new)
                .and_then(Path::parent)
                .filter(|p| p.is_absolute())
            {
                folders.insert(parent.to_owned());
            }
            let current = states.entry(n).or_insert((j.updated_at_ms, j.state));
            if j.updated_at_ms >= current.0 {
                *current = (j.updated_at_ms, j.state);
            }
        }
    }
    let books = crate::library(&root.join("Books"))
        .ok()
        .map(|l| l.books)
        .unwrap_or_default();
    s.volumes
        .iter()
        .map(|(&n, v)| {
            let book = v
                .audio_project
                .iter()
                .chain(v.projects.iter())
                .find_map(|p| books.iter().find(|b| b.belongs_to(p)));
            let path = locate(root, v, &folders);
            let chapters = book
                .map(|b| b.chapters.len())
                .or_else(|| {
                    path.as_ref()
                        .and_then(|p| reader_importer::parse_epub(p).ok())
                        .map(|b| {
                            b.chapters
                                .iter()
                                .filter(|c| c.included && !c.text.trim().is_empty())
                                .count()
                        })
                })
                .unwrap_or(0);
            Entry {
                link: Link {
                    id: s.id,
                    number: n,
                    key: v.key.clone(),
                },
                project: book.and_then(|b| b.project_root().ok()).map(Path::to_owned),
                path,
                chapters,
                title: v.title.clone(),
                cast: v.roles.len(),
                status: states.get(&n).map(|v| v.1),
            }
        })
        .collect()
}

pub fn rename(root: &Path, id: i64, revision: u64, name: &str) -> Result<()> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 160 && !name.chars().any(char::is_control),
        "Nhập tên bộ truyện"
    );
    let mut db = open(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut s = read(&tx)?
        .into_iter()
        .find(|s| s.id == id && s.revision == revision)
        .context("Bộ truyện đã thay đổi. Mở lại để cập nhật.")?;
    ensure!(
        tx.execute(
            "UPDATE OR IGNORE series SET name_key=? WHERE id=?",
            params![norm(name), id]
        )? == 1,
        "Tên bộ truyện đã tồn tại"
    );
    s.name = name.to_owned();
    save(&tx, &mut s)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{JobLane, JobState, NewJob, Queue};
    use serde_json::json;

    fn job(root: &Path) -> Result<JobRecord> {
        Queue::open(root)?.enqueue(NewJob::new("audio", JobLane::Audio, "Volume", "{}"))
    }

    #[test]
    fn scan_prefers_valid_links_then_the_lowest_project_or_identity_match() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let volume = |key: &str, project: &str| Volume {
            key: key.into(),
            projects: BTreeSet::from([root.join(project)]),
            ..Volume::default()
        };
        let series = Series {
            id: 1,
            volumes: BTreeMap::from([
                (2, volume("a", "first")),
                (5, volume("b", "shared")),
                (7, volume("a", "shared")),
                (9, volume("c", "last")),
            ]),
            ..Series::default()
        };
        let mut j = job(root)?;
        j.project_id = root.join("./shared").display().to_string();
        let mut matched = |payload: &str| {
            j.payload_json = payload.into();
            scan(root, &series, std::slice::from_ref(&j))
                .into_iter()
                .filter(|e| e.status.is_some())
                .map(|e| e.link.number)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            matched(r#"{"recipe":{"series":{"id":1,"number":7,"key":"a"}},"identity":"a"}"#),
            [7]
        );
        assert_eq!(matched(r#"{"series":{"id":1,"number":9,"key":"c"}}"#), [9]);
        assert_eq!(
            matched(r#"{"series":{"id":1,"number":7,"key":"stale"},"identity":"a"}"#),
            [2]
        );
        assert_eq!(
            matched(r#"{"series":{"id":2,"number":7,"key":"a"},"identity":"c"}"#),
            [5]
        );
        assert_eq!(matched("malformed"), [5]);
        Ok(())
    }

    #[test]
    fn scan_keeps_all_matched_folders_and_the_last_state_at_the_latest_time() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for name in ["a", "b", "c"] {
            fs::create_dir(root.join(name))?;
            fs::write(root.join(name).join("Book.epub"), b"sample")?;
        }
        let expected = root.join("b/Book.epub");
        let key = analysis::fingerprint(&expected)?;
        let volume = Volume {
            key: key.clone(),
            title: "Book".into(),
            ..Volume::default()
        };
        let series = Series {
            volumes: BTreeMap::from([(1, volume)]),
            ..Series::default()
        };
        let base = job(root)?;
        let make = |folder: &str, identity: &str, updated_at_ms, state| JobRecord {
            payload_json:
                json!({"identity":identity, "source":root.join(folder).join("Book.epub")})
                    .to_string(),
            updated_at_ms,
            state,
            ..base.clone()
        };
        let jobs = [
            make("c", &key, 5, JobState::Running),
            make("c", &key, 5, JobState::Completed),
            make("b", &key, 2, JobState::Failed),
            make("a", "unrelated", 9, JobState::Paused),
        ];
        let entries = scan(root, &series, &jobs);
        assert_eq!(entries[0].status, Some(JobState::Completed));
        assert_eq!(entries[0].path.as_ref(), Some(&expected));
        Ok(())
    }
}
