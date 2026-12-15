use crate::{DemoVersions, Mutation, check_integrity, files::*, output, setting};
use anyhow::{Context, Result, ensure};
use rusqlite::TransactionBehavior;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Seek, SeekFrom},
    path::PathBuf,
    time::UNIX_EPOCH,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportScope {
    All,
    Volume(i64),
}

impl DemoVersions {
    /// Store a Python-compatible `.previous` snapshot of a verified demo MP3 export.
    /// The live file and live receipt remain available. `None` means there is no live receipt.
    pub fn archive_export(
        &self,
        expected_project_run: i64,
        language: &str,
        scope: ExportScope,
    ) -> Result<Mutation<Option<PathBuf>>> {
        ensure!(
            matches!(language, "en" | "vi")
                || (self.native.is_some()
                    && matches!(
                        language,
                        "original"
                            | "zh"
                            | "ja"
                            | "ko"
                            | "fr"
                            | "de"
                            | "es"
                            | "it"
                            | "pt"
                            | "ru"
                            | "hi"
                            | "th"
                            | "id"
                    )),
            "Unsupported archive edition"
        );
        let (scope_key, stem) = match scope {
            ExportScope::All => ("all".into(), "toan-bo".into()),
            ExportScope::Volume(volume) => {
                ensure!((1..=9_999).contains(&volume), "Invalid export volume");
                (volume.to_string(), format!("tap-{volume:04}"))
            }
        };
        let session = self.session(true)?;
        let mut db = session.active_database(expected_project_run, true, false)?;
        let Some(raw) = setting(&db, &format!("audio_export:{language}:{scope_key}"))? else {
            return Ok(Mutation::unchanged(None));
        };
        let mut receipt: serde_json::Map<String, Value> = serde_json::from_str(&raw)?;
        ensure!(
            !receipt
                .get("stale")
                .is_some_and(|v| v != &Value::Bool(false)),
            "Live export is stale or has an invalid receipt"
        );
        let expected_stamp: (u64, i64) = serde_json::from_value(
            receipt
                .get("file")
                .context("Missing export file stamp")?
                .clone(),
        )?;
        let pairs: Vec<(i64, String)> = serde_json::from_value(
            receipt
                .get("chapters")
                .context("Missing export chapters")?
                .clone(),
        )?;
        ensure!(
            !pairs.is_empty()
                && pairs
                    .iter()
                    .all(|(chapter, fingerprint)| *chapter > 0 && !fingerprint.is_empty()),
            "Invalid export chapters"
        );
        let digest = receipt
            .get("sha256")
            .and_then(Value::as_str)
            .filter(|value| valid_digest(value))
            .context("Missing or invalid export digest")?
            .to_owned();
        let filename = format!("{stem}.mp3");
        let archive_name = format!("{stem}-{}.mp3", &digest[..16]);
        let audio = output(&session.root, expected_project_run).join("audio");
        directory(&audio)?;
        let edition = audio.join(language);
        directory(&edition)?;
        let live_path = edition.join(&filename);
        let mut live = open_file(&live_path)?;
        ensure!(
            expected_stamp.0 > 0
                && file_stamp(&live)? == expected_stamp
                && sha256(&mut live)? == digest,
            "Live export differs from receipt"
        );
        let previous = edition.join(".previous");
        let destination = previous.join(&archive_name);
        let key = format!("audio_export:__previous__:{language}:{scope_key}");
        let mut archived_stamp = None;
        if metadata(&previous)?.is_some() {
            directory(&previous)?;
            if metadata(&destination)?.is_some() {
                let archived = open_file(&destination)?;
                ensure!(
                    sha256(&archived)? == digest,
                    "Archive name is occupied by different content"
                );
                let stamp = file_stamp(&archived)?;
                if let Some(old) =
                    setting(&db, &key)?.and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    && old["archive_name"] == archive_name
                    && old["sha256"] == digest
                    && old["version"] == language
                    && old["scope"] == scope_key
                    && old["filename"] == filename
                    && old["file"] == json!(stamp)
                    && old["chapters"] == json!(pairs)
                {
                    return Ok(Mutation::unchanged(Some(destination)));
                }
                archived_stamp = Some(stamp);
            }
        }
        let backup = session.backup(expected_project_run, &db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stamp = if let Some(stamp) = archived_stamp {
            stamp
        } else {
            create_directory(&previous)?;
            let mut temp = tempfile::Builder::new()
                .prefix(".archiving-native-")
                .tempfile_in(&previous)?;
            live.seek(SeekFrom::Start(0))?;
            ensure!(
                io::copy(&mut live, &mut temp)? == expected_stamp.0
                    && file_stamp(&live)? == expected_stamp,
                "Export was modified during archival"
            );
            temp.as_file().sync_all()?;
            temp.rewind()?;
            ensure!(
                sha256(temp.as_file_mut())? == digest,
                "Archived export digest differs from receipt"
            );
            drop(temp.persist_noclobber(&destination)?);
            sync_directory(&previous)?;
            let published = open_file(&destination)?;
            ensure!(
                sha256(&published)? == digest,
                "Published archive digest differs from receipt"
            );
            file_stamp(&published)?
        };
        // Match the Python reader's previous receipt format. Keep content-addressed
        // older files so a rollback or an interrupted transaction cannot break them.
        let archived_at: String =
            tx.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
                row.get(0)
            })?;
        for key in [
            "stale",
            "purpose",
            "chapter_provenance",
            "commercial_manifest",
        ] {
            receipt.remove(key);
        }
        receipt.insert("version".into(), json!(language));
        receipt.insert("scope".into(), json!(scope_key));
        receipt.insert("filename".into(), json!(filename));
        receipt.insert("archive_name".into(), json!(archive_name));
        receipt.insert("file".into(), json!(stamp));
        receipt.insert("sha256".into(), json!(digest));
        receipt.insert("archived_at".into(), json!(archived_at));
        receipt.insert(
            "reason".into(),
            json!(if self.native.is_some() {
                "native archive"
            } else {
                "native demo archive"
            }),
        );
        tx.execute("INSERT INTO settings(name,value) VALUES (?,?) ON CONFLICT(name) DO UPDATE SET value=excluded.value", (key, serde_json::to_string(&receipt)?))?;
        check_integrity(&tx)?;
        tx.commit()?;
        Ok(Mutation::changed(Some(destination), backup))
    }
}

fn file_stamp(file: &File) -> Result<(u64, i64)> {
    let meta = file.metadata()?;
    let modified = meta.modified()?.duration_since(UNIX_EPOCH)?;
    Ok((meta.len(), i64::try_from(modified.as_nanos())?))
}
