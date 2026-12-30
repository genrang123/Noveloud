//! Local compatibility checks for automatic choices. Manual assignments and
//! locked voices are never rewritten based on a profile label.
use super::*;
#[cfg(test)]
mod tests;
use reader_script::identities::{EXTRA_FEMALE, EXTRA_MALE, Gender};
use reader_storage::editing::Profile;

pub(crate) fn has_both_extras(roles: &BTreeMap<String, String>) -> bool {
    roles.contains_key(EXTRA_MALE) && roles.contains_key(EXTRA_FEMALE)
}

pub(crate) fn extra(name: &str) -> Option<Gender> {
    match name {
        EXTRA_FEMALE => Some(Gender::Female),
        EXTRA_MALE => Some(Gender::Male),
        _ => None,
    }
}

pub(crate) fn parse(value: &str) -> Gender {
    match crate::voices::gender_to_index(value) {
        1 => Gender::Female,
        2 => Gender::Male,
        _ => Gender::Unknown,
    }
}

// Loaded on the voice worker thread. The picker still offers every variant,
// while automatic casting considers each base voice only once.
#[derive(Default)]
pub(crate) struct DraftCatalog {
    pub genders: Genders,
    disabled: BTreeSet<String>,
}

impl DraftCatalog {
    pub(crate) fn load(
        root: &Path,
        book: &reader_storage::Book,
        engine: &str,
        voices: &[&reader_speech::Voice],
    ) -> Result<Self> {
        let omni = jobs::canonical_engine(engine) == jobs::OMNI_LOCAL;
        let (traits, meta) = if omni {
            (catalog(root)?, crate::voices::local_meta_catalog(root)?)
        } else {
            Default::default()
        };
        let mut disabled = BTreeSet::new();
        let mut base = BTreeMap::new();
        for voice in voices.iter().filter(|v| v.is_base_voice()) {
            if !crate::voices::ai_enabled_in(&meta, &voice.id) {
                disabled.insert(voice.id.clone());
            }
            let info = traits.get(&voice.id).cloned().unwrap_or_else(|| {
                crate::voices::infer_traits_from_description(&voice.description)
            });
            base.insert(voice.id.clone(), parse(&info.gender));
        }
        let directory = book
            .has_characters
            .then(|| book.directory(root))
            .transpose()?;
        let genders = Genders::new(directory.as_ref().map_or(&[], |d| d.people()), base);
        Ok(Self { genders, disabled })
    }

    pub(crate) fn allows(&self, voice: &str, ai: bool) -> bool {
        self.genders.voices.contains_key(voice) && !(ai && self.disabled.contains(voice))
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Genders {
    roles: BTreeMap<String, Gender>,
    voices: BTreeMap<String, Gender>,
}

impl Genders {
    pub(crate) fn new(people: &[Profile], voices: BTreeMap<String, Gender>) -> Self {
        let mut result = Self {
            roles: BTreeMap::new(),
            voices,
        };
        result.update_people(people);
        result
    }

    pub(crate) fn update_people(&mut self, people: &[Profile]) {
        self.roles = people
            .iter()
            .map(|p| (p.voice_role.trim().to_owned(), parse(&p.gender)))
            .collect();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.roles.is_empty() && self.voices.is_empty()
    }

    /// Lower is better. Never use a known opposite voice for an automatic choice.
    pub(crate) fn rank(&self, role: &str, voice: &str) -> Option<u8> {
        let want = extra(role)
            .or_else(|| self.roles.get(role).copied())
            .unwrap_or_default();
        let have = self.voices.get(voice).copied().unwrap_or_default();
        match (want, have) {
            (Gender::Unknown, _) => Some(0),
            (_, Gender::Unknown) => Some(1),
            _ if want == have => Some(0),
            _ => None,
        }
    }

    /// Preserve an AI choice when compatible. If it conflicts, repair locally
    /// without changing the request fingerprint or sending a second request.
    pub(crate) fn suggestion<'a>(
        &self,
        role: &str,
        proposed: &'a str,
        voices: &'a [String],
        used: &BTreeSet<&str>,
    ) -> Result<&'a str> {
        if self.rank(role, proposed) == Some(0) {
            return Ok(proposed);
        }
        voices
            .iter()
            .filter_map(|v| {
                let rank = self.rank(role, v)?;
                Some(((rank, used.contains(v.as_str()), v != proposed), v.as_str()))
            })
            .min_by_key(|(score, _)| *score)
            .map(|(_, id)| id)
            .context("No matching voice for this role")
    }
}

impl Cast {
    // A reopened pre-upgrade checkpoint has no gender metadata. Restore it
    // on a copy so the original JSON remains usable for Queue::edit_cast.
    pub(crate) fn review_legacy(&mut self, root: &Path) -> Result<()> {
        if !self.genders.is_empty() {
            return Ok(());
        }
        let book = open_project(&self.project)?;
        let directory = book
            .has_characters
            .then(|| book.directory(root))
            .transpose()?;
        let voices = if jobs::canonical_engine(&self.recipe.engine) == jobs::OMNI_LOCAL {
            crate::voices::list_profile_summaries(root)?
                .into_iter()
                .map(|p| (p.voice.id, parse(&p.traits.gender)))
                .collect()
        } else if self.recipe.engine.starts_with("tts:") {
            let db = reader_tts_api::store::Store::open(root)?;
            let source = db.resolve(&self.recipe.engine)?;
            db.compatible(&source, &self.recipe.language, true)?
                .into_iter()
                .map(|v| (v.id, parse(&v.gender)))
                .collect()
        } else {
            BTreeMap::new()
        };
        let genders = Genders::new(directory.as_ref().map_or(&[], |d| d.people()), voices);
        for role in &self.roles {
            if !role.locked
                && let Some(id) = role.voice.and_then(|i| self.ids.get(i))
            {
                ensure!(
                    genders.rank(&role.name, id).is_some(),
                    "Giọng tự chọn không phù hợp. Hãy ghép giọng lại. · Match voices again."
                );
            }
        }
        self.genders = genders;
        Ok(())
    }

    /// Apply the validated indices in two passes. Keep valid matches before
    /// looking for unused alternatives for incompatible suggestions and extras.
    pub(super) fn match_voices(
        &mut self,
        pending: &[usize],
        proposals: &[(Option<usize>, bool)],
        used: &mut BTreeSet<usize>,
        mut replace: Vec<usize>,
    ) {
        for (&index, &(voice, near)) in pending.iter().zip(proposals) {
            let role = &mut self.roles[index];
            role.near = near;
            let Some(voice) = voice.filter(|i| !used.contains(&(i + 1))) else {
                continue;
            };
            if self.genders.rank(&role.name, &self.ids[voice]).is_none() {
                replace.push(index);
            } else {
                role.voice = Some(voice);
                used.insert(voice + 1);
            }
        }
        for (i, role) in self.roles.iter().enumerate() {
            if extra(&role.name).is_some()
                && !role.locked
                && role.voice.is_none()
                && !replace.contains(&i)
            {
                replace.push(i);
            }
        }
        for i in replace {
            let role = &mut self.roles[i];
            if let Some(voice) = self.ids.iter().enumerate().position(|(index, id)| {
                !used.contains(&(index + 1)) && self.genders.rank(&role.name, id) == Some(0)
            }) {
                role.voice = Some(voice);
                role.near = true;
                used.insert(voice + 1);
            }
        }
    }
}
