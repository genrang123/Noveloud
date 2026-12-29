//! Keep user presets separate from all pre-existing worker stores.
use super::{
    casting::{self, Traits},
    jobs::{self, ContextJob, OMNI_LOCAL, Outcome},
    local::Casting,
};
use anyhow::{Context, Result, ensure};
use reader_speech::{
    CANONICAL_SUPPORTED_LANGUAGES, CreateUserPresetRequest, PresetLockCheck, PresetLockStatus,
    PresetMutationOp, PresetSamplesSummary, PresetStore, UpdateUserPresetRequest, UserPreset,
    Voice, VoiceEmotion, validate_preset_name,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    thread,
    time::Duration,
};

const MAX_TRAITS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_WAV_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TONE_LEN: usize = 1024;
const MAX_GENDER_LEN: usize = 32;
const MAX_AGE_LEN: usize = 32;
const MAX_PREVIEW_TEXT_BYTES: usize = 4096;

/// Separate optional JSON file storing v43 per-local-voice metadata (`age`, `favorite`, `ai_enabled`).
pub const LOCAL_VOICE_META_FILE: &str = "local-voice-meta.json";

/// Canonical gender keys stored in `voice-traits.json` (`casting::Traits.gender`).
pub const PROFILE_GENDERS: [&str; 4] = ["", "female", "male", "neutral"];

/// Canonical age keys stored in `local-voice-meta.json`.
pub const PROFILE_AGES: [&str; 5] = ["", "young", "adult", "middle_aged", "older"];

/// Optional voice quality tag descriptor (Q34: age, timbre, manner).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToneTag {
    pub key: &'static str,
    pub en: &'static str,
    pub vi: &'static str,
}

/// Ordered Q34 quality tags matching `ui/voice-profiles.slint`.
pub const TONE_TAGS: [ToneTag; 14] = [
    // Age
    ToneTag {
        key: "young",
        en: "Young",
        vi: "Trẻ",
    },
    ToneTag {
        key: "middle_aged",
        en: "Middle-aged",
        vi: "Trung niên",
    },
    ToneTag {
        key: "older",
        en: "Older",
        vi: "Lớn tuổi",
    },
    // Timbre
    ToneTag {
        key: "clear",
        en: "Clear",
        vi: "Trong trẻo",
    },
    ToneTag {
        key: "warm",
        en: "Warm",
        vi: "Ấm",
    },
    ToneTag {
        key: "deep",
        en: "Deep",
        vi: "Trầm",
    },
    ToneTag {
        key: "full",
        en: "Full",
        vi: "Dày",
    },
    ToneTag {
        key: "soft",
        en: "Soft",
        vi: "Nhẹ",
    },
    ToneTag {
        key: "bright",
        en: "Bright",
        vi: "Sáng",
    },
    // Manner
    ToneTag {
        key: "gentle",
        en: "Gentle",
        vi: "Nhẹ nhàng",
    },
    ToneTag {
        key: "calm",
        en: "Calm",
        vi: "Điềm tĩnh",
    },
    ToneTag {
        key: "cheerful",
        en: "Cheerful",
        vi: "Tươi sáng",
    },
    ToneTag {
        key: "strong",
        en: "Strong",
        vi: "Mạnh mẽ",
    },
    ToneTag {
        key: "storytelling",
        en: "Storytelling",
        vi: "Kể chuyện",
    },
];

fn default_ai_enabled() -> bool {
    true
}

/// Optional persisted v43 metadata per local voice ID (`local-voice-meta.json`).
/// Kept separate from `voice-traits.json` so 42 traits and `casting::Traits` stay unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalVoiceMeta {
    #[serde(default)]
    pub age: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default = "default_ai_enabled")]
    pub ai_enabled: bool,
}

impl Default for LocalVoiceMeta {
    fn default() -> Self {
        Self {
            age: String::new(),
            favorite: false,
            ai_enabled: true,
        }
    }
}

impl LocalVoiceMeta {
    pub fn is_default(&self) -> bool {
        self.age.is_empty() && !self.favorite && self.ai_enabled
    }
}

/// Combined read-only view of one user voice profile (`PresetStore` + `voice-traits.json` + `local-voice-meta.json`).
#[derive(Debug, Clone)]
pub struct ProfileRecord {
    pub preset: UserPreset,
    pub traits: Traits,
    pub meta: LocalVoiceMeta,
}

/// Display-only profile. Open the full record with `get_profile` before editing.
pub struct ProfileSummary {
    pub voice: Voice,
    pub samples: PresetSamplesSummary,
    pub traits: Traits,
    pub meta: LocalVoiceMeta,
}

/// Editable voice profile payload (42 Q11/Q21/Q34 + v43 V12 local metadata).
#[derive(Debug, Clone)]
pub struct ProfileDraft {
    pub name: String,
    pub gender: String,
    pub age: String,
    pub tone: String,
    pub language: String,
    pub supported_languages: Vec<String>,
    pub favorite: bool,
    pub ai_enabled: bool,
    pub neutral_wav: Option<PathBuf>,
    pub happy_wav: Option<PathBuf>,
    pub sad_wav: Option<PathBuf>,
    pub angry_wav: Option<PathBuf>,
    pub remove_emotions: Vec<VoiceEmotion>,
}

impl Default for ProfileDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            gender: String::new(),
            age: String::new(),
            tone: String::new(),
            language: String::new(),
            supported_languages: Vec::new(),
            favorite: false,
            ai_enabled: true,
            neutral_wav: None,
            happy_wav: None,
            sad_wav: None,
            angry_wav: None,
            remove_emotions: Vec::new(),
        }
    }
}

/// Shared across Native processes. Hold for the whole lifetime of the worker.
pub fn lease(root: &Path, exclusive: bool) -> Result<File> {
    fs::create_dir_all(root)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("native-voices.lock"))?;
    if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
    .context("Native voice store is busy")?;
    Ok(file)
}

struct References<'a> {
    root: &'a Path,
    draft: &'a str,
}
impl PresetLockCheck for References<'_> {
    fn check_preset_mutation(
        &self,
        id: &str,
        related: &[String],
        op: PresetMutationOp,
    ) -> Result<PresetLockStatus> {
        let mut ids = related.to_vec();
        ids.push(id.into());
        let assigned =
            |s: &str| -> Result<bool> { Ok(jobs::roles(s)?.values().any(|v| ids.contains(v))) };
        let busy = || PresetLockStatus::InUse {
            reason: match op {
                PresetMutationOp::Delete => {
                    "Remove saved voice assignments before archiving".to_owned()
                }
                PresetMutationOp::Update => {
                    "Remove saved voice assignments before modifying voice audio or name".to_owned()
                }
            },
        };
        if assigned(self.draft)? || reader_storage::voice_in_use(&self.root.join("Books"), &ids)? {
            return Ok(busy());
        }
        let collections = self.root.join("Migrations");
        if collections.try_exists()? {
            for item in fs::read_dir(collections)? {
                let item = item?;
                if item.file_name().to_string_lossy().len() == 24
                    && reader_storage::voice_in_use(&item.path().join("Books"), &ids)?
                {
                    return Ok(busy());
                }
            }
        }
        let folder = self.root.join("casting");
        if folder.try_exists()? {
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                if !entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                {
                    continue;
                }
                ensure!(
                    entry.file_type()?.is_file() && entry.metadata()?.len() < 1024 * 1024,
                    "Invalid saved cast"
                );
                let file = File::open(entry.path())?;
                let cast: Casting = serde_json::from_reader(BufReader::new(file))?;
                if ids.iter().any(|v| v == cast.voice.trim()) || assigned(&cast.speakers)? {
                    return Ok(busy());
                }
            }
        }
        Ok(PresetLockStatus::Available)
    }
}

