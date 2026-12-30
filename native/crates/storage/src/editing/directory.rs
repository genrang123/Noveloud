//! A directory is a revision of one project, including every alias owner.
mod merge;
use super::{Demo, active_run, read_db, setting, validate};
use crate::Book;
use anyhow::{Context, Result, ensure};
use reader_script::{
    casefold,
    identities::{name_key, valid_alias},
};
use rusqlite::{Connection, params};
use std::{
    cell::LazyCell,
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub(super) internal: i64,
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub traits: String,
    pub gender: String,
    pub voice_role: String,
    pub passages: i64,
    pub chapter_count: i64,
}

pub struct ProfileDraft {
    pub name: String,
    pub aliases: String,
    pub traits: String,
    pub gender: String,
}

pub struct Directory {
    book: Book,
    production: Option<String>,
    people: Vec<Profile>,
}

pub(super) fn profiles(db: &Connection) -> Result<Vec<Profile>> {
    let modern = db
        .prepare("SELECT 1 FROM pragma_table_info('characters') WHERE name='public_id'")?
        .exists([])?;
    let fields = if modern {
        "c.public_id,c.gender,c.traits"
    } else {
        "'legacy_char_'||c.id,'unknown',''"
    };
    // The character index skips narration efficiently in sparse books. Above roughly
    // eight attributed spans per chapter, scanning in table order avoids repeated
    // random reads of spans and chapter text. Bound the index probe by chapter count.
    let spans = if db
        .prepare(
            "SELECT 1 FROM spans WHERE character IS NOT NULL
             LIMIT 1 OFFSET 8 * (SELECT count(*) FROM chapters)",
        )?
        .exists([])?
    {
        "spans s NOT INDEXED WHERE s.character IS NOT NULL
         AND s.chapter IN (SELECT id FROM active_chapters WHERE included=1)"
    } else {
        "spans s JOIN active_chapters a ON a.id=s.chapter
         WHERE s.character IS NOT NULL AND a.included=1"
    };
    let mut query = db.prepare(&format!("SELECT c.id,c.name,{fields},coalesce(v.value,c.name),coalesce(n.total,0),coalesce(n.chapters,0)
        FROM characters c LEFT JOIN settings v ON v.name='native_cast_role:'||c.id
        LEFT JOIN (SELECT s.character,count(*) total,count(DISTINCT s.chapter) chapters
                   FROM {spans} GROUP BY s.character) n ON n.character=c.id
        ORDER BY c.id"))?;
    let mut people = query
        .query_map([], |r| {
            Ok(Profile {
                internal: r.get(0)?,
                name: r.get(1)?,
                id: r.get(2)?,
                gender: r.get(3)?,
                traits: r.get(4)?,
                voice_role: r.get(5)?,
                passages: r.get(6)?,
                chapter_count: r.get(7)?,
                aliases: vec![],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut aliases =
        db.prepare("SELECT character,name FROM aliases ORDER BY character,folded,name")?;
    let mut rows = aliases.query([])?;
    while let Some(row) = rows.next()? {
        let owner: i64 = row.get(0)?;
        let i = people
            .binary_search_by_key(&owner, |p| p.internal)
            .ok()
            .context("Unknown alias owner")?;
        let label: String = row.get(1)?;
        if label != people[i].name {
            people[i].aliases.push(label);
        }
    }
    Ok(people)
}

pub(super) fn editable_identity(db: &Connection, book: &Book, workspace: &Path) -> Result<String> {
    let id = book
        .native_id(workspace)
        .filter(|id| !id.is_empty())
        .context("Read-only library")?;
    validate(db)?;
    let foreign_identity = db
        .prepare(
            "SELECT 1 FROM characters WHERE novel_id IS NOT ? OR public_id NOT GLOB 'char_?*'
         OR gender NOT IN ('male','female','other','nonbinary','unknown')",
        )?
        .exists([id])?;
    ensure!(
        workspace.is_absolute()
            && (book.run == 1 || book.migrated())
            && !foreign_identity
            && setting(db, "native_workspace")?.as_deref()
                == Some(if book.migrated() {
                    "web-copy-v1"
                } else {
                    "analysis-v1"
                })
            && setting(db, "native_demo")?.is_none()
            && setting(db, "novel_id")?.as_deref() == Some(id)
            && setting(db, "project_title")?.as_ref() == Some(&book.title),
        "Project version changed"
    );
    setting(db, "native_production")?
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Invalid production")
}

impl Book {
    pub fn directory(&self, workspace: &Path) -> Result<Directory> {
        self.validate_active()?;
        read_db(&self.output.join("project.db"), |db| {
            let people = profiles(db)?;
            ensure!(!people.is_empty(), "No characters");
            let production = editable_identity(db, self, workspace).ok();
            Ok(Directory {
                book: self.clone(),
                production,
                people,
            })
        })
    }
}

impl Directory {
    pub fn people(&self) -> &[Profile] {
        &self.people
    }
    pub fn editable(&self) -> bool {
        self.production.is_some()
    }

    fn write<T>(
        &self,
        workspace: &Path,
        apply: impl FnOnce(&Connection, &Demo, &str) -> Result<T>,
    ) -> Result<T> {
        let stamp = self.production.as_ref().context("Read-only library")?;
        let book = &self.book;
        let id = book.native_id(workspace).context("Read-only library")?;
        let editor = Demo {
            root: book.project_root()?.to_path_buf(),
            output: book.output.clone(),
            native_id: Some(id.to_owned()),
        };
        let _lock = editor.lock()?;
        ensure!(
            active_run(&editor.root)? == (book.run, Some(book.title.clone())),
            "Project version changed"
        );
        let validate_identity = |db: &Connection| {
            ensure!(
                &editable_identity(db, book, workspace)? == stamp,
                "Project version changed"
            );
            Ok(())
        };
        let path = editor.output.join("project.db");
        editor.write(&path, validate_identity, |db| {
            ensure!(profiles(db)? == self.people, "Directory changed");
            apply(db, &editor, id)
        })
    }
    pub fn save(
        &self,
        workspace: &Path,
        index: usize,
        draft: ProfileDraft,
    ) -> Result<(Self, Option<PathBuf>)> {
        let previous = self.people.get(index).context("Unknown character")?;
        let next = self.prepare(previous, draft)?;
        self.write(workspace, |db, editor, id| {
            Self::check_retired_roles(db, &next)?;
            let backup = if &next == previous {
                None
            } else {
                let snapshot = editor.backup(db)?;
                Self::update(db, id, previous, &next)?;
                Some(snapshot)
            };
            let people = profiles(db)?;
            ensure!(people.get(index) == Some(&next), "Directory changed");
            Ok((
                Directory {
                    book: self.book.clone(),
                    production: self.production.clone(),
                    people,
                },
                backup,
            ))
        })
    }

    fn check_retired_roles(db: &Connection, next: &Profile) -> Result<()> {
        // Keep the canonical check first so a direct conflict never builds the alias set.
        let name = LazyCell::new(|| name_key(&next.name));
        let mut aliases: Option<HashSet<String>> = None;
        let mut retired = db.prepare(
            "SELECT r.value,m.value FROM settings r JOIN settings m
             ON m.name='native_merged_id:'||substr(r.name,length('native_merged_role:')+1)
             WHERE r.name GLOB 'native_merged_role:*'",
        )?;
        let mut rows = retired.query([])?;
        while let Some(row) = rows.next()? {
            let key = name_key(&row.get::<_, String>(0)?);
            if row.get::<_, String>(1)? == next.id {
                continue;
            }
            ensure!(*name != key, "Name already in use");
            if let Some(keys) = &aliases {
                ensure!(!keys.contains(&key), "Name already in use");
            } else {
                // Preserve early rejection when the first retired name hits an alias.
                let mut keys = HashSet::new();
                for label in &next.aliases {
                    let alias = name_key(label);
                    ensure!(alias != key, "Name already in use");
                    keys.insert(alias);
                }
                aliases = Some(keys);
            }
        }
        Ok(())
    }

    fn update(db: &Connection, id: &str, previous: &Profile, next: &Profile) -> Result<()> {
        if next.name != previous.name {
            db.execute(
                "INSERT OR IGNORE INTO settings(name,value) VALUES('native_cast_role:'||?,?)",
                params![previous.internal, previous.voice_role],
            )?;
        }
        let count = db.execute(
            "UPDATE characters SET name=?,gender=?,traits=? WHERE id=? AND public_id=? AND novel_id=?",
            params![next.name, next.gender, next.traits, previous.internal, previous.id, id],
        )?;
        ensure!(count == 1, "Directory changed");
        if next.aliases != previous.aliases || next.name != previous.name {
            db.execute("DELETE FROM aliases WHERE character=?", [previous.internal])?;
            let mut insert =
                db.prepare("INSERT INTO aliases(name,folded,character) VALUES(?,?,?)")?;
            for label in std::iter::once(&next.name).chain(&next.aliases) {
                insert.execute(params![label, casefold(label), previous.internal])?;
            }
        }
        Ok(())
    }

    fn prepare(&self, previous: &Profile, draft: ProfileDraft) -> Result<Profile> {
        let name = draft.name.trim();
        ensure!(
            matches!(
                draft.gender.as_str(),
                "unknown" | "male" | "female" | "other" | "nonbinary"
            ) && draft.traits.len() <= 65536
                && !draft.traits.contains('\0')
                && draft.aliases.len() <= 65536,
            "Invalid character details"
        );
        let reserved: HashSet<_> = self
            .people
            .iter()
            .filter(|p| p.internal != previous.internal)
            .flat_map(|p| [&p.name, &p.voice_role].into_iter().chain(&p.aliases))
            .map(|n| name_key(n))
            .collect();
        let check = |label: &str| -> Result<()> {
            ensure!(
                label.len() <= 1024 && !label.chars().any(char::is_control) && valid_alias(label),
                "Invalid character name"
            );
            ensure!(!reserved.contains(&name_key(label)), "Name already in use");
            Ok(())
        };
        check(name)?;
        ensure!(!name.contains('='), "Invalid character name");
        let mut aliases = BTreeMap::new();
        let primary = casefold(name);
        for label in draft
            .aliases
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            check(label)?;
            let folded = casefold(label);
            if folded != primary {
                aliases.entry(folded).or_insert_with(|| label.to_string());
            }
        }
        // A former canonical spelling remains discoverable after a rename. The
        // original casting key stays reserved even if its alias is later removed.
        let old = casefold(&previous.name);
        if old != primary {
            aliases.entry(old).or_insert_with(|| previous.name.clone());
        }
        Ok(Profile {
            name: name.to_owned(),
            gender: draft.gender,
            traits: draft.traits,
            aliases: aliases.into_values().collect(),
            ..previous.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retired_fixture() -> Result<(Connection, Profile)> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('novel_id','test');
             INSERT INTO characters(id,name,public_id) VALUES (1,'Nora Lee','char_nora');
             INSERT INTO aliases VALUES ('Kou Mori','kou mori',1);
             INSERT INTO settings VALUES ('native_cast_role:1','Kou Mori'),
                ('native_merged_role:char_old','Nora Lee'),
                ('native_merged_id:char_old','char_nora');",
        )?;
        let next = profiles(&db)?.remove(0);
        Ok((db, next))
    }

    #[test]
    fn retired_roles_match_normalized_canonical_and_alias() -> Result<()> {
        let (db, mut next) = retired_fixture()?;
        db.execute(
            "UPDATE settings SET value='char_other' WHERE name='native_merged_id:char_old'",
            [],
        )?;
        for role in ["  nORA   lee ", "Ko\u{304}  MORI"] {
            db.execute(
                "UPDATE settings SET value=? WHERE name='native_merged_role:char_old'",
                [role],
            )?;
            let error = Directory::check_retired_roles(&db, &next).unwrap_err();
            assert_eq!(error.to_string(), "Name already in use");
        }
        // The cast key alone is not a proposed name.
        next.aliases.clear();
        Directory::check_retired_roles(&db, &next)
    }

    #[test]
    fn retired_roles_exempt_only_the_exact_owner_per_row() -> Result<()> {
        let (db, next) = retired_fixture()?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('native_merged_role:orphan','Kou Mori'),
                ('native_merged_role:duplicate','  NORA  Lee '),
                ('native_merged_id:duplicate','char_nora');",
        )?;
        Directory::check_retired_roles(&db, &next)?;
        db.execute(
            "UPDATE settings SET value='char_Nora' WHERE name='native_merged_id:duplicate'",
            [],
        )?;
        let error = Directory::check_retired_roles(&db, &next).unwrap_err();
        assert_eq!(error.to_string(), "Name already in use");
        Ok(())
    }

    #[test]
    fn retired_roles_propagate_malformed_role_and_owner() -> Result<()> {
        let (db, next) = retired_fixture()?;
        // Even an exempt owner must have a decodable role.
        db.execute(
            "UPDATE settings SET value=x'ff' WHERE name='native_merged_role:char_old'",
            [],
        )?;
        let error = Directory::check_retired_roles(&db, &next).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::InvalidColumnType(0, ..))
        ));
        db.execute_batch(
            "UPDATE settings SET value='Nora Lee' WHERE name='native_merged_role:char_old';
             UPDATE settings SET value=x'ff' WHERE name='native_merged_id:char_old';",
        )?;
        let error = Directory::check_retired_roles(&db, &next).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::InvalidColumnType(1, ..))
        ));
        Ok(())
    }

    #[test]
    fn profiles_count_only_included_chapters_in_active_volume_runs() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('novel_id','test');
             INSERT INTO volumes(id,title) VALUES (1,'First'),(2,'Second');
             INSERT INTO volume_runs(volume_id,number,active) VALUES (2,2,0);
             INSERT INTO chapters(id,title,text,included,volume_id,run_number) VALUES
                (1,'First','abc',1,1,1), (2,'Second','ab',1,2,1),
                (3,'Excluded','ab',0,1,1), (4,'Inactive','abcdefghijklmnopqrstuvwxyz123456',1,2,2);
             INSERT INTO characters(id,name) VALUES (1,'Nora'),(2,'Sam');
             INSERT INTO spans(chapter,start,end,role,character) VALUES
                (1,0,1,'character',1), (1,1,2,'character',1), (1,2,3,'narrator',NULL),
                (2,0,1,'character',1);",
        )?;
        let sparse = profiles(&db)?;
        assert_eq!((sparse[0].passages, sparse[0].chapter_count), (3, 2));
        assert_eq!((sparse[1].passages, sparse[1].chapter_count), (0, 0));

        // Cross the scan threshold using only excluded and inactive passages.
        db.execute_batch(
            "INSERT INTO spans(chapter,start,end,role,character) VALUES
                (3,0,1,'character',1), (3,1,2,'character',2);
             WITH RECURSIVE offsets(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM offsets WHERE i<31)
             INSERT INTO spans(chapter,start,end,role,character)
                SELECT 4,i,i+1,'character',1+i%2 FROM offsets;",
        )?;
        assert_eq!(profiles(&db)?, sparse);
        Ok(())
    }
}
