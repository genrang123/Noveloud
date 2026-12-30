use super::*;
use std::collections::BTreeMap;

#[derive(PartialEq)]
pub(crate) struct SavedCasts {
    // A stable voice label can outlive a rename. Verify both identity and name.
    profiles: Vec<(String, String, String)>,
    entries: BTreeMap<(String, String), Casting>,
}

impl SavedCasts {
    pub fn read(root: &Path, book: &Book) -> Result<Self> {
        let mut entries = BTreeMap::new();
        for (index, language) in book.languages.iter().enumerate() {
            for &engine in reader_speech::SUPPORTED_ENGINES
                .iter()
                .chain(std::iter::once(&jobs::LEGACY_OMNI))
            {
                let file = root.join("casting").join(cast_name(book, index, engine)?);
                if file.try_exists()? {
                    ensure!(file.symlink_metadata()?.is_file(), "Invalid cast file");
                    entries.insert(
                        (language.clone(), engine.to_owned()),
                        load_cast(root, book, index, engine)?,
                    );
                }
            }
        }
        // A narrator-only book has a base voice but no character directory.
        // The caller already checked the project with Book::direction_edits.
        let profiles = if book.has_characters
            && entries
                .values()
                .any(|cast| !cast.speakers.trim().is_empty())
        {
            let directory = book.directory(root)?;
            ensure!(directory.editable(), "Select a Native production");
            directory
                .people()
                .iter()
                .map(|p| (p.id.clone(), p.name.clone(), p.voice_role.clone()))
                .collect()
        } else {
            Vec::new()
        };
        Ok(Self { profiles, entries })
    }

    // Caller holds the exclusive workspace voice lease. Publish cast files with
    // fresh path-based keys before making the new project visible to readers.
    pub fn publish(self, root: &Path, staged: &Path, dest: &Path) -> Result<()> {
        let id = Book::cache_id_at(dest, 1, 0);
        let directory = root.join("casting");
        let mut prepared = Vec::new();
        if !self.entries.is_empty() {
            fs::create_dir_all(&directory)?;
            ensure!(
                directory.canonicalize()? == root.canonicalize()?.join("casting"),
                "Unexpected casting folder"
            );
            let db = rusqlite::Connection::open_with_flags(
                staged.join("project.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let mut people=db.prepare("SELECT c.public_id,c.name,coalesce(s.value,c.name) FROM characters c LEFT JOIN settings s ON s.name='native_cast_role:'||c.id ORDER BY c.id")?;
            let new = people
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for ((language, engine), mut cast) in self.entries {
                let mut mapped = BTreeMap::new();
                for (name, voice) in jobs::roles(&cast.speakers)? {
                    if crate::casting::gender::extra(&name).is_some() {
                        ensure!(
                            !self.profiles.iter().chain(&new).any(|p| p.2.trim() == name)
                                && mapped.insert(name, voice).is_none(),
                            "Ambiguous voice role"
                        );
                        continue;
                    }
                    let mut matched = self.profiles.iter().filter(|p| p.2.trim() == name);
                    let old = matched.next().context("Unknown saved voice role")?;
                    ensure!(matched.next().is_none(), "Ambiguous voice assignment");
                    let target = new
                        .iter()
                        .find(|p| p.0 == old.0 && p.1 == old.1)
                        .context("Character changed during analysis")?;
                    let label = target.2.trim();
                    ensure!(
                        !label.is_empty()
                            && !label.contains('=')
                            && !label.chars().any(char::is_control)
                            && new.iter().filter(|p| p.2.trim() == label).count() == 1
                            && mapped.insert(label.to_owned(), voice).is_none(),
                        "Ambiguous voice role"
                    );
                }
                cast.speakers = mapped
                    .into_iter()
                    .map(|(k, v)| format!("{k} = {v}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut file = tempfile::NamedTempFile::new_in(&directory)?;
                serde_json::to_writer(&mut file, &cast)?;
                ensure!(
                    file.as_file().metadata()?.len() < 1024 * 1024,
                    "Invalid cast size"
                );
                file.as_file().sync_all()?;
                prepared.push((file, directory.join(cast_key(&id, &language, &engine)?)));
            }
        }
        let mut created = Vec::new();
        let result = (|| -> Result<()> {
            for (file, path) in prepared {
                file.persist_noclobber(&path)?;
                created.push(path);
            }
            fs::rename(staged, dest)?;
            Ok(())
        })();
        if result.is_err() {
            for path in created {
                let _ = fs::remove_file(path);
            }
        }
        result
    }
}

#[test]
fn collision_rolls_back_only_new_cast_files_and_keeps_staging() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("casting");
    fs::create_dir(&dir)?;
    let stage = root.join("stage");
    let dest = root.join("book");
    fs::create_dir(&stage)?;
    let db = rusqlite::Connection::open(stage.join("project.db"))?;
    db.execute_batch("CREATE TABLE characters(id INTEGER,public_id TEXT,name TEXT);CREATE TABLE settings(name TEXT,value TEXT);INSERT INTO characters VALUES(9,'char_nora','Nora');")?;
    drop(db);
    let id = Book::cache_id_at(&dest, 1, 0);
    let key = |engine: &str| -> Result<_> { Ok(dir.join(cast_key(&id, "vi", engine)?)) };
    fs::write(key("kokoro")?, "existing")?;
    let cast = Casting {
        voice: "en".into(),
        speakers: "Former = Alice\nSYS_EXTRA_FEMALE = Beth".into(),
        locked: true,
    };
    let saved = || SavedCasts {
        profiles: vec![("char_nora".into(), "Nora".into(), "Former".into())],
        entries: BTreeMap::from([
            (("vi".into(), "espeak".into()), cast.clone()),
            (("vi".into(), "kokoro".into()), cast.clone()),
        ]),
    };
    assert!(saved().publish(root, &stage, &dest).is_err());
    assert!(stage.is_dir() && !dest.exists() && !key("espeak")?.exists());
    assert_eq!(fs::read_to_string(key("kokoro")?)?, "existing");
    fs::remove_file(key("kokoro")?)?;
    saved().publish(root, &stage, &dest)?;
    assert!(dest.is_dir());
    let copied: Casting = serde_json::from_slice(&fs::read(key("espeak")?)?)?;
    assert!(copied.locked);
    assert_eq!(copied.speakers, "Nora = Alice\nSYS_EXTRA_FEMALE = Beth");
    Ok(())
}