pub fn inspect(root: &Path, id: &str) -> Result<(String, String)> {
    let _lease = lease(root, false)?;
    let preset = PresetStore::new(root.join("voices"))?.get_user_preset(id)?;
    Ok((preset.label, preset.revision))
}

pub fn archive(root: &Path, id: &str, revision: &str, draft: &str) -> Result<PathBuf> {
    ensure!(!revision.is_empty(), "Select the voice again");
    let _lease = lease(root, true)?;
    let result = PresetStore::new(root.join("voices"))?.delete_user_preset(
        id,
        Some(revision),
        &References { root, draft },
    )?;
    let _ = remove_traits_if_present_locked(root, id);
    let _ = remove_local_meta_if_present_locked(root, id);
    Ok(result.archived_to)
}

pub fn gender_to_index(raw: &str) -> i32 {
    match raw.trim().to_lowercase().as_str() {
        "female" | "nữ" | "nu" => 1,
        "male" | "nam" => 2,
        "neutral" | "other" | "nonbinary" | "trung tính" | "trung tinh" => 3,
        _ => 0,
    }
}

pub fn gender_from_index(idx: i32) -> &'static str {
    PROFILE_GENDERS.get(idx as usize).copied().unwrap_or("")
}

pub fn gender_label(code: &str, vi: bool) -> &'static str {
    match gender_to_index(code) {
        1 => {
            if vi {
                "Nữ"
            } else {
                "Female"
            }
        }
        2 => {
            if vi {
                "Nam"
            } else {
                "Male"
            }
        }
        3 => {
            if vi {
                "Trung tính"
            } else {
                "Neutral"
            }
        }
        _ => "",
    }
}

pub fn age_to_index(raw: &str) -> i32 {
    match raw.trim().to_lowercase().as_str() {
        "young" | "youth" | "trẻ" | "tre" => 1,
        "adult" | "mature" | "trưởng thành" | "truong thanh" => 2,
        "middle_aged" | "middle-aged" | "middle aged" | "trung niên" | "trung nien" => 3,
        "older" | "old" | "senior" | "lớn tuổi" | "lon tuoi" => 4,
        _ => 0,
    }
}

pub fn age_from_index(idx: i32) -> &'static str {
    PROFILE_AGES.get(idx as usize).copied().unwrap_or("")
}

pub fn age_label(code: &str, vi: bool) -> &'static str {
    match age_to_index(code) {
        1 => {
            if vi {
                "Trẻ"
            } else {
                "Young"
            }
        }
        2 => {
            if vi {
                "Trưởng thành"
            } else {
                "Adult"
            }
        }
        3 => {
            if vi {
                "Trung niên"
            } else {
                "Middle-aged"
            }
        }
        4 => {
            if vi {
                "Lớn tuổi"
            } else {
                "Older"
            }
        }
        _ => "",
    }
}

/// Read-only fallback age from existing 42 tone tags or structured OmniVoice `Labels: age=...`.
pub fn infer_age(traits: &Traits, description: &str) -> String {
    let (flags, _) = parse_tone(&traits.tone);
    if flags.first().copied().unwrap_or(false) {
        return "young".to_owned();
    }
    if flags.get(1).copied().unwrap_or(false) {
        return "middle_aged".to_owned();
    }
    if flags.get(2).copied().unwrap_or(false) {
        return "older".to_owned();
    }
    if let Some((_, after)) = description.split_once("Labels:") {
        let segment = after.split('.').next().unwrap_or(after);
        for pair in segment.split(';') {
            let Some((key, val)) = pair.split_once('=') else {
                continue;
            };
            if key.trim().eq_ignore_ascii_case("age") {
                let canonical = age_from_index(age_to_index(val));
                if !canonical.is_empty() {
                    return canonical.to_owned();
                }
            }
        }
    }
    String::new()
}

/// Resolves the effective age for a local voice ID (explicit `local-voice-meta.json` wins over inference).
pub fn resolved_age(
    catalog: &BTreeMap<String, LocalVoiceMeta>,
    voice_id: &str,
    traits: &Traits,
    description: &str,
) -> String {
    if let Some(meta) = catalog.get(voice_id) {
        meta.age.clone()
    } else {
        infer_age(traits, description)
    }
}

fn find_tone_tag(token: &str) -> Option<usize> {
    let needle = token.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    TONE_TAGS.iter().position(|tag| {
        tag.key.eq_ignore_ascii_case(&needle)
            || tag.en.eq_ignore_ascii_case(&needle)
            || tag.vi.to_lowercase() == needle
    })
}

/// Formats selected Q34 tags and optional free-form description into a single `Traits.tone` string.
pub fn compose_tone(flags: &[bool], note: &str) -> String {
    let tags: Vec<&str> = TONE_TAGS
        .iter()
        .enumerate()
        .filter_map(|(i, tag)| flags.get(i).copied().unwrap_or(false).then_some(tag.en))
        .collect();
    let clean_note = note.trim();
    match (tags.is_empty(), clean_note.is_empty()) {
        (true, true) => String::new(),
        (false, true) => tags.join(", "),
        (true, false) => clean_note.to_owned(),
        (false, false) => format!("{} · {}", tags.join(", "), clean_note),
    }
}

/// Parses a `Traits.tone` string back into `(14 tag flags, free-form note)` losslessly.
pub fn parse_tone(raw: &str) -> (Vec<bool>, String) {
    let mut flags = vec![false; TONE_TAGS.len()];
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (flags, String::new());
    }
    if let Some((left, right)) = trimmed.split_once(" · ") {
        let parts: Vec<&str> = left
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() && parts.iter().all(|part| find_tone_tag(part).is_some()) {
            for part in parts {
                if let Some(i) = find_tone_tag(part) {
                    flags[i] = true;
                }
            }
            return (flags, right.trim().to_owned());
        }
    }
    let parts: Vec<&str> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !parts.is_empty() && parts.iter().all(|part| find_tone_tag(part).is_some()) {
        for part in parts {
            if let Some(i) = find_tone_tag(part) {
                flags[i] = true;
            }
        }
        return (flags, String::new());
    }
    (flags, trimmed.to_owned())
}

/// Renders `Traits.tone` using localized tag labels for library display.
pub fn tone_summary(raw: &str, vi: bool) -> String {
    let (flags, note) = parse_tone(raw);
    let tags: Vec<&str> = TONE_TAGS
        .iter()
        .enumerate()
        .filter_map(|(i, tag)| {
            flags
                .get(i)
                .copied()
                .unwrap_or(false)
                .then_some(if vi { tag.vi } else { tag.en })
        })
        .collect();
    match (tags.is_empty(), note.is_empty()) {
        (true, true) => String::new(),
        (false, true) => tags.join(", "),
        (true, false) => note,
        (false, false) => format!("{} · {}", tags.join(", "), note),
    }
}

