//! Publish verified text in the managed WebApp copy. Keep all Python work and
//! script receipts intact. Only Native can attest to the completed suffix.
use super::*;
use crate::Book;

pub struct VerifiedLine<'a> {
    pub start: usize,
    pub end: usize,
    pub source: &'a str,
    pub translation: &'a str,
}

impl Book {
    pub fn fill_translation(
        &self,
        workspace: &Path,
        chapter: i64,
        language: &str,
        revision: &str,
        receipt: &str,
        lines: &[VerifiedLine<'_>],
    ) -> Result<usize> {
        ensure!(
            self.migrated()
                && language != "original"
                && self.languages.iter().any(|s| s == language)
                && !lines.is_empty(),
            "Choose an edition in a migrated book"
        );
        ensure!(
            receipt.len() == 64 && receipt.bytes().all(|b| b.is_ascii_hexdigit()),
            "Missing continuation receipt"
        );
        let id = self.native_id(workspace).context("Read-only library")?;
        let editor = Demo {
            native_id: Some(id.to_owned()),
            root: self.project_root()?.to_owned(),
            output: self.output.clone(),
        };
        let _lock = editor.lock()?;
        ensure!(
            self.revision_digest()? == revision,
            "Book changed. Review this translation again."
        );
        let key = format!("native_continuation:{chapter}:{language}");
        let check = |db: &Connection| -> Result<()> {
            validate(db)?;
            ensure!(
                setting(db, "native_workspace")?.as_deref() == Some("web-copy-v1")
                    && setting(db, "novel_id")?.as_deref() == Some(id)
                    && setting(db, &key)?.is_none(),
                "Project version changed or translation already applied"
            );
            let source:String=db.query_row("SELECT coalesce(s.value,g.value,'') FROM active_chapters c LEFT JOIN settings s ON s.name='volume_source_language:'||c.volume_id LEFT JOIN settings g ON g.name='source_language' WHERE c.id=? AND c.included=1",[chapter],|r|r.get(0))?;
            ensure!(
                !source.is_empty() && source.split('-').next() != Some(language),
                "Read-only original"
            );
            Ok(())
        };
        editor.write(&editor.output.join("project.db"),check,|db|{
            let text:String=db.query_row("SELECT text FROM active_chapters WHERE id=?",[chapter],|r|r.get(0))?;
            let source=reader_core::Source::new(&text);
            let mut query=db.prepare("SELECT s.id,s.start,s.end,t.generated,t.edited,coalesce(t.stale,0),coalesce(o.origin,'generated')
                FROM spans s LEFT JOIN translations t ON t.span=s.id AND t.language=?1
                LEFT JOIN translation_origins o ON o.span=s.id AND o.language=?1
                WHERE s.chapter=?2 ORDER BY s.start")?;
            let mut rows=query.query(params![language,chapter])?;
            let mut missing=Vec::new();
            for line in lines {
                let row=rows.next()?.context("Missing passage")?;
                ensure!(usize::try_from(row.get::<_,i64>(1)?)?==line.start && usize::try_from(row.get::<_,i64>(2)?)?==line.end && source.range(line.start,line.end)==Some(line.source) && !line.translation.trim().is_empty() && !line.translation.contains('\0'),"Passage changed");
                ensure!(row.get::<_,i64>(5)?==0 && row.get::<_,String>(6)?=="generated","Review stale or original passages first");
                if let Some(saved)=row.get::<_,Option<String>>(4)?.or(row.get(3)?) {
                    ensure!(saved==line.translation,"Existing translation differs");
                }else{
                    missing.push((row.get::<_,i64>(0)?,line.translation));
                }
            }
            ensure!(rows.next()?.is_none() && !missing.is_empty(),"No matching translation gaps");
            drop(rows);
            editor.backup(db)?;
            let mut add=db.prepare("INSERT INTO translations(span,language,generated,stale) VALUES (?,?,?,0)")?;
            let mut origin=db.prepare("INSERT INTO translation_origins(span,language,origin) VALUES (?,?,'generated') ON CONFLICT(span,language) DO NOTHING")?;
            for (span,text) in &missing {
                add.execute(params![span,language,text])?;
                origin.execute(params![span,language])?;
            }
            db.execute("UPDATE audio SET current=0 WHERE chapter=? AND version=?",params![chapter,language])?;
            db.execute("INSERT INTO settings(name,value) VALUES(?,?)",params![key,receipt])?;
            Ok(missing.len())
        })
    }
}
