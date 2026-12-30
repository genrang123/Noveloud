//! Edition-specific, directional rules. Keep precedence and invalidation in sync
//! with projects/address_rules.py. The editor anchors new rules to the open line.
use super::{Connection, Context, Direction, Path, PathBuf, Result, Span, Target, ensure, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressScope {
    Default,
    FromHere,
    Passage,
    /// A scene over one or more passages, using absolute chapter character offsets.
    Scene {
        start: i64,
        end: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressTerms {
    pub self_term: String,
    pub address_term: String,
    pub note: String,
    pub approved: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Rule {
    id: i64,
    scope: String,
    volume: Option<i64>,
    chapter: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
    manual: bool,
    terms: AddressTerms,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::editing) struct Pair {
    speaker: i64,
    kind: String,
    listener: Option<i64>,
    rules: Vec<Rule>,
}

impl Pair {
    pub(super) fn read(db: &Connection, target: &Target, row: &Span) -> Result<Option<Self>> {
        let Some(speaker) = row.character else {
            return Ok(None);
        };
        if target.original || row.kind != "dialogue" {
            return Ok(None);
        }
        let (kind, listener) = db.query_row(
            "SELECT s.addressee_kind,s.addressee FROM spans s JOIN characters c ON c.id=s.character
             WHERE s.id=? AND c.public_id=s.speaker_id AND s.role='character'",
            [row.id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
        )?;
        if listener == Some(speaker) {
            return Ok(None);
        }
        Ok(Some(Self::snapshot(
            db,
            target.version(),
            speaker,
            kind,
            listener,
        )?))
    }

    pub(in crate::editing) fn snapshot(
        db: &Connection,
        version: &str,
        speaker: i64,
        kind: String,
        listener: Option<i64>,
    ) -> Result<Self> {
        let mut pair = Self {
            speaker,
            kind,
            listener,
            rules: Vec::new(),
        };
        pair.rules = pair.load(db, version)?;
        Ok(pair)
    }

    fn load(&self, db: &Connection, version: &str) -> Result<Vec<Rule>> {
        // Most specific overlapping scene wins. For markers the last active
        // chapter/offset wins. The most recent ID breaks otherwise equal ties.
        // Probe the unique chapter ID per rule to avoid materializing the entire
        // view. A missing or inactive chapter leaves the rule's volume NULL.
        let mut stmt = db.prepare(
            "SELECT r.id,r.scope,
                    (SELECT c.volume_id FROM active_chapters c WHERE c.id=r.chapter) AS active_volume,
                    r.chapter,r.start_offset,r.end_offset,r.manual,
                    r.self_term,r.address_term,r.note,r.approved
             FROM address_rules r
             WHERE r.version=? AND r.speaker=? AND r.target_kind=? AND r.target IS ?
             ORDER BY CASE r.scope WHEN 'scene' THEN 0 WHEN 'from_marker' THEN 1 ELSE 2 END,
                      r.end_offset-r.start_offset,active_volume DESC,r.chapter DESC,r.start_offset DESC,r.id DESC")?;
        Ok(stmt
            .query_map(
                params![version, self.speaker, self.kind, self.listener],
                |r| {
                    Ok(Rule {
                        id: r.get(0)?,
                        scope: r.get(1)?,
                        volume: r.get(2)?,
                        chapter: r.get(3)?,
                        start: r.get(4)?,
                        end: r.get(5)?,
                        manual: r.get(6)?,
                        terms: AddressTerms {
                            self_term: r.get(7)?,
                            address_term: r.get(8)?,
                            note: r.get(9)?,
                            approved: r.get(10)?,
                        },
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(in crate::editing) fn invalidate(&self, db: &Connection, version: &str) -> Result<()> {
        self.invalidate_in(db, version, None)
    }

    fn invalidate_in(&self, db: &Connection, version: &str, chapter: Option<i64>) -> Result<()> {
        let after = self.load(db, version)?;
        let sql = "SELECT s.id,c.volume_id,c.id,s.start,s.end FROM spans s
             JOIN active_chapters c ON c.id=s.chapter JOIN translations t ON t.span=s.id
             WHERE t.language=? AND s.character=? AND s.addressee_kind=? AND s.addressee IS ? AND t.edited IS NULL
             AND NOT EXISTS(SELECT 1 FROM translation_origins o WHERE o.span=t.span AND o.language=t.language AND o.origin='source_copy')";
        // A separate statement lets SQLite seek spans by chapter for scene edits.
        let scoped;
        let mut stmt = db.prepare(if chapter.is_some() {
            scoped = format!("{sql} AND s.chapter=?");
            &scoped
        } else {
            sql
        })?;
        let mut rows = if let Some(id) = chapter {
            stmt.query(params![version, self.speaker, self.kind, self.listener, id])?
        } else {
            stmt.query(params![version, self.speaker, self.kind, self.listener])?
        };
        let mut changed = Vec::new();
        while let Some(row) = rows.next()? {
            let span: i64 = row.get(0)?;
            let volume: i64 = row.get(1)?;
            let chapter: i64 = row.get(2)?;
            let start: i64 = row.get(3)?;
            let end: i64 = row.get(4)?;
            let applies = |r: &&Rule| {
                r.terms.approved
                    && match r.scope.as_str() {
                        "scene" => {
                            r.chapter == Some(chapter)
                                && r.start.is_some_and(|s| s < end)
                                && r.end.is_some_and(|e| e > start)
                        }
                        "from_marker" => r
                            .volume
                            .zip(r.chapter)
                            .zip(r.start)
                            .is_some_and(|((v, c), s)| (v, c, s) <= (volume, chapter, start)),
                        _ => r.scope == "default",
                    }
            };
            if self.rules.iter().find(applies).map(|r| &r.terms)
                != after.iter().find(applies).map(|r| &r.terms)
            {
                changed.push((span, chapter));
            }
        }
        for (span, chapter) in changed {
            db.execute(
                "UPDATE translations SET stale=1 WHERE span=? AND language=? AND edited IS NULL",
                params![span, version],
            )?;
            db.execute(
                "DELETE FROM reading_pauses WHERE chapter=? AND version=? AND unit=?",
                params![chapter, version, span],
            )?;
            db.execute(
                "UPDATE audio SET current=0 WHERE chapter=? AND version=?",
                params![chapter, version],
            )?;
        }
        Ok(())
    }
}

impl Direction {
    pub fn can_address(&self) -> bool {
        self.revision.address.is_some()
    }

    fn slot(&self, scope: AddressScope) -> (&'static str, Option<i64>, Option<i64>, Option<i64>) {
        let chapter = Some(self.target.chapter);
        let start = Some(self.row().start);
        match scope {
            AddressScope::Default => ("default", None, None, None),
            AddressScope::FromHere => ("from_marker", chapter, start, None),
            AddressScope::Passage => ("scene", chapter, start, Some(self.row().end)),
            AddressScope::Scene { start, end } => ("scene", chapter, Some(start), Some(end)),
        }
    }

    /// The most specific stored scene overlapping the open passage. Unlike
    /// `address`, this also finds spans created by Python or a wider scene.
    pub fn scene(&self) -> Option<(i64, i64, &AddressTerms)> {
        let pair = self.revision.address.as_ref()?;
        let row = self.row();
        pair.rules.iter().find_map(|rule| {
            let start = rule.start?;
            let end = rule.end?;
            (rule.scope == "scene"
                && rule.chapter == Some(self.target.chapter)
                && start < row.end
                && end > row.start)
                .then_some((start, end, &rule.terms))
        })
    }

    fn rule(&self, scope: AddressScope) -> Option<&Rule> {
        let slot = self.slot(scope);
        self.revision
            .address
            .as_ref()?
            .rules
            .iter()
            .find(|r| (r.scope.as_str(), r.chapter, r.start, r.end) == slot)
    }

    pub fn address(&self, scope: AddressScope) -> Option<&AddressTerms> {
        self.rule(scope).map(|r| &r.terms)
    }

    /// None explicitly removes only the selected slot. All other scopes and
    /// the reverse pair remain intact, including inactive volume versions.
    pub fn save_address(
        &self,
        workspace: &Path,
        scope: AddressScope,
        mut terms: Option<AddressTerms>,
    ) -> Result<Option<PathBuf>> {
        let pair = self
            .revision
            .address
            .as_ref()
            .context("Invalid address pair")?;
        if let AddressScope::Scene { start, end } = scope {
            ensure!(
                start >= 0
                    && end > start
                    && end <= i64::try_from(self.revision.source.chars().count())?,
                "Invalid scene range"
            );
        }
        let version = self.target.version();
        if let Some(t) = &mut terms {
            for field in [&mut t.self_term, &mut t.address_term, &mut t.note] {
                ensure!(
                    field.len() <= 65536 && !field.contains('\0'),
                    "Invalid address terms"
                );
                *field = field.trim().to_owned();
            }
            ensure!(
                !t.self_term.is_empty() || !t.address_term.is_empty(),
                "Missing address terms"
            );
        }
        self.write(workspace, |db, editor| {
            let old = self.rule(scope);
            if old.map(|r| &r.terms) == terms.as_ref() { return Ok(None); }
            let backup = editor.backup(db)?;
            match (old, terms) {
                (Some(rule), None) => { db.execute("DELETE FROM address_rules WHERE id=?", [rule.id])?; }
                (Some(rule), Some(t)) => {
                    let manual = rule.manual || rule.terms.self_term != t.self_term || rule.terms.address_term != t.address_term || rule.terms.note != t.note;
                    db.execute("UPDATE address_rules SET self_term=?,address_term=?,note=?,manual=?,approved=? WHERE id=?", params![t.self_term,t.address_term,t.note,manual,t.approved,rule.id])?;
                }
                (None, Some(t)) => {
                    let (name,chapter,start,end) = self.slot(scope);
                    db.execute("INSERT INTO address_rules(version,speaker,target_kind,target,scope,chapter,start_offset,end_offset,self_term,address_term,note,manual,approved)
                        VALUES(?,?,?,?,?,?,?,?,?,?,?,1,?)", params![version,pair.speaker,pair.kind,pair.listener,name,chapter,start,end,t.self_term,t.address_term,t.note,t.approved])?;
                }
                (None,None) => unreachable!(),
            }
            let chapter = match scope {
                AddressScope::Passage | AddressScope::Scene { .. } => Some(self.target.chapter),
                AddressScope::Default | AddressScope::FromHere => None,
            };
            pair.invalidate_in(db, version, chapter)?;
            Ok(Some(backup))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Connection, Pair, Result};

    fn database() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             INSERT INTO settings VALUES ('novel_id','fixture');
             INSERT INTO characters(id,name) VALUES(1,'Nora');
             INSERT INTO volumes(id,title) VALUES(1,'A'),(2,'B');
             INSERT INTO volume_runs(volume_id,number,active) VALUES(2,2,0);
             INSERT INTO chapters(id,title,text,included,volume_id,run_number) VALUES
                (40,'First','abcdef',1,1,1),
                (10,'Second','abcdef',1,2,1),
                (20,'Excluded','abcdef',0,2,1),
                (30,'Inactive','abcdef',1,2,2);",
        )?;
        Ok(db)
    }

    #[test]
    fn pair_orders_scenes_and_markers_by_active_volume() -> Result<()> {
        let db = database()?;
        db.execute_batch(
            "INSERT INTO address_rules(id,version,speaker,target_kind,scope,chapter,start_offset,end_offset,approved) VALUES
                (1,'vi',1,'group','default',NULL,NULL,NULL,1),
                (2,'vi',1,'group','from_marker',40,1,NULL,1),
                (3,'vi',1,'group','from_marker',10,2,NULL,1),
                (4,'vi',1,'group','from_marker',10,1,NULL,1),
                (5,'vi',1,'group','from_marker',20,0,NULL,0),
                (6,'vi',1,'group','from_marker',30,0,NULL,1),
                (7,'vi',1,'group','scene',40,0,2,1),
                (8,'vi',1,'group','scene',10,0,4,1),
                (9,'vi',1,'group','scene',40,1,5,1);",
        )?;
        let pair = Pair::snapshot(&db, "vi", 1, "group".into(), None)?;
        let order: Vec<_> = pair.rules.iter().map(|r| (r.id, r.volume)).collect();
        assert_eq!(
            order,
            [
                (7, Some(1)),
                (8, Some(2)),
                (9, Some(1)),
                (5, Some(2)), // Excluded from reading, still in the active run.
                (3, Some(2)),
                (4, Some(2)),
                (2, Some(1)),
                (6, None),
                (1, None),
            ]
        );
        Ok(())
    }

    #[test]
    fn pair_keeps_orphaned_rules_and_breaks_duplicate_ties_by_id() -> Result<()> {
        let db = database()?;
        // Simulate a damaged project with duplicate slots and a missing chapter.
        db.execute_batch(
            "PRAGMA foreign_keys=OFF;
             DROP INDEX address_rules_slot;
             INSERT INTO address_rules(id,version,speaker,target_kind,scope,chapter,start_offset) VALUES
                (1,'vi',1,'group','from_marker',10,0),
                (2,'vi',1,'group','from_marker',10,0),
                (3,'vi',1,'group','from_marker',99,0);",
        )?;
        let pair = Pair::snapshot(&db, "vi", 1, "group".into(), None)?;
        let order: Vec<_> = pair.rules.iter().map(|r| (r.id, r.volume)).collect();
        assert_eq!(order, [(2, Some(2)), (1, Some(2)), (3, None)]);
        assert_eq!(pair.rules[2].chapter, Some(99));
        Ok(())
    }
}