/// Read-only inference from structured `Labels: key=value;` metadata in existing OmniVoice presets.
/// Never guesses from the profile name (Q25/Q33) and never mutates disk.
pub fn infer_traits_from_description(description: &str) -> Traits {
    let Some((_, after)) = description.split_once("Labels:") else {
        return Traits::default();
    };
    let segment = after.split('.').next().unwrap_or(after);
    let mut gender = String::new();
    let mut flags = vec![false; TONE_TAGS.len()];
    for pair in segment.split(';') {
        let Some((key, val)) = pair.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let val = val.trim().to_ascii_lowercase();
        match key.as_str() {
            "gender" => {
                let code = gender_from_index(gender_to_index(&val));
                if !code.is_empty() {
                    gender = code.to_owned();
                }
            }
            "age" => {
                let tag_key = match val.as_str() {
                    "young" => Some("young"),
                    "middle_aged" | "middle-aged" => Some("middle_aged"),
                    "old" | "older" | "senior" => Some("older"),
                    _ => None,
                };
                if let Some(i) = tag_key.and_then(find_tone_tag) {
                    flags[i] = true;
                }
            }
            "style" => {
                let tag_key = match val.as_str() {
                    "calm" | "chill" => Some("calm"),
                    "cheerful" | "upbeat" | "playful" => Some("cheerful"),
                    "warm" => Some("warm"),
                    "gentle" | "soft" => Some("gentle"),
                    "confident" | "strong" => Some("strong"),
                    _ => None,
                };
                if let Some(i) = tag_key.and_then(find_tone_tag) {
                    flags[i] = true;
                }
            }
            "use_case"
                if (val.contains("story") || val.contains("narrative"))
                    && let Some(i) = find_tone_tag("storytelling") =>
            {
                flags[i] = true;
            }
            _ => {}
        }
    }
    Traits {
        gender,
        tone: compose_tone(&flags, ""),
    }
}

fn is_symlink_or_reparse(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return true;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if (meta.file_attributes() & 0x0400) != 0 {
                    return true;
                }
            }
            false
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

