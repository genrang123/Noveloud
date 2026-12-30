//! Connections and catalogs are separate from user choices and credential bytes.
use crate::{Access, Catalog, Provider, Voice};
use anyhow::{Context, Result, bail, ensure};
use reader_history::credentials::CredentialBackend;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

pub const PROVIDERS: [Provider; 5] = [
    Provider::ElevenLabs,
    Provider::MiniMax,
    Provider::OpenAI,
    Provider::Gemini,
    Provider::Compatible,
];
impl Provider {
    pub fn endpoint(self, custom: &str) -> Result<String> {
        match self {
            Self::ElevenLabs => Ok("https://api.elevenlabs.io".into()),
            Self::MiniMax => Ok("https://api.minimax.io".into()),
            Self::OpenAI => Ok("https://api.openai.com/v1".into()),
            Self::Gemini => Ok("https://generativelanguage.googleapis.com/v1beta".into()),
            Self::Compatible => {
                let u = url::Url::parse(custom.trim())
                    .ok()
                    .context("Invalid Base URL")?;
                let local = match u.host() {
                    Some(url::Host::Domain("localhost")) => true,
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    _ => false,
                };
                ensure!(
                    u.has_host()
                        && (u.scheme() == "https" || local && u.scheme() == "http")
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none(),
                    "Use HTTPS or localhost without credentials or query parameters"
                );
                Ok(u.as_str().trim_end_matches('/').into())
            }
        }
    }
    pub fn preferred(self) -> &'static str {
        match self {
            Self::ElevenLabs => "eleven_multilingual_v2",
            Self::MiniMax => "speech-2.8-hd",
            Self::OpenAI => "gpt-realtime-2.1-mini",
            Self::Gemini => "gemini-2.5-flash-preview-tts",
            Self::Compatible => "",
        }
    }
}

