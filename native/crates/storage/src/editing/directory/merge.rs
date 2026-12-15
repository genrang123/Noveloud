//! Explicit identity consolidation. Never rewrite paid response journals or
//! interpret a conflicting voice assignment as permission to discard it.
use super::*;

impl Directory {
    pub fn merge(
        &self,
        workspace: &Path,
        source: usize,
        target: usize,
        check_cast: impl FnOnce(&Book, &Profile, &Profile) -> Result<()>,
    ) -> Result<PathBuf> {
        let from = self.people.get(source).context("Unknown character")?;
        let to = self.people.get(target).context("Unknown character")?;
        ensure!(
            source != target && from.id != to.id,
            "Choose two characters"
        );
        let others: HashSet<_> = self
            .people
            .iter()
            .filter(|p| p.id != from.id && p.id != to.id)
            .flat_map(|p| [&p.name, &p.voice_role].into_iter().chain(&p.aliases))
            .map(|n| name_key(n))
            .collect();
        for p in [from, to] {
            for name in [&p.name, &p.voice_role].into_iter().chain(&p.aliases) {
                ensure!(!others.contains(&name_key(name)), "Name already in use");
            }
        }
        self.write(workspace,|db,editor,_| {
            check_cast(&self.book,from,to)?;
            let a=from.internal;
            let b=to.internal;
            let old=format!("character:{a}");
            let new=format!("character:{b}");
            ensure!(!db.prepare("SELECT 1 FROM voices s JOIN voices t USING(engine,version) WHERE s.role=? AND t.role=? AND (s.voice<>t.voice OR s.model<>t.model)")?.exists(params![old,new])?,"Voice conflict");
            // Native analysis-v1 produces no Python script caches or rules.
            // Do not delete dependent rows via cascading FKs in imported variants.
            ensure!(!db.prepare("SELECT 1 FROM address_rules WHERE speaker=?1 OR target=?1 UNION ALL SELECT 1 FROM script_chunks UNION ALL SELECT 1 FROM volume_prescans")?.exists([a])?,"Dependent rules or checkpoints");
            let backup=editor.backup(db)?;
            let affected="SELECT id FROM spans WHERE character=?1 OR speaker_id=?2 OR pov_character_id=?2 OR addressee=?1";
            db.execute(&format!("UPDATE audio SET current=0 WHERE chapter IN (SELECT chapter FROM spans WHERE id IN ({affected}))"),params![a,from.id])?;
            db.execute(&format!("UPDATE translations SET stale=1 WHERE edited IS NULL AND span IN ({affected}) AND NOT EXISTS(SELECT 1 FROM translation_origins o WHERE o.span=translations.span AND o.language=translations.language AND origin='source_copy')"),params![a,from.id])?;
            db.execute("UPDATE spans SET character=?2 WHERE character=?1",[a,b])?;
            db.execute("UPDATE spans SET speaker_id=?2 WHERE speaker_id=?1",[&from.id,&to.id])?;
            db.execute("UPDATE spans SET pov_character_id=?2 WHERE pov_character_id=?1",[&from.id,&to.id])?;
            db.execute("UPDATE chapter_povs SET pov_character_id=?2 WHERE pov_character_id=?1",[&from.id,&to.id])?;
            db.execute("UPDATE spans SET addressee_kind='self',addressee=NULL WHERE character=?2 AND addressee IN (?1,?2)",[a,b])?;
            db.execute("UPDATE spans SET addressee=?2 WHERE addressee=?1",[a,b])?;
            db.execute("UPDATE characters SET traits=CASE WHEN traits='' THEN ? ELSE traits END,gender=CASE WHEN gender='unknown' THEN ? ELSE gender END WHERE id=?",params![from.traits,from.gender,b])?;
            db.execute("INSERT OR IGNORE INTO aliases(name,folded,character) SELECT name,folded,?2 FROM aliases WHERE character=?1",[a,b])?;
            for label in [&from.name,&from.voice_role] {db.execute("INSERT OR IGNORE INTO aliases(name,folded,character) VALUES(?,?,?)",params![label,casefold(label),b])?;}
            db.execute("INSERT INTO voices(engine,version,role,model,voice,locked) SELECT engine,version,?2,model,voice,locked FROM voices WHERE role=?1 ON CONFLICT(engine,version,role) DO UPDATE SET locked=max(voices.locked,excluded.locked)",params![old,new])?;
            db.execute("DELETE FROM voices WHERE role=?",[old])?;
            db.execute("INSERT OR IGNORE INTO suggestions SELECT ?2,target FROM suggestions WHERE source=?1 AND target NOT IN (?1,?2)",[a,b])?;
            db.execute("INSERT OR IGNORE INTO suggestions SELECT source,?2 FROM suggestions WHERE target=?1 AND source NOT IN (?1,?2)",[a,b])?;
            db.execute("INSERT OR IGNORE INTO suggestion_rejections SELECT min(?2,other),max(?2,other) FROM (SELECT CASE WHEN first=?1 THEN second ELSE first END AS other FROM suggestion_rejections WHERE first=?1 OR second=?1) WHERE other<>?2",[a,b])?;
            // Keep the retired identity and cast key reserved, including across chains.
            db.execute("UPDATE settings SET value=?2 WHERE name GLOB 'native_merged_id:*' AND value=?1",[&from.id,&to.id])?;
            db.execute("INSERT INTO settings(name,value) VALUES('native_merged_id:'||?1,?2),('native_merged_role:'||?1,?3),('native_merged_internal:'||?1,?4)",params![from.id,to.id,from.voice_role,a])?;
            db.execute("DELETE FROM settings WHERE name='native_cast_role:'||?",[a])?;
            ensure!(db.execute("DELETE FROM characters WHERE id=? AND public_id=?",params![a,from.id])?==1,"Directory changed");
            Ok(backup)
        })
    }
}