fn has_unsafe_control(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

fn validate_traits(traits: &Traits) -> Result<Traits> {
    let gender = traits.gender.trim();
    let tone = traits.tone.trim();
    ensure!(
        gender.len() <= MAX_GENDER_LEN && !has_unsafe_control(gender),
        "Invalid gender value"
    );
    ensure!(
        gender.is_empty() || PROFILE_GENDERS.contains(&gender),
        "Unsupported gender value"
    );
    ensure!(
        tone.len() <= MAX_TONE_LEN && !has_unsafe_control(tone),
        "Voice description is too long or contains invalid characters"
    );
    Ok(Traits {
        gender: gender.to_owned(),
        tone: tone.to_owned(),
    })
}

fn read_traits_checked(root: &Path) -> Result<BTreeMap<String, Traits>> {
    let path = root.join("voice-traits.json");
    ensure!(
        !is_symlink_or_reparse(&path),
        "Refusing symlinked voice-traits.json"
    );
    casting::catalog(root)
}

fn write_catalog_json(writer: impl Write, map: &impl Serialize) -> Result<()> {
    let mut writer = BufWriter::new(writer);
    serde_json::to_writer_pretty(&mut writer, map)?;
    writer.flush()?;
    Ok(())
}

fn write_traits_locked(root: &Path, map: &BTreeMap<String, Traits>) -> Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join("voice-traits.json");
    ensure!(
        !is_symlink_or_reparse(&path),
        "Refusing symlinked voice-traits.json"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    write_catalog_json(&mut tmp, map)?;
    ensure!(
        tmp.as_file().metadata()?.len() < MAX_TRAITS_BYTES,
        "Voice trait catalog too large"
    );
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

fn save_traits_locked(root: &Path, voice_id: &str, traits: Option<Traits>) -> Result<()> {
    let mut map = read_traits_checked(root)?;
    match traits {
        Some(t) if !t.gender.is_empty() || !t.tone.is_empty() => {
            map.insert(voice_id.to_owned(), t);
        }
        _ => {
            map.remove(voice_id);
        }
    }
    write_traits_locked(root, &map)
}

fn remove_traits_if_present_locked(root: &Path, voice_id: &str) -> Result<()> {
    let path = root.join("voice-traits.json");
    if !path.try_exists()? {
        return Ok(());
    }
    let mut map = read_traits_checked(root)?;
    if map.remove(voice_id).is_some() {
        write_traits_locked(root, &map)?;
    }
    Ok(())
}

fn validate_local_meta(meta: &LocalVoiceMeta) -> Result<LocalVoiceMeta> {
    let age = meta.age.trim();
    ensure!(
        age.len() <= MAX_AGE_LEN && !has_unsafe_control(age),
        "Invalid age value"
    );
    ensure!(
        age.is_empty() || PROFILE_AGES.contains(&age),
        "Unsupported age value"
    );
    Ok(LocalVoiceMeta {
        age: age.to_owned(),
        favorite: meta.favorite,
        ai_enabled: meta.ai_enabled,
    })
}

/// Reads optional per-local-voice metadata from `local-voice-meta.json` without creating the file.
pub fn local_meta_catalog(root: &Path) -> Result<BTreeMap<String, LocalVoiceMeta>> {
    let path = root.join(LOCAL_VOICE_META_FILE);
    ensure!(
        !is_symlink_or_reparse(&path),
        "Refusing symlinked {LOCAL_VOICE_META_FILE}"
    );
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    let file = File::open(path)?;
    ensure!(
        file.metadata()?.len() < MAX_TRAITS_BYTES,
        "Local voice metadata catalog too large"
    );
    let raw: BTreeMap<String, LocalVoiceMeta> = serde_json::from_reader(BufReader::new(file))?;
    let mut clean = BTreeMap::new();
    for (id, meta) in raw {
        clean.insert(id, validate_local_meta(&meta)?);
    }
    Ok(clean)
}

/// Returns whether a local voice ID is opted in for AI casting (defaults to `true` when absent).
pub fn ai_enabled_in(catalog: &BTreeMap<String, LocalVoiceMeta>, voice_id: &str) -> bool {
    catalog.get(voice_id).is_none_or(|m| m.ai_enabled)
}

/// Convenience read-only check for whether a local voice ID is opted in for AI casting.
#[cfg(test)]
pub fn is_ai_enabled(root: &Path, voice_id: &str) -> Result<bool> {
    Ok(ai_enabled_in(&local_meta_catalog(root)?, voice_id))
}

fn write_local_meta_locked(root: &Path, map: &BTreeMap<String, LocalVoiceMeta>) -> Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join(LOCAL_VOICE_META_FILE);
    ensure!(
        !is_symlink_or_reparse(&path),
        "Refusing symlinked {LOCAL_VOICE_META_FILE}"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    write_catalog_json(&mut tmp, map)?;
    ensure!(
        tmp.as_file().metadata()?.len() < MAX_TRAITS_BYTES,
        "Local voice metadata catalog too large"
    );
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

fn save_local_meta_locked(
    root: &Path,
    voice_id: &str,
    meta: &LocalVoiceMeta,
    preserve_explicit_default: bool,
) -> Result<()> {
    let path = root.join(LOCAL_VOICE_META_FILE);
    let mut map = local_meta_catalog(root)?;
    if meta.is_default() && !preserve_explicit_default {
        if map.remove(voice_id).is_none() && !path.try_exists()? {
            return Ok(());
        }
        write_local_meta_locked(root, &map)
    } else {
        map.insert(voice_id.to_owned(), meta.clone());
        write_local_meta_locked(root, &map)
    }
}

fn remove_local_meta_if_present_locked(root: &Path, voice_id: &str) -> Result<()> {
    let path = root.join(LOCAL_VOICE_META_FILE);
    if !path.try_exists()? {
        return Ok(());
    }
    let mut map = local_meta_catalog(root)?;
    if map.remove(voice_id).is_some() {
        write_local_meta_locked(root, &map)?;
    }
    Ok(())
}

fn profile_metadata(
    id: &str,
    description: &str,
    catalog: &BTreeMap<String, Traits>,
    meta_catalog: &BTreeMap<String, LocalVoiceMeta>,
) -> (Traits, LocalVoiceMeta) {
    let traits = catalog
        .get(id)
        .cloned()
        .unwrap_or_else(|| infer_traits_from_description(description));
    let meta = meta_catalog
        .get(id)
        .cloned()
        .unwrap_or_else(|| LocalVoiceMeta {
            age: infer_age(&traits, description),
            ..Default::default()
        });
    (traits, meta)
}

/// Scan the voice library under a shared lease without computing edit revisions.
pub fn list_profile_summaries(root: &Path) -> Result<Vec<ProfileSummary>> {
    let _lease = lease(root, false)?;
    let store = PresetStore::new(root.join("voices"))?;
    let summaries = store.list_user_preset_summaries()?;
    let catalog = read_traits_checked(root)?;
    let meta_catalog = local_meta_catalog(root)?;
    Ok(summaries
        .into_iter()
        .map(|(voice, samples)| {
            let (traits, meta) =
                profile_metadata(&voice.id, &voice.description, &catalog, &meta_catalog);
            ProfileSummary {
                voice,
                samples,
                traits,
                meta,
            }
        })
        .collect())
}

fn build_record(
    preset: UserPreset,
    catalog: &BTreeMap<String, Traits>,
    meta_catalog: &BTreeMap<String, LocalVoiceMeta>,
) -> ProfileRecord {
    let (traits, meta) = profile_metadata(&preset.id, &preset.description, catalog, meta_catalog);
    ProfileRecord {
        preset,
        traits,
        meta,
    }
}

/// Lists all user voice profiles read-only under a shared lease (never mutates dev/user data).
pub fn list_profiles(root: &Path) -> Result<Vec<ProfileRecord>> {
    let _lease = lease(root, false)?;
    let store = PresetStore::new(root.join("voices"))?;
    let presets = store.list_user_presets()?;
    let catalog = read_traits_checked(root)?;
    let meta_catalog = local_meta_catalog(root)?;
    Ok(presets
        .into_iter()
        .map(|preset| build_record(preset, &catalog, &meta_catalog))
        .collect())
}

/// Reads a single user voice profile read-only under a shared lease.
pub fn get_profile(root: &Path, id: &str) -> Result<ProfileRecord> {
    let _lease = lease(root, false)?;
    let store = PresetStore::new(root.join("voices"))?;
    let preset = store.get_user_preset(id)?;
    let catalog = read_traits_checked(root)?;
    let meta_catalog = local_meta_catalog(root)?;
    Ok(build_record(preset, &catalog, &meta_catalog))
}

fn normalize_draft_languages(primary: &str, extra: &[String]) -> Result<(String, Vec<String>)> {
    let clean_primary = primary.trim().to_ascii_lowercase();
    ensure!(
        CANONICAL_SUPPORTED_LANGUAGES.contains(&clean_primary.as_str()),
        "Unsupported language: {primary}"
    );
    let mut langs = vec![clean_primary.clone()];
    for raw in extra {
        let code = raw.trim().to_ascii_lowercase();
        if CANONICAL_SUPPORTED_LANGUAGES.contains(&code.as_str()) && !langs.contains(&code) {
            langs.push(code);
        }
    }
    Ok((clean_primary, langs))
}

/// Validates a user-picked WAV file before staging or saving (matching `PresetStore` rules).
pub fn validate_wav_file(path: &Path) -> Result<()> {
    ensure!(!path.as_os_str().is_empty(), "Choose a WAV file first");
    ensure!(
        !is_symlink_or_reparse(path),
        "Refusing symlink or reparse-point WAV file"
    );
    ensure!(path.is_file(), "WAV file not found: {}", path.display());
    let mut file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let len = file.metadata()?.len();
    ensure!(
        (44..=MAX_WAV_PREVIEW_BYTES).contains(&len),
        "Invalid WAV file size"
    );
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)?;
    ensure!(
        &riff[0..4] == b"RIFF" && &riff[8..12] == b"WAVE",
        "Select a valid WAV audio file"
    );
    let mut pos = 12u64;
    let mut fmt: Option<(u16, u16, u32, u16, u16)> = None;
    let mut data_size: Option<u32> = None;
    while pos + 8 <= len {
        let mut hdr = [0u8; 8];
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let start = pos + 8;
        let end = start.checked_add(u64::from(size)).context("Invalid WAV")?;
        ensure!(end <= len, "Truncated WAV file");
        if &hdr[0..4] == b"fmt " {
            ensure!(size >= 16, "Invalid WAV format header");
            let mut body = [0u8; 16];
            file.read_exact(&mut body)?;
            fmt = Some((
                u16::from_le_bytes([body[0], body[1]]),
                u16::from_le_bytes([body[2], body[3]]),
                u32::from_le_bytes([body[4], body[5], body[6], body[7]]),
                u16::from_le_bytes([body[12], body[13]]),
                u16::from_le_bytes([body[14], body[15]]),
            ));
        } else if &hdr[0..4] == b"data" && data_size.is_none() {
            data_size = Some(size);
        }
        let next = end + u64::from(size & 1);
        if next > len {
            break;
        }
        pos = next;
    }
    let (audio_format, channels, sample_rate, block_align, bits) =
        fmt.context("WAV file is missing format header")?;
    let data = data_size.context("WAV file is missing audio data")?;
    ensure!(
        matches!(audio_format, 1 | 3 | 0xFFFE),
        "Unsupported WAV audio format"
    );
    ensure!((1..=2).contains(&channels), "WAV must be mono or stereo");
    ensure!(sample_rate > 0, "Invalid WAV sample rate");
    ensure!(
        matches!(bits, 8 | 16 | 24 | 32),
        "Unsupported WAV bit depth"
    );
    let frame = u32::from(channels) * u32::from(bits / 8);
    ensure!(
        frame > 0 && u32::from(block_align) == frame && data >= frame && data % frame == 0,
        "WAV audio data is empty or corrupted"
    );
    Ok(())
}

/// Atomically creates a new voice profile and writes its `Traits` and optional `LocalVoiceMeta` under exclusive lease.
pub fn create_profile(root: &Path, draft: &ProfileDraft) -> Result<ProfileRecord> {
    let clean_name = validate_preset_name(&draft.name)?;
    let traits = validate_traits(&Traits {
        gender: draft.gender.clone(),
        tone: draft.tone.clone(),
    })?;
    let meta = validate_local_meta(&LocalVoiceMeta {
        age: draft.age.clone(),
        favorite: draft.favorite,
        ai_enabled: draft.ai_enabled,
    })?;
    let (primary_lang, supported) =
        normalize_draft_languages(&draft.language, &draft.supported_languages)?;
    let neutral_path = draft
        .neutral_wav
        .as_deref()
        .context("A neutral WAV sample is required")?;
    validate_wav_file(neutral_path)?;
    for opt in [&draft.happy_wav, &draft.sad_wav, &draft.angry_wav] {
        if let Some(p) = opt.as_deref() {
            validate_wav_file(p)?;
        }
    }

    let _lease = lease(root, true)?;
    // Fail-fast before mutating PresetStore if metadata files are invalid or symlinked.
    let _ = read_traits_checked(root)?;
    let _ = local_meta_catalog(root)?;

    let store = PresetStore::new(root.join("voices"))?;
    let neutral_slice = [neutral_path];
    let lang_refs: Vec<&str> = supported.iter().map(String::as_str).collect();
    let req = CreateUserPresetRequest {
        name: &clean_name,
        language: &primary_lang,
        neutral_wavs: &neutral_slice,
        happy_wav: draft.happy_wav.as_deref(),
        sad_wav: draft.sad_wav.as_deref(),
        angry_wav: draft.angry_wav.as_deref(),
        supported_languages: (lang_refs.len() > 1).then_some(lang_refs.as_slice()),
    };
    let created = store.create_user_preset(req)?;
    save_traits_locked(root, &created.id, Some(traits.clone()))?;
    let preserve_default = !infer_age(&traits, &created.description).is_empty();
    save_local_meta_locked(root, &created.id, &meta, preserve_default)?;
    Ok(ProfileRecord {
        preset: created,
        traits,
        meta,
    })
}

/// Atomically updates an existing voice profile (`PresetStore` + `voice-traits.json` + `local-voice-meta.json`) under exclusive lease.
pub fn update_profile(
    root: &Path,
    id: &str,
    expected_revision: &str,
    draft: &ProfileDraft,
    cast_draft: &str,
) -> Result<ProfileRecord> {
    ensure!(!expected_revision.is_empty(), "Select the voice again");
    let clean_name = validate_preset_name(&draft.name)?;
    let traits = validate_traits(&Traits {
        gender: draft.gender.clone(),
        tone: draft.tone.clone(),
    })?;
    let meta = validate_local_meta(&LocalVoiceMeta {
        age: draft.age.clone(),
        favorite: draft.favorite,
        ai_enabled: draft.ai_enabled,
    })?;
    let (_, supported) = normalize_draft_languages(&draft.language, &draft.supported_languages)?;
    for opt in [
        &draft.neutral_wav,
        &draft.happy_wav,
        &draft.sad_wav,
        &draft.angry_wav,
    ] {
        if let Some(p) = opt.as_deref() {
            validate_wav_file(p)?;
        }
    }
    ensure!(
        !draft.remove_emotions.contains(&VoiceEmotion::Neutral),
        "Cannot remove the required neutral emotion sample"
    );

    let _lease = lease(root, true)?;
    let _ = read_traits_checked(root)?;
    let _ = local_meta_catalog(root)?;
    let store = PresetStore::new(root.join("voices"))?;
    let current = store.get_user_preset(id)?;
    ensure!(
        current.revision == expected_revision,
        "Voice profile changed externally. Reload and try again."
    );

    let current_langs: Vec<String> = if current.supported_languages.is_empty() {
        vec![current.language.to_ascii_lowercase()]
    } else {
        current
            .supported_languages
            .iter()
            .map(|l| l.to_ascii_lowercase())
            .collect()
    };
    let langs_changed = current_langs != supported;
    let name_changed = clean_name != current.label;
    let wavs_changed = draft.neutral_wav.is_some()
        || draft.happy_wav.is_some()
        || draft.sad_wav.is_some()
        || draft.angry_wav.is_some()
        || !draft.remove_emotions.is_empty();

    let updated = if name_changed || langs_changed || wavs_changed {
        let neutral_vec: Vec<&Path> = draft.neutral_wav.as_deref().into_iter().collect();
        let lang_refs: Vec<&str> = supported.iter().map(String::as_str).collect();
        let req = UpdateUserPresetRequest {
            name: name_changed.then_some(clean_name.as_str()),
            expected_revision: Some(expected_revision),
            neutral_wavs: (!neutral_vec.is_empty()).then_some(neutral_vec.as_slice()),
            primary_neutral: None,
            happy_wav: draft.happy_wav.as_deref(),
            sad_wav: draft.sad_wav.as_deref(),
            angry_wav: draft.angry_wav.as_deref(),
            remove_emotions: &draft.remove_emotions,
            supported_languages: langs_changed.then_some(lang_refs.as_slice()),
        };
        store.update_user_preset(
            id,
            req,
            &References {
                root,
                draft: cast_draft,
            },
        )?
    } else {
        current
    };

    save_traits_locked(root, &updated.id, Some(traits.clone()))?;
    let preserve_default = !infer_age(&traits, &updated.description).is_empty();
    save_local_meta_locked(root, &updated.id, &meta, preserve_default)?;
    Ok(ProfileRecord {
        preset: updated,
        traits,
        meta,
    })
}

/// Returns the WAV path for a specific emotion slot on a preset, if present.
pub fn emotion_wav_path(preset: &UserPreset, emotion: VoiceEmotion) -> Option<PathBuf> {
    if let Some(variant) = preset
        .variants
        .iter()
        .find(|v| v.emotion == emotion.as_str())
        && let Some(path) = variant.preview.as_ref()
        && !path.as_os_str().is_empty()
    {
        return Some(path.clone());
    }
    if emotion == VoiceEmotion::Neutral && !preset.preview.as_os_str().is_empty() {
        return Some(preset.preview.clone());
    }
    None
}

/// Returns `(wav_path, fell_back_to_neutral)` per Q21 (missing emotion falls back to neutral).
pub fn playable_wav_path(preset: &UserPreset, emotion: VoiceEmotion) -> Option<(PathBuf, bool)> {
    if let Some(path) = emotion_wav_path(preset, emotion) {
        return Some((path, false));
    }
    if emotion != VoiceEmotion::Neutral {
        return emotion_wav_path(preset, VoiceEmotion::Neutral).map(|path| (path, true));
    }
    None
}

/// Returns `(target_voice_id, fell_back_to_neutral)` for local synthesis per Q21.
pub fn emotion_voice_id(preset: &UserPreset, emotion: VoiceEmotion) -> (String, bool) {
    if emotion == VoiceEmotion::Neutral {
        return (preset.id.clone(), false);
    }
    if let Some(variant) = preset
        .variants
        .iter()
        .find(|v| v.emotion == emotion.as_str())
    {
        return (variant.id.clone(), false);
    }
    (preset.id.clone(), true)
}

/// Plays a local WAV file from memory so Windows folder locks are never held during playback.
pub fn play_wav(path: &Path, ctx: &ContextJob) -> Result<Outcome> {
    use rodio::Source;
    validate_wav_file(path)?;
    let bytes = {
        let _lease = path
            .starts_with(ctx.workspace.join("voices"))
            .then(|| lease(&ctx.workspace, false))
            .transpose()?;
        fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?
    };
    ctx.control.checkpoint()?;
    let mut stream = rodio::OutputStreamBuilder::open_default_stream()?;
    stream.log_on_drop(false);
    let sink = rodio::Sink::connect_new(stream.mixer());
    #[cfg(test)]
    sink.set_volume(0.);
    let clip = rodio::Decoder::try_from(Cursor::new(bytes))?;
    let duration = clip.total_duration().filter(|d| !d.is_zero());
    sink.append(clip);
    let mut previous = None;
    while !sink.empty() {
        if let Some(total) = duration {
            let elapsed = sink.get_pos().min(total);
            let step = elapsed.as_millis() / 200;
            if previous != Some(step) {
                previous = Some(step);
                ctx.progress(
                    elapsed.as_secs_f32() / total.as_secs_f32(),
                    format!("{} / {}", super::clock(elapsed), super::clock(total)),
                );
            }
        }
        if ctx.control.pause.load(Ordering::Relaxed) {
            sink.pause();
            ctx.control.checkpoint()?;
            sink.play();
        }
        ctx.control.checkpoint()?;
        thread::sleep(Duration::from_millis(40));
    }
    Ok(Outcome::Preview)
}

/// Synthesizes pasted text locally in a temp folder (never creating a project) and plays it.
pub fn synthesize_preview(
    ctx: &ContextJob,
    voice_id: &str,
    language: &str,
    text: &str,
    cuda: bool,
) -> Result<Outcome> {
    let clean_text = text.trim();
    ensure!(
        !clean_text.is_empty()
            && clean_text.len() <= MAX_PREVIEW_TEXT_BYTES
            && !clean_text.contains('\0'),
        "{}",
        ctx.local(
            "Nhập văn bản nghe thử ngắn (tối đa 4 KB).",
            "Enter short sample text (up to 4 KB)."
        )
    );
    ctx.control.checkpoint()?;
    ctx.progress(
        0.1,
        ctx.local("Đang tổng hợp mẫu…", "Synthesizing sample…")
            .into(),
    );
    let _lease = lease(&ctx.workspace, false)?;
    let mut synth = jobs::worker(OMNI_LOCAL, cuda, &ctx.control.cancel, &ctx.workspace)?;
    ctx.control.checkpoint()?;
    let stage = tempfile::tempdir_in(&ctx.workspace)?;
    let wav_path = stage.path().join("preview.wav");
    synth.synthesize(
        language,
        voice_id,
        clean_text,
        &wav_path,
        &ctx.control.cancel,
    )?;
    drop(synth);
    drop(_lease);
    ctx.progress(0.5, ctx.local("Đang phát mẫu…", "Playing sample…").into());
    play_wav(&wav_path, ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_wav(path: &Path, freq_hz: f32) {
        let sample_rate = 16_000u32;
        let frames = 3_200usize; // 0.2s
        let data_bytes = (frames * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let s = ((i as f32 * freq_hz * std::f32::consts::TAU / sample_rate as f32).sin()
                * 12_000.0) as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
        fs::write(path, out).unwrap();
    }

    #[test]
    fn voice_catalogs_propagate_buffered_write_errors() -> Result<()> {
        // The empty map fits in the buffer, but its final byte won't fit in the sink.
        let mut bytes = [0; 1];
        let sink = Cursor::new(bytes.as_mut_slice());
        let err = write_catalog_json(sink, &BTreeMap::<String, Traits>::new()).unwrap_err();
        assert_eq!(
            err.downcast::<std::io::Error>()?.kind(),
            std::io::ErrorKind::WriteZero
        );
        Ok(())
    }

    #[test]
    fn voice_catalogs_preserve_pretty_json_and_reject_the_size_limit() -> Result<()> {
        fn at_limit<T: Serialize>(value: T) -> Result<BTreeMap<String, T>> {
            let overhead = serde_json::to_vec_pretty(&BTreeMap::from([("", &value)]))?.len();
            let id = "x".repeat(MAX_TRAITS_BYTES as usize - overhead);
            Ok(BTreeMap::from([(id, value)]))
        }

        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let traits = BTreeMap::from([(
            "mai".into(),
            Traits {
                gender: "female".into(),
                tone: "Ấm, \"nhẹ\"".into(),
            },
        )]);
        let meta = BTreeMap::from([("mai".into(), LocalVoiceMeta::default())]);
        write_traits_locked(root, &traits)?;
        write_local_meta_locked(root, &meta)?;

        let err = write_traits_locked(root, &at_limit(Traits::default())?).unwrap_err();
        assert_eq!(err.to_string(), "Voice trait catalog too large");
        let err = write_local_meta_locked(root, &at_limit(LocalVoiceMeta::default())?).unwrap_err();
        assert_eq!(err.to_string(), "Local voice metadata catalog too large");
        assert_eq!(
            fs::read(root.join("voice-traits.json"))?,
            serde_json::to_vec_pretty(&traits)?
        );
        assert_eq!(
            fs::read(root.join(LOCAL_VOICE_META_FILE))?,
            serde_json::to_vec_pretty(&meta)?
        );
        assert_eq!(fs::read_dir(root)?.count(), 2);
        Ok(())
    }

    #[test]
    fn voice_catalogs_report_json_errors_past_the_first_buffer() -> Result<()> {
        use serde_json::error::Category::{Eof, Syntax};

        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let padding = " ".repeat(9 * 1024);
        for (json, category) in [
            (format!("{{{padding}"), Eof),
            (format!("{{}}{padding}!"), Syntax),
        ] {
            fs::write(root.join("voice-traits.json"), &json)?;
            fs::write(root.join(LOCAL_VOICE_META_FILE), &json)?;
            for err in [
                read_traits_checked(root).unwrap_err(),
                local_meta_catalog(root).unwrap_err(),
            ] {
                let err = err.downcast::<serde_json::Error>()?;
                assert_eq!(err.classify(), category);
                assert_eq!(err.column(), json.len());
            }
        }
        Ok(())
    }

    #[test]
    fn saved_cast_json_must_be_complete_for_loading_and_lock_checks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let source = root.join("source.txt");
        fs::write(&source, "A bright afternoon.")?;
        let books = root.join("Books");
        reader_importer::import_book(&source, &books, "en", "vi")?;
        let book = reader_storage::library(&books)?.books.remove(0);
        let folder = root.join("casting");
        fs::create_dir(&folder)?;
        let path = folder.join(crate::local::cast_name(&book, 0, OMNI_LOCAL)?);
        let refs = References { root, draft: "" };
        let check = || refs.check_preset_mutation("Alice", &[], PresetMutationOp::Delete);
        let load = || crate::local::optional_cast(root, &book, 0, OMNI_LOCAL);
        let cast = r#"{"voice":"Tom","speakers":"Bình = Alice","locked":true}"#;
        let json = format!("{cast}{}", " ".repeat(9 * 1024));
        fs::write(&path, &json)?;
        assert!(load()?.unwrap().locked);
        assert!(matches!(check()?, PresetLockStatus::InUse { .. }));

        fs::write(path, format!("{json}!"))?;
        for err in [load().unwrap_err(), check().unwrap_err()] {
            let err = err.downcast::<serde_json::Error>()?;
            assert!(err.is_syntax());
            assert_eq!(err.column(), json.len() + 1);
        }
        Ok(())
    }

    #[test]
    fn quick_catalog_uses_only_matching_profiles_without_a_worker() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let store = PresetStore::new(root.join("voices"))?;
        let sample = root.join("sample.wav");
        write_test_wav(&sample, 220.);
        for language in ["vi", "en"] {
            store.create_user_preset(CreateUserPresetRequest::new(
                language,
                language,
                &[&sample],
            ))?;
        }
        let ctx = ContextJob {
            workspace: root.into(),
            language: "en",
            control: Default::default(),
            tx: None,
        };
        for (language, expected) in [("vi-VN", vec!["vi"]), ("en", vec!["en"]), ("ja", vec![])] {
            let Outcome::QuickVoices(rows) = crate::quick::voices(&ctx, OMNI_LOCAL, language)?
            else {
                panic!()
            };
            assert_eq!(
                rows.iter().map(|v| v.1.as_str()).collect::<Vec<_>>(),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn tone_tags_and_notes_round_trip_cleanly() {
        let mut flags = vec![false; TONE_TAGS.len()];
        flags[0] = true; // Young
        flags[3] = true; // Clear
        flags[9] = true; // Gentle
        let composed = compose_tone(&flags, "Giọng miền Bắc, phát âm rõ.");
        assert_eq!(
            composed,
            "Young, Clear, Gentle · Giọng miền Bắc, phát âm rõ."
        );
        let (parsed, note) = parse_tone(&composed);
        assert_eq!(parsed, flags);
        assert_eq!(note, "Giọng miền Bắc, phát âm rõ.");
        assert_eq!(
            tone_summary(&composed, true),
            "Trẻ, Trong trẻo, Nhẹ nhàng · Giọng miền Bắc, phát âm rõ."
        );

        // Vietnamese tags typed directly in voice-traits.json also parse cleanly.
        let (vi_flags, vi_note) = parse_tone("Trẻ, Ấm, Điềm tĩnh · Hơi chậm rãi");
        assert!(vi_flags[0] && vi_flags[4] && vi_flags[10]);
        assert_eq!(vi_note, "Hơi chậm rãi");

        // Free-form text containing " · " without known tags on left is preserved verbatim.
        let free = "Giọng kể chuyện đêm khuya · hơi trầm";
        let (free_flags, free_note) = parse_tone(free);
        assert!(free_flags.iter().all(|&f| !f));
        assert_eq!(free_note, free);
    }

    #[test]
    fn description_inference_uses_structured_labels_only() {
        let desc = "ElevenLabs source: Anh - Warm. Labels: gender=male; age=middle_aged; style=chill; use_case=narrative_story.";
        let inferred = infer_traits_from_description(desc);
        assert_eq!(inferred.gender, "male");
        let (flags, note) = parse_tone(&inferred.tone);
        assert!(flags[1]); // middle_aged
        assert!(flags[10]); // calm
        assert!(flags[13]); // storytelling
        assert!(note.is_empty());

        // Plain prose without Labels: returns default (never guesses from name).
        let plain = infer_traits_from_description("Female voice named Mai");
        assert!(plain.gender.is_empty());
        assert!(plain.tone.is_empty());
    }

    #[test]
    fn profile_summaries_refresh_metadata_and_leave_edit_revisions_to_full_reads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let folder = root.join("voices/Mai");
        fs::create_dir_all(&folder)?;
        let sample = folder.join("neutral.wav");
        write_test_wav(&sample, 220.);
        fs::write(
            folder.join("voice.json"),
            r#"{"format":"grouped","version":1,"id":"mai","label":"Mai","language":"vi",
                "description":"Labels: gender=female; age=young; style=warm."}"#,
        )?;
        let check_summary = || -> Result<ProfileRecord> {
            let full = get_profile(root, "mai")?;
            let rows = list_profile_summaries(root)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].voice, full.preset.to_base_voice());
            assert_eq!(rows[0].samples, full.preset.samples);
            assert_eq!(rows[0].traits, full.traits);
            assert_eq!(rows[0].meta, full.meta);
            Ok(full)
        };
        let original = check_summary()?;
        assert_eq!(original.meta.age, "young");
        assert_eq!(original.traits.gender, "female");
        fs::write(
            root.join("voice-traits.json"),
            r#"{"mai":{"gender":"neutral","tone":"Deep"}}"#,
        )?;
        fs::write(
            root.join(LOCAL_VOICE_META_FILE),
            r#"{"mai":{"age":"","favorite":true,"ai_enabled":false}}"#,
        )?;
        write_test_wav(&sample, 440.);
        let changed = check_summary()?;
        assert_eq!(changed.traits.gender, "neutral");
        assert_eq!(changed.traits.tone, "Deep");
        assert!(changed.meta.favorite && !changed.meta.ai_enabled);
        assert_eq!(changed.meta.age, "");
        assert_ne!(original.preset.revision, changed.preset.revision);
        assert_eq!(
            list_profiles(root)?[0].preset.revision,
            changed.preset.revision
        );
        assert!(archive(root, "mai", &original.preset.revision, "").is_err());
        let _writer = lease(root, true)?;
        assert!(list_profile_summaries(root).is_err());
        Ok(())
    }

    #[test]
    fn profile_crud_traits_locks_and_safe_archive_work_end_to_end() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let wav_n = root.join("src-neutral.wav");
        let wav_h = root.join("src-happy.wav");
        let wav_s = root.join("src-sad.wav");
        let bad_wav = root.join("corrupt.wav");
        write_test_wav(&wav_n, 440.0);
        write_test_wav(&wav_h, 520.0);
        write_test_wav(&wav_s, 330.0);
        fs::write(
            &bad_wav,
            b"NOT_A_WAV_FILE_AT_ALL_123456789012345678901234567890",
        )?;

        assert!(validate_wav_file(&wav_n).is_ok());
        assert!(validate_wav_file(&bad_wav).is_err());

        // Creating without neutral WAV fails (Q21).
        let missing_neutral = ProfileDraft {
            name: "Minh Anh".into(),
            language: "vi".into(),
            ..Default::default()
        };
        assert!(create_profile(root, &missing_neutral).is_err());

        let mut flags = vec![false; TONE_TAGS.len()];
        flags[0] = true;
        flags[3] = true;
        let created = create_profile(
            root,
            &ProfileDraft {
                name: "Minh Anh".into(),
                gender: "female".into(),
                tone: compose_tone(&flags, "Miền Bắc"),
                language: "vi".into(),
                supported_languages: vec!["vi".into(), "en".into()],
                neutral_wav: Some(wav_n.clone()),
                happy_wav: Some(wav_h.clone()),
                ..Default::default()
            },
        )?;
        assert_eq!(created.preset.label, "Minh Anh");
        assert!(created.preset.samples.happy);
        assert!(!created.preset.samples.sad);
        assert_eq!(created.preset.supported_languages, vec!["vi", "en"]);
        assert_eq!(created.traits.gender, "female");

        // Verify casting::catalog reads the exact same voice-traits.json entry.
        let cat = casting::catalog(root)?;
        let entry = cat
            .get(&created.preset.id)
            .expect("saved in voice-traits.json");
        assert_eq!(entry.gender, "female");
        assert_eq!(entry.tone, "Young, Clear · Miền Bắc");

        // Q21 emotion fallback: happy exists, sad falls back to neutral.
        let (happy_id, happy_fb) = emotion_voice_id(&created.preset, VoiceEmotion::Happy);
        assert_ne!(happy_id, created.preset.id);
        assert!(!happy_fb);
        let (sad_id, sad_fb) = emotion_voice_id(&created.preset, VoiceEmotion::Sad);
        assert_eq!(sad_id, created.preset.id);
        assert!(sad_fb);
        assert!(
            !playable_wav_path(&created.preset, VoiceEmotion::Happy)
                .unwrap()
                .1
        );
        assert!(
            playable_wav_path(&created.preset, VoiceEmotion::Sad)
                .unwrap()
                .1
        );

        let updated = update_profile(
            root,
            &created.preset.id,
            &created.preset.revision,
            &ProfileDraft {
                name: "Minh Anh Mới".into(),
                gender: "female".into(),
                tone: "Warm · Dịu nhẹ".into(),
                language: "en".into(),
                supported_languages: vec!["en".into()],
                sad_wav: Some(wav_s.clone()),
                remove_emotions: vec![VoiceEmotion::Happy],
                ..Default::default()
            },
            "",
        )?;
        assert_eq!(updated.preset.label, "Minh Anh Mới");
        assert!(!updated.preset.samples.happy);
        assert!(updated.preset.samples.sad);
        assert_eq!(updated.preset.supported_languages, vec!["en"]);

        assert!(
            update_profile(
                root,
                &created.preset.id,
                &created.preset.revision,
                &ProfileDraft {
                    name: "Minh Anh Mới".into(),
                    gender: "neutral".into(),
                    tone: String::new(),
                    language: "en".into(),
                    supported_languages: vec!["en".into()],
                    ..Default::default()
                },
                "",
            )
            .is_err()
        );

        // In-use cast blocks audio/name update and archive, but allows traits-only update.
        let draft_cast = format!("Narrator = {}", updated.preset.id);
        assert!(
            archive(
                root,
                &updated.preset.id,
                &updated.preset.revision,
                &draft_cast
            )
            .is_err()
        );
        assert!(
            update_profile(
                root,
                &updated.preset.id,
                &updated.preset.revision,
                &ProfileDraft {
                    name: "Đổi tên khi đang dùng".into(),
                    gender: "female".into(),
                    tone: "Warm".into(),
                    language: "en".into(),
                    supported_languages: vec!["en".into()],
                    ..Default::default()
                },
                &draft_cast,
            )
            .is_err()
        );
        let traits_only = update_profile(
            root,
            &updated.preset.id,
            &updated.preset.revision,
            &ProfileDraft {
                name: "Minh Anh Mới".into(),
                gender: "female".into(),
                tone: "Warm, Gentle".into(),
                language: "en".into(),
                supported_languages: vec!["en".into()],
                ..Default::default()
            },
            &draft_cast,
        )?;
        assert_eq!(traits_only.traits.tone, "Warm, Gentle");

        // Lease exclusion: holding shared lease blocks exclusive create/update/archive.
        {
            let _held = lease(root, false)?;
            assert!(archive(root, &updated.preset.id, &updated.preset.revision, "").is_err());
        }

        // Safe archive moves folder to .deleted-presets and prunes voice-traits.json.
        let archived = archive(root, &updated.preset.id, &updated.preset.revision, "")?;
        assert!(archived.is_dir());
        assert!(list_profiles(root)?.is_empty());
        assert!(!casting::catalog(root)?.contains_key(&updated.preset.id));
        Ok(())
    }

    #[test]
    fn existing_dev_omnivoice_profiles_load_and_edit_safely_in_sandbox_copy() -> Result<()> {
        let Some(dev) = crate::DEV_DATA else {
            return Ok(());
        };
        let src_voices = Path::new(dev).join("voices");
        if !src_voices.is_dir() {
            return Ok(());
        }
        // Read-only verification on a scratch copy; never touch real dev data.
        let sandbox = tempfile::tempdir()?;
        let dst_voices = sandbox.path().join("voices");
        fs::create_dir_all(&dst_voices)?;
        let mut copied = 0usize;
        for entry in fs::read_dir(&src_voices)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let target = dst_voices.join(&name);
            fs::create_dir_all(&target)?;
            for file in fs::read_dir(entry.path())? {
                let file = file?;
                if file.file_type()?.is_file() {
                    fs::copy(file.path(), target.join(file.file_name()))?;
                }
            }
            copied += 1;
            if copied >= 3 {
                break;
            }
        }
        assert!(copied > 0);
        let listed = list_profiles(sandbox.path())?;
        assert_eq!(listed.len(), copied);
        // Reading must not create voice-traits.json.
        assert!(!sandbox.path().join("voice-traits.json").exists());
        let first = &listed[0];
        assert!(!first.preset.id.is_empty());
        assert!(first.preset.samples.neutral >= 1);
        assert!(playable_wav_path(&first.preset, VoiceEmotion::Neutral).is_some());

        // Saving traits updates voice-traits.json without breaking 4 emotion slots.
        let updated = update_profile(
            sandbox.path(),
            &first.preset.id,
            &first.preset.revision,
            &ProfileDraft {
                name: first.preset.label.clone(),
                gender: first.traits.gender.clone(),
                tone: "Warm, Storytelling · Đọc truyện chậm rãi".into(),
                language: first.preset.language.clone(),
                supported_languages: vec![first.preset.language.clone()],
                ..Default::default()
            },
            "",
        )?;
        assert_eq!(updated.preset.id, first.preset.id);
        assert_eq!(updated.preset.samples, first.preset.samples);
        assert_eq!(
            casting::catalog(sandbox.path())?
                .get(&first.preset.id)
                .unwrap()
                .tone,
            "Warm, Storytelling · Đọc truyện chậm rãi"
        );
        Ok(())
    }

    #[test]
    fn age_helpers_and_meta_defaults_round_trip() {
        assert_eq!(age_to_index(""), 0);
        assert_eq!(age_to_index("young"), 1);
        assert_eq!(age_to_index("Trẻ"), 1);
        assert_eq!(age_to_index("adult"), 2);
        assert_eq!(age_to_index("Trưởng thành"), 2);
        assert_eq!(age_to_index("middle_aged"), 3);
        assert_eq!(age_to_index("Trung niên"), 3);
        assert_eq!(age_to_index("older"), 4);
        assert_eq!(age_to_index("Lớn tuổi"), 4);
        assert_eq!(age_from_index(2), "adult");
        assert_eq!(age_label("adult", true), "Trưởng thành");
        assert_eq!(age_label("adult", false), "Adult");

        // Omitting ai_enabled in JSON defaults to true.
        let parsed: LocalVoiceMeta = serde_json::from_str(r#"{"favorite":true}"#).unwrap();
        assert_eq!(parsed.age, "");
        assert!(parsed.favorite);
        assert!(parsed.ai_enabled);
        assert!(LocalVoiceMeta::default().ai_enabled);
        assert!(ProfileDraft::default().ai_enabled);

        // Fallback age inference reads 42 tone tags or structured Labels only.
        let traits = Traits {
            gender: "male".into(),
            tone: "Middle-aged, Calm".into(),
        };
        assert_eq!(infer_age(&traits, ""), "middle_aged");
        assert_eq!(
            infer_age(&Traits::default(), "Labels: gender=male; age=adult."),
            "adult"
        );
    }

    #[test]
    fn local_meta_defaults_ai_true_persists_and_prunes_on_archive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let wav_n = root.join("hai-nam.wav");
        write_test_wav(&wav_n, 240.0);

        // Missing file defaults to ai_enabled = true and never creates the file on read.
        assert!(local_meta_catalog(root)?.is_empty());
        assert!(is_ai_enabled(root, "missing-id")?);
        assert!(!root.join(LOCAL_VOICE_META_FILE).exists());

        let created = create_profile(
            root,
            &ProfileDraft {
                name: "Hải Nam".into(),
                gender: "male".into(),
                tone: "Trầm, chậm rãi".into(),
                language: "vi".into(),
                supported_languages: vec!["vi".into()],
                neutral_wav: Some(wav_n),
                ..Default::default()
            },
        )?;
        assert!(created.meta.ai_enabled);
        assert!(!created.meta.favorite);
        assert_eq!(created.meta.age, "");
        assert!(is_ai_enabled(root, &created.preset.id)?);
        assert!(!root.join(LOCAL_VOICE_META_FILE).exists());

        // Updating age, favorite, and ai_enabled persists even while voice is referenced in cast.
        let draft_cast = format!("Narrator = {}", created.preset.id);
        let updated = update_profile(
            root,
            &created.preset.id,
            &created.preset.revision,
            &ProfileDraft {
                name: "Hải Nam".into(),
                gender: "male".into(),
                age: "adult".into(),
                tone: "Trầm, chậm rãi".into(),
                language: "vi".into(),
                supported_languages: vec!["vi".into()],
                favorite: true,
                ai_enabled: false,
                ..Default::default()
            },
            &draft_cast,
        )?;
        assert_eq!(updated.meta.age, "adult");
        assert!(updated.meta.favorite);
        assert!(!updated.meta.ai_enabled);
        assert!(root.join(LOCAL_VOICE_META_FILE).exists());
        assert!(!is_ai_enabled(root, &created.preset.id)?);

        let reloaded = get_profile(root, &created.preset.id)?;
        assert_eq!(reloaded.meta, updated.meta);

        // Explicit empty age overrides inferred age tag from 42 tone.
        let cleared_age = update_profile(
            root,
            &created.preset.id,
            &updated.preset.revision,
            &ProfileDraft {
                name: "Hải Nam".into(),
                gender: "male".into(),
                age: String::new(),
                tone: "Young, Deep".into(),
                language: "vi".into(),
                supported_languages: vec!["vi".into()],
                favorite: false,
                ai_enabled: true,
                ..Default::default()
            },
            "",
        )?;
        assert_eq!(cleared_age.meta.age, "");
        assert_eq!(get_profile(root, &created.preset.id)?.meta.age, "");

        // Archiving prunes local-voice-meta.json alongside voice-traits.json.
        let archived = archive(root, &created.preset.id, &cleared_age.preset.revision, "")?;
        assert!(archived.is_dir());
        assert!(!local_meta_catalog(root)?.contains_key(&created.preset.id));
        Ok(())
    }
}