fn openai_voice(model: &str, voice: &str) -> bool {
    if crate::transport::is_realtime_model(model) {
        matches!(
            voice,
            "alloy"
                | "ash"
                | "ballad"
                | "coral"
                | "echo"
                | "sage"
                | "shimmer"
                | "verse"
                | "marin"
                | "cedar"
        )
    } else if model.starts_with("tts-1") {
        matches!(
            voice,
            "alloy" | "echo" | "fable" | "onyx" | "nova" | "shimmer"
        )
    } else {
        voice != "verse"
    }
}
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s != "."
        && s != ".."
        && s.chars().all(|c| c.is_alphanumeric() || "_.-:".contains(c))
}
#[derive(Clone, Debug)]
pub struct Source {
    pub id: i64,
    pub provider: Provider,
    pub name: String,
    pub base: String,
    pub model: String,
    pub manual: Option<i64>,
    pub active: bool,
}
impl Source {
    pub fn engine(&self) -> String {
        format!("tts:{}:{}", self.id, self.model)
    }
    pub fn access<'a>(&'a self, key: &'a str) -> Access<'a> {
        Access {
            provider: self.provider,
            base: &self.base,
            key,
            model: &self.model,
        }
    }
    pub fn label(&self) -> String {
        format!("{} · {}", self.name, self.model)
    }
    pub fn new(provider: Provider, name: &str, base: &str, model: &str) -> Result<Self> {
        ensure!(
            !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
            "Invalid connection name"
        );
        ensure!(model.is_empty() || valid_id(model), "Invalid model");
        Ok(Self {
            id: 0,
            provider,
            name: name.trim().into(),
            base: provider.endpoint(base)?,
            model: if model.is_empty() {
                provider.preferred()
            } else {
                model
            }
            .into(),
            manual: None,
            active: true,
        })
    }
}
#[derive(Clone, Debug)]
pub struct Slot {
    pub id: i64,
    pub label: String,
    pub verified: bool,
    pub stale: bool,
    pub exhausted: bool,
}
#[derive(Clone, Debug)]
pub struct Profile {
    pub voice: Voice,
    pub saved: bool,
    pub ai: bool,
    pub favorite: bool,
}
impl Profile {
    pub fn supports(&self, language: &str) -> bool {
        fn primary(x: &str) -> String {
            let s = x.split(['-', '_']).next().unwrap_or("").to_lowercase();
            if s == "cmn" { "zh".into() } else { s }
        }
        !language.is_empty()
            && self
                .voice
                .languages
                .iter()
                .any(|x| primary(x) == primary(language))
    }
}
pub struct Store(Connection);
impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let c = Connection::open(root.join("tts.sqlite3"))?;
        c.busy_timeout(Duration::from_secs(5))?;
        c.execute_batch("PRAGMA foreign_keys=ON;
  CREATE TABLE IF NOT EXISTS sources(id INTEGER PRIMARY KEY AUTOINCREMENT,provider INTEGER NOT NULL,name TEXT NOT NULL COLLATE NOCASE,base TEXT NOT NULL,model TEXT NOT NULL,manual INTEGER,active INTEGER NOT NULL DEFAULT 1);
  CREATE UNIQUE INDEX IF NOT EXISTS active_name ON sources(name) WHERE active=1;
  CREATE TABLE IF NOT EXISTS slots(id INTEGER PRIMARY KEY AUTOINCREMENT,source INTEGER NOT NULL REFERENCES sources,nonce TEXT NOT NULL UNIQUE, label TEXT NOT NULL,priority INTEGER NOT NULL,synced INTEGER,verified INTEGER NOT NULL DEFAULT 0,exhausted INTEGER NOT NULL DEFAULT 0);
  CREATE TABLE IF NOT EXISTS voices(source INTEGER NOT NULL REFERENCES sources,voice TEXT NOT NULL,data TEXT NOT NULL,saved INTEGER DEFAULT 0,ai INTEGER DEFAULT 1,favorite INTEGER DEFAULT 0,alias TEXT, PRIMARY KEY(source,voice));
  CREATE TABLE IF NOT EXISTS grants(slot INTEGER NOT NULL REFERENCES slots ON DELETE CASCADE,model TEXT NOT NULL,voice TEXT NOT NULL,PRIMARY KEY(slot,model,voice));
  CREATE TABLE IF NOT EXISTS catalog_paths(source INTEGER PRIMARY KEY REFERENCES sources,path TEXT NOT NULL);
  CREATE TABLE IF NOT EXISTS slot_models(slot INTEGER NOT NULL REFERENCES slots ON DELETE CASCADE,model TEXT NOT NULL,PRIMARY KEY(slot,model));
  CREATE TABLE IF NOT EXISTS profile_languages(source INTEGER NOT NULL,voice TEXT NOT NULL,languages TEXT NOT NULL,PRIMARY KEY(source,voice));
  CREATE TABLE IF NOT EXISTS last_used(engine TEXT,lang TEXT,voice TEXT,PRIMARY KEY(engine,lang));
  CREATE TABLE IF NOT EXISTS pending_deletes(target TEXT PRIMARY KEY);")?;
        Ok(Self(c))
    }
    pub fn sources(&self) -> Result<Vec<Source>> {
        let mut st = self
            .0
            .prepare("SELECT id,provider,name,base,model,manual,active FROM sources ORDER BY id")?;
        let mut out = vec![];
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let provider = *PROVIDERS
                .get(r.get::<_, u8>(1)? as usize)
                .context("Unknown TTS provider")?;
            let base = r.get::<_, String>(3)?;
            ensure!(provider.endpoint(&base)? == base, "Invalid service origin");
            out.push(Source {
                id: r.get(0)?,
                provider,
                name: r.get(2)?,
                base,
                model: r.get(4)?,
                manual: r.get(5)?,
                active: r.get(6)?,
            });
        }
        Ok(out)
    }
    pub fn source(&self, id: i64) -> Result<Source> {
        self.sources()?
            .into_iter()
            .find(|s| s.id == id && s.active)
            .context("TTS connection unavailable")
    }
    pub fn resolve(&self, engine: &str) -> Result<Source> {
        let (id, model) = engine
            .strip_prefix("tts:")
            .and_then(|v| v.split_once(':'))
            .context("Invalid TTS source")?;
        let mut s = self.source(id.parse()?)?;
        ensure!(valid_id(model), "Choose a TTS model");
        s.model = model.into();
        Ok(s)
    }
    pub fn slots(&self, id: i64) -> Result<Vec<Slot>> {
        let mut st=self.0.prepare("SELECT id,label,verified,coalesce(synced,0)<=unixepoch()-86400,exhausted FROM slots WHERE source=? ORDER BY priority,id")?;
        Ok(st
            .query_map([id], |r| {
                Ok(Slot {
                    id: r.get(0)?,
                    label: r.get(1)?,
                    verified: r.get(2)?,
                    stale: r.get(3)?,
                    exhausted: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Disconnect keeps the catalog. Count saved flags without loading voice metadata.
    pub fn saved_voice_count(&self, id: i64) -> Result<usize> {
        // Skip only integer zero. Decode malformed flags in the same order as profiles,
        // even if a legacy column stores a real or text zero.
        let mut stmt = self.0.prepare(
            "SELECT saved FROM voices
             WHERE source=? AND (saved IS NOT 0 OR typeof(saved) != 'integer')
             ORDER BY favorite DESC,rowid",
        )?;
        let mut rows = stmt.query([id])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += usize::from(row.get::<_, bool>(0)?);
        }
        Ok(count)
    }

    pub fn models(&self, s: &Source) -> Result<Vec<String>> {
        let mut stmt=self.0.prepare("SELECT DISTINCT m.model FROM slot_models m JOIN slots k ON m.slot=k.id WHERE k.source=? AND (? IS NULL OR k.id=?) ORDER BY m.model")?;
        Ok(stmt
            .query_map(params![s.id, s.manual, s.manual], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn profiles(&self, id: i64) -> Result<Vec<Profile>> {
        self.load_profiles(id, false)
    }
    pub fn saved_profiles(&self, id: i64) -> Result<Vec<Profile>> {
        self.load_profiles(id, true)
    }

    const PROFILE_BY_ID: &str = "SELECT data,saved,ai,favorite,alias,languages FROM voices
        LEFT JOIN profile_languages USING(source,voice)
        WHERE source=? AND voice=?";

    /// Read catalog metadata, including unsaved voices. This does not check synthesis grants.
    pub fn profile(&self, source: i64, voice: &str) -> Result<Option<Profile>> {
        let mut st = self.0.prepare(Self::PROFILE_BY_ID)?;
        let mut rows = st.query(params![source, voice])?;
        let profile = rows.next()?.map(Self::read_profile).transpose()?;
        // A corrupt row must not supply another voice's metadata or preview URL.
        Ok(profile.filter(|p| p.voice.id == voice))
    }

    fn load_profiles(&self, id: i64, saved_only: bool) -> Result<Vec<Profile>> {
        // Skip only explicit zeroes so malformed saved flags still reach the decoder.
        let mut st = self.0.prepare(
            "SELECT data,saved,ai,favorite,alias,languages FROM voices
             LEFT JOIN profile_languages USING(source,voice)
             WHERE source=?1 AND (NOT ?2 OR saved IS NOT 0)
             ORDER BY favorite DESC,voices.rowid",
        )?;
        let mut out = vec![];
        let mut rows = st.query(params![id, saved_only])?;
        while let Some(r) = rows.next()? {
            out.push(Self::read_profile(r)?);
        }
        Ok(out)
    }

    fn read_profile(r: &rusqlite::Row<'_>) -> Result<Profile> {
        let mut v: Voice = serde_json::from_str(&r.get::<_, String>(0)?)?;
        if let Some(alias) = r.get::<_, Option<String>>(4)? {
            v.name = alias;
        }
        if let Some(languages) = r.get::<_, Option<String>>(5)? {
            v.languages = serde_json::from_str(&languages)?;
        }
        Ok(Profile {
            voice: v,
            saved: r.get(1)?,
            ai: r.get(2)?,
            favorite: r.get(3)?,
        })
    }

    // SQLite preserves CROSS JOIN order. Filter slots first, then look up
    // each (slot, model) prefix in the grants primary key.
    const COMPATIBLE_GRANTS: &str = "SELECT DISTINCT g.voice FROM slots k CROSS JOIN grants g
        WHERE k.source=? AND g.slot=k.id AND g.model=? AND (? IS NULL OR k.id=?)";

    pub fn compatible(&self, s: &Source, language: &str, ai: bool) -> Result<Vec<Voice>> {
        let mut st = self.0.prepare(Self::COMPATIBLE_GRANTS)?;
        let allowed = st
            .query_map(params![s.id, s.model, s.manual, s.manual], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        Ok(self
            .profiles(s.id)?
            .into_iter()
            .filter(|p| {
                p.saved && (!ai || p.ai) && p.supports(language) && allowed.contains(&p.voice.id)
            })
            .map(|p| p.voice)
            .collect())
    }
    fn target(s: &Source, nonce: &str) -> String {
        format!(
            "Noveloud.TTS.{}.{nonce}.{:x}",
            s.id,
            Sha256::digest(s.base.as_bytes())
        )
    }
    pub fn secret(
        &self,
        vault: &impl CredentialBackend,
        s: &Source,
        slot: i64,
    ) -> Result<Zeroizing<String>> {
        let (nonce, anonymous): (String, bool) = self.0.query_row(
            "SELECT nonce,label='' FROM slots WHERE source=? AND id=?",
            params![s.id, slot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if anonymous && s.provider == Provider::Compatible {
            return Ok(Zeroizing::new(String::new()));
        }
        let bytes = Zeroizing::new(
            vault
                .read(&Self::target(s, &nonce))?
                .context("Missing TTS key")?,
        );
        Ok(Zeroizing::new(
            String::from_utf8(bytes.to_vec())
                .ok()
                .context("Invalid TTS key")?,
        ))
    }
    pub fn connect(
        &mut self,
        vault: &impl CredentialBackend,
        mut s: Source,
        key: &str,
        catalog: Catalog,
    ) -> Result<Source> {
        ensure!(
            key.len() <= 2400
                && !key.chars().any(char::is_whitespace)
                && !key.chars().any(char::is_control)
                && (s.provider == Provider::Compatible || !key.is_empty()),
            "Enter one API key"
        );
        ensure!(s.provider.endpoint(&s.base)? == s.base, "Invalid origin");
        if s.id == 0
            && (s.model.is_empty()
                || (!catalog.models.is_empty() && !catalog.models.contains(&s.model)))
        {
            s.model = catalog
                .models
                .iter()
                .find(|x| valid_id(x))
                .cloned()
                .unwrap_or_default()
        }
        if s.id != 0 {
            for slot in self.slots(s.id)? {
                ensure!(
                    self.secret(vault, &s, slot.id)?.as_str() != key,
                    "Key already added"
                )
            }
        }
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if s.id == 0 {
            tx.execute(
                "INSERT INTO sources(provider,name,base,model) VALUES(?,?,?,?)",
                params![s.provider as u8, s.name, s.base, s.model],
            )?;
            s.id = tx.last_insert_rowid();
        } else {
            ensure!(
                tx.execute(
                    "UPDATE sources SET active=1 WHERE id=? AND base=? AND provider=? AND model=?",
                    params![s.id, s.base, s.provider as u8, s.model]
                )? == 1,
                "Connection changed"
            )
        }
        let nonce: String = tx.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
        let label = if key.is_empty() {
            String::new()
        } else if key.len() < 10 {
            "••••".into()
        } else {
            format!(
                "•••• {}",
                key.chars()
                    .skip(key.chars().count().saturating_sub(4))
                    .collect::<String>()
            )
        };
        tx.execute(
            "INSERT INTO slots(source,nonce,label,priority) VALUES(?,?,?,1)",
            params![s.id, nonce, label],
        )?;
        let slot = tx.last_insert_rowid();
        Self::publish(&tx, &s, slot, &catalog)?;
        let target = Self::target(&s, &nonce);
        if !key.is_empty() {
            vault.write(&target, &s.name, key.as_bytes())?;
        }
        if let Err(e) = tx.commit() {
            if !key.is_empty() {
                let _ = vault.delete(&target);
            }
            return Err(e.into());
        }
        s.active = true;
        Ok(s)
    }
    fn upsert(c: &Connection, s: &Source, v: &Voice, saved: bool) -> Result<()> {
        ensure!(
            valid_id(&v.id) && !v.name.trim().is_empty(),
            "Invalid voice metadata"
        );
        let mut clean = v.clone();
        if clean
            .preview_url
            .as_ref()
            .is_some_and(|u| u.contains(['?', '#', '@']) || !u.starts_with("https://"))
        {
            clean.preview_url = None;
        }
        c.execute("INSERT INTO voices(source,voice,data,saved) VALUES(?,?,?,?) ON CONFLICT(source,voice) DO UPDATE SET data=excluded.data,saved=max(saved,excluded.saved)",params![s.id,v.id,serde_json::to_string(&clean)?,saved])?;
        Ok(())
    }
    fn publish(c: &Connection, s: &Source, slot: i64, cat: &Catalog) -> Result<()> {
        ensure!(c.execute("UPDATE slots SET synced=unixepoch(),verified=? WHERE id=? AND source=? AND EXISTS(SELECT 1 FROM sources WHERE id=? AND active=1 AND model=?)",params![cat.verified,slot,s.id,s.id,s.model])?==1,"Connection changed");
        let mut models = cat
            .models
            .iter()
            .filter(|m| valid_id(m))
            .collect::<std::collections::BTreeSet<_>>();
        if cat.models.is_empty() && valid_id(&s.model) {
            models.insert(&s.model);
        }
        ensure!(models.len() <= 512, "Too many speech models");
        c.execute("DELETE FROM slot_models WHERE slot=?", [slot])?;
        for model in &models {
            c.execute("INSERT INTO slot_models VALUES(?,?)", params![slot, model])?;
        }
        if s.provider != Provider::Compatible || !cat.voices.is_empty() {
            c.execute("DELETE FROM grants WHERE slot=?", [slot])?;
        } else if !cat.models.is_empty() {
            c.execute("DELETE FROM grants WHERE slot=? AND model NOT IN (SELECT model FROM slot_models WHERE slot=?)",[slot,slot])?;
        }
        let mut grant = c.prepare("INSERT OR IGNORE INTO grants VALUES(?,?,?)")?;
        for v in &cat.voices {
            Self::upsert(c, s, v, false)?;
            for model in &models {
                if s.provider == Provider::OpenAI && !openai_voice(model, &v.id) {
                    continue;
                }
                grant.execute(params![slot, model, v.id])?;
            }
        }
        Ok(())
    }
    pub fn sync(&mut self, s: &Source, slot: i64, cat: &Catalog) -> Result<()> {
        let tx = self.0.transaction()?;
        Self::publish(&tx, s, slot, cat)?;
        tx.commit()?;
        Ok(())
    }
    pub fn import(&mut self, s: &Source, voices: &[Voice]) -> Result<()> {
        ensure!(
            s.provider == Provider::Compatible && valid_id(&s.model),
            "Specify the server model first"
        );
        let tx = self.0.transaction()?;
        for v in voices {
            Self::upsert(&tx, s, v, true)?;
            tx.execute(
                "INSERT OR IGNORE INTO grants SELECT id,?,? FROM slots WHERE source=? AND id=coalesce(?,(SELECT id FROM slots WHERE source=? ORDER BY priority,id LIMIT 1))",
                params![s.model, v.id, s.id,s.manual,s.id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn save(&mut self, id: i64, voices: &[String], saved: bool) -> Result<()> {
        let tx = self.0.transaction()?;
        for v in voices {
            ensure!(
                tx.execute(
                    "UPDATE voices SET saved=? WHERE source=? AND voice=?",
                    params![saved, id, v]
                )? == 1,
                "Voice unavailable"
            )
        }
        tx.commit()?;
        Ok(())
    }
    pub fn edit(
        &mut self,
        id: i64,
        voice: &str,
        alias: &str,
        languages: &str,
        favorite: bool,
        ai: bool,
    ) -> Result<()> {
        ensure!(
            !alias.trim().is_empty() && alias.len() <= 256 && !alias.chars().any(char::is_control),
            "Invalid voice name"
        );
        let tags = languages
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        ensure!(
            tags.len() <= 128
                && tags.iter().all(|s| s.len() < 40
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))),
            "Invalid language code"
        );
        let tx = self.0.transaction()?;
        let original: Voice = serde_json::from_str(&tx.query_row(
            "SELECT data FROM voices WHERE source=? AND voice=?",
            params![id, voice],
            |r| r.get::<_, String>(0),
        )?)?;
        if tags.is_empty() || original.languages == tags {
            tx.execute(
                "DELETE FROM profile_languages WHERE source=? AND voice=?",
                params![id, voice],
            )?;
        } else {
            tx.execute(
                "INSERT OR REPLACE INTO profile_languages VALUES(?,?,?)",
                params![id, voice, serde_json::to_string(&tags)?],
            )?;
        }
        ensure!(
            tx.execute(
                "UPDATE voices SET alias=?,favorite=?,ai=? WHERE source=? AND voice=?",
                params![alias.trim(), favorite, ai, id, voice]
            )? == 1,
            "Voice unavailable"
        );
        tx.commit()?;
        Ok(())
    }
    pub fn select(&mut self, id: i64, manual: Option<i64>, first: Option<i64>) -> Result<()> {
        let tx = self.0.transaction()?;
        for k in [manual, first].into_iter().flatten() {
            ensure!(
                tx.query_row(
                    "SELECT count(*) FROM slots WHERE source=? AND id=?",
                    params![id, k],
                    |r| r.get::<_, i64>(0)
                )? == 1,
                "Key missing"
            )
        }
        tx.execute(
            "UPDATE sources SET manual=? WHERE id=?",
            params![manual, id],
        )?;
        if let Some(k) = first {
            tx.execute(
                "UPDATE slots SET priority=(id!=?) WHERE source=?",
                params![k, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn eligible(&self, s: &Source, voices: &[String]) -> Result<Vec<i64>> {
        let mut keys = vec![];
        let mut authorized = false;
        for k in self.slots(s.id)? {
            if s.manual.is_some_and(|id| id != k.id) {
                continue;
            }
            let mut ok = true;
            for v in voices {
                if !self.0.query_row(
                    "SELECT EXISTS(SELECT 1 FROM grants WHERE slot=? AND model=? AND voice=?)",
                    params![k.id, s.model, v],
                    |r| r.get::<_, bool>(0),
                )? {
                    ok = false;
                    break;
                }
            }
            if ok {
                authorized = true;
                if !k.exhausted {
                    keys.push(k.id)
                }
            }
        }
        if !authorized {
            bail!(crate::Failure::MissingVoice)
        }
        if keys.is_empty() {
            bail!(crate::Failure::Quota)
        }
        Ok(keys)
    }
    pub fn remove_slot(
        &mut self,
        vault: &impl CredentialBackend,
        s: &Source,
        slot: i64,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let nonce:String=tx.query_row("SELECT nonce FROM slots WHERE label!='' AND id=? AND source=? AND (SELECT count(*) FROM slots WHERE source=?)>1",params![slot,s.id,s.id],|r|r.get(0)).optional()?.context("Disconnect to remove the last key")?;
        ensure!(s.manual != Some(slot), "Select another key first");
        tx.execute(
            "INSERT OR IGNORE INTO pending_deletes VALUES(?)",
            [Self::target(s, &nonce)],
        )?;
        tx.execute("DELETE FROM slots WHERE id=?", [slot])?;
        tx.commit()?;
        self.cleanup(vault)
    }
    pub fn catalog_path(&self, id: i64) -> Result<String> {
        Ok(self
            .0
            .query_row("SELECT path FROM catalog_paths WHERE source=?", [id], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_default())
    }
    pub fn probe(&self, s: &Source, key: &str, path: Option<&str>) -> Result<Catalog> {
        use crate::transport::discovery;
        let access = s.access(key);
        if s.provider == Provider::Compatible {
            let path = path.map(str::to_owned).unwrap_or(self.catalog_path(s.id)?);
            if !path.is_empty() {
                let options = discovery::CompatibleDiscoveryOptions {
                    custom_voices_path: Some(path),
                    ..Default::default()
                };
                return Ok(discovery::probe_compatible_catalog(&access, &options, None)?.catalog);
            }
        }
        if s.provider == Provider::Gemini {
            return Ok(
                discovery::probe_gemini_catalog(&access, &Default::default(), None)?.catalog,
            );
        }
        Ok(crate::transport::probe(&access)?)
    }
    pub fn publish_all(
        &mut self,
        old: &Source,
        s: &Source,
        results: &[(i64, Catalog)],
        path: Option<&str>,
    ) -> Result<()> {
        ensure!(!results.is_empty() && s.id == old.id, "Missing key");
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE sources SET model=? WHERE id=? AND model=? AND active=1",
                params![s.model, s.id, old.model]
            )? == 1,
            "Connection changed"
        );
        if let Some(path) = path {
            ensure!(s.provider == Provider::Compatible, "Invalid catalog");
            if !path.is_empty() {
                crate::transport::discovery::validate_compatible_voices_path(path)?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO catalog_paths VALUES(?,?)",
                params![s.id, path],
            )?;
        }
        for (slot, cat) in results {
            Self::publish(&tx, s, *slot, cat)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Refresh a stale connection on first use. A slow page cannot overwrite a
    /// catalog published by manual sync, reconnection or a model change.
    pub fn refresh_due(&self, root: &Path, s: &Source) -> Result<()> {
        #[cfg(windows)]
        {
            if !self.slots(s.id)?.iter().any(|slot| slot.stale) {
                return Ok(());
            }
            use std::collections::HashSet;
            use std::path::PathBuf;
            use std::sync::{LazyLock, Mutex};
            static SYNCING: LazyLock<Mutex<HashSet<(PathBuf, i64)>>> =
                LazyLock::new(Default::default);
            let root = root.to_owned();
            let s = self.source(s.id)?;
            let id = (root.clone(), s.id);
            if !SYNCING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone())
            {
                return Ok(());
            }
            std::thread::spawn(move || {
                let _ = (|| -> Result<()> {
                    let mut db = Self::open(&root)?;
                    let mut pages = Vec::new();
                    for slot in db.slots(s.id)?.iter().filter(|k| k.stale) {
                        let key = db.secret(
                            &reader_history::credentials::WindowsCredentialManager,
                            &s,
                            slot.id,
                        )?;
                        let cat = db.probe(&s, &key, None)?;
                        pages.push((slot.id, cat));
                    }
                    let tx =
                        db.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    for (slot, cat) in pages {
                        let stale=tx.query_row("SELECT coalesce(synced,0)<=unixepoch()-86400 FROM slots WHERE source=? AND id=?",params![s.id,slot],|r|r.get::<_,bool>(0))?;
                        if stale {
                            Self::publish(&tx, &s, slot, &cat)?;
                        }
                    }
                    tx.commit()?;
                    Ok(())
                })();
                SYNCING
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
            });
        }
        Ok(())
    }
    pub fn quota(&self, id: i64, exhausted: bool) -> Result<()> {
        self.0.execute(
            "UPDATE slots SET exhausted=? WHERE id=?",
            params![exhausted, id],
        )?;
        Ok(())
    }
    pub fn remembered_voice(&self, engine: &str, language: &str) -> Result<String> {
        Ok(self
            .0
            .query_row(
                "SELECT voice FROM last_used WHERE engine=? AND lang=?",
                params![engine, language],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }
    pub fn remember(&self, engine: &str, language: &str, voice: &str) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO last_used VALUES(?,?,?)",
            params![engine, language, voice],
        )?;
        Ok(())
    }
    pub fn last(&self, lang: &str) -> Result<Option<(String, String)>> {
        Ok(self.0.query_row("SELECT l.engine,coalesce((SELECT voice FROM last_used WHERE engine=l.engine AND lang=?),'') FROM last_used l ORDER BY rowid DESC LIMIT 1",[lang],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
    }
    pub fn disconnect(&mut self, vault: &impl CredentialBackend, s: &Source) -> Result<()> {
        let tx = self.0.transaction()?;
        let nonces = tx
            .prepare("SELECT nonce FROM slots WHERE source=? AND label!=''")?
            .query_map([s.id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for n in nonces {
            tx.execute(
                "INSERT OR IGNORE INTO pending_deletes VALUES(?)",
                [Self::target(s, &n)],
            )?;
        }
        tx.execute("DELETE FROM slots WHERE source=?", [s.id])?;
        tx.execute("UPDATE sources SET active=0,manual=NULL WHERE id=?", [s.id])?;
        tx.commit()?;
        self.cleanup(vault)
    }
    pub fn cleanup(&self, vault: &impl CredentialBackend) -> Result<()> {
        let targets = self
            .0
            .prepare("SELECT target FROM pending_deletes")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for t in targets {
            ensure!(t.starts_with("Noveloud.TTS."), "Invalid credential target");
            vault.delete(&t)?;
            self.0
                .execute("DELETE FROM pending_deletes WHERE target=?", [t])?;
        }
        Ok(())
    }
}
