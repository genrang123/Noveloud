//! Request-local identity codes and canonical registry checks.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizer;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::unicode::{casefold, is_space, trim};
use crate::{Payload, ScriptError, Value};

pub const NARRATOR: &str = "SYS_NARRATOR";
pub const CROWD: &str = "SYS_CROWD";
pub const EXTRA_MALE: &str = "SYS_EXTRA_MALE";
pub const EXTRA_FEMALE: &str = "SYS_EXTRA_FEMALE";
const SYSTEM: [(&str, &str); 4] = [
    ("n", NARRATOR),
    ("g", CROWD),
    ("m", EXTRA_MALE),
    ("f", EXTRA_FEMALE),
];
const ID_FIELDS: &[&str] = &[
    "speaker_id",
    "pov_character_id",
    "canonical_id",
    "addressee_id",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gender {
    #[default]
    Unknown,
    Male,
    Female,
}

impl Gender {
    pub fn fallback(self) -> &'static str {
        if self == Self::Female {
            EXTRA_FEMALE
        } else {
            EXTRA_MALE
        }
    }

    pub(crate) fn conflicts(self, other: Self) -> bool {
        self != Self::Unknown && other != Self::Unknown && self != other
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Character {
    pub id: String,
    pub canonical_name: String,
    pub aliases: Vec<String>,
    /// The saved registry also admits gender values beyond the model's three choices.
    pub gender: String,
    pub traits: String,
}

impl Character {
    pub(crate) fn labels(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.canonical_name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    pub(crate) fn gender(&self) -> Gender {
        match self.gender.as_str() {
            "male" => Gender::Male,
            "female" => Gender::Female,
            _ => Gender::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
pub struct IdentityMap {
    roster: BTreeMap<String, Character>,
    codes: BTreeMap<String, String>,
    reverse: BTreeMap<String, String>,
    allowed: BTreeSet<String>,
}

impl IdentityMap {
    /// Assigns `c1`, `c2`, … by sorted public ID, regardless of input order.
    pub fn new(characters: impl IntoIterator<Item = Character>) -> Result<Self, ScriptError> {
        let mut roster = BTreeMap::new();
        for row in characters {
            if !row.id.starts_with("char_") || row.id.len() <= 5 || roster.contains_key(&row.id) {
                return Err(ScriptError::new(
                    "identity_map",
                    "Invalid or duplicate public character ID",
                ));
            }
            roster.insert(row.id.clone(), row);
        }
        let mut codes: BTreeMap<_, _> = SYSTEM
            .into_iter()
            .map(|(code, id)| (code.into(), id.into()))
            .collect();
        codes.extend(
            roster
                .keys()
                .enumerate()
                .map(|(i, id)| (format!("c{}", i + 1), id.clone())),
        );
        let reverse = codes
            .iter()
            .map(|(code, id)| (id.clone(), code.clone()))
            .collect();
        let allowed = roster.keys().cloned().collect();
        Ok(Self {
            roster,
            codes,
            reverse,
            allowed,
        })
    }

    pub fn roster(&self) -> &BTreeMap<String, Character> {
        &self.roster
    }

    pub fn allowed(&self) -> &BTreeSet<String> {
        &self.allowed
    }

    /// Expand a code or validate a public ID using the scope of the encoded request.
    pub fn expand(
        &self,
        value: &str,
        character_only: bool,
        allow_temp: bool,
    ) -> Result<String, ScriptError> {
        let identity = self.codes.get(value).map_or(value, String::as_str);
        if self.allowed.contains(identity)
            || (allow_temp && is_temp(identity))
            || (!character_only && is_system(identity))
        {
            Ok(identity.to_owned())
        } else {
            Err(ScriptError::new(
                "identity",
                "Identity is absent from the request or has the wrong role",
            ))
        }
    }

    /// Encode canonical request fields. The map then accepts only characters referenced by that request.
    pub fn encode_payload(&mut self, payload: &Payload) -> Result<Payload, ScriptError> {
        let mut referenced = BTreeSet::new();
        let mut result = self.encode_object(payload, &mut referenced)?;
        let registry = result
            .get_mut("registry")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| ScriptError::new("schema", "Expected a registry array"))?;
        let present: BTreeSet<_> = registry
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect();
        for id in &referenced {
            let code = &self.reverse[id];
            if !present.contains(code) {
                let mut row = json!(&self.roster[id]);
                row["id"] = json!(code);
                registry.push(row);
            }
        }
        registry.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
        self.allowed = referenced;
        Ok(result)
    }

    fn encode_id(
        &self,
        value: &Value,
        referenced: &mut BTreeSet<String>,
    ) -> Result<Value, ScriptError> {
        if value.is_null() {
            return Ok(Value::Null);
        }
        if let Some(id) = value.as_str() {
            if let Some(code) = self.reverse.get(id) {
                if self.roster.contains_key(id) {
                    referenced.insert(id.into());
                }
                return Ok(json!(code));
            }
            if is_temp(id) {
                return Ok(value.clone());
            }
        }
        Err(ScriptError::new(
            "identity",
            "Request context must use public IDs",
        ))
    }

    fn encode_value(
        &self,
        value: &Value,
        referenced: &mut BTreeSet<String>,
    ) -> Result<Value, ScriptError> {
        match value {
            Value::Object(object) => Ok(Value::Object(self.encode_object(object, referenced)?)),
            Value::Array(rows) => rows
                .iter()
                .map(|row| self.encode_value(row, referenced))
                .collect(),
            _ => Ok(value.clone()),
        }
    }

    fn encode_object(
        &self,
        object: &Payload,
        referenced: &mut BTreeSet<String>,
    ) -> Result<Payload, ScriptError> {
        let mut result = Payload::new();
        for (key, value) in object {
            let packed = match key.as_str() {
                "registry" => {
                    let rows = value
                        .as_array()
                        .ok_or_else(|| ScriptError::new("schema", "Expected a registry array"))?;
                    let mut registry = Vec::new();
                    for row in rows {
                        let row = row.as_object().ok_or_else(|| {
                            ScriptError::new("schema", "Expected a registry entry")
                        })?;
                        let id = row
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| self.roster.contains_key(*id))
                            .ok_or_else(|| {
                                ScriptError::new(
                                    "identity",
                                    "Registry entry is missing a public character ID",
                                )
                            })?;
                        let mut packed = self.encode_object(row, referenced)?;
                        packed.insert("id".into(), self.encode_id(&json!(id), referenced)?);
                        registry.push(Value::Object(packed));
                    }
                    Value::Array(registry)
                }
                "system_roles" => {
                    let roles = value.as_object().ok_or_else(|| {
                        ScriptError::new("schema", "Expected system roles object")
                    })?;
                    let mut packed = Payload::new();
                    for (id, label) in roles {
                        let code = self.encode_id(&json!(id), referenced)?;
                        packed.insert(code.as_str().expect("encoded string").into(), label.clone());
                    }
                    Value::Object(packed)
                }
                "prior_pov_character_ids" => {
                    let rows = value
                        .as_array()
                        .ok_or_else(|| ScriptError::new("schema", "Expected prior POV array"))?;
                    rows.iter()
                        .map(|row| self.encode_id(row, referenced))
                        .collect::<Result<Value, _>>()?
                }
                "address_preferences"
                | "manual_context"
                | "facts"
                | "segments"
                | "temp_entities" => self.encode_value(value, referenced)?,
                id if ID_FIELDS.contains(&id) => self.encode_id(value, referenced)?,
                _ => value.clone(),
            };
            result.insert(key.clone(), packed);
        }
        Ok(result)
    }
}

pub fn is_temp(id: &str) -> bool {
    id.strip_prefix("TEMP_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
    })
}

pub fn is_system(id: &str) -> bool {
    SYSTEM.iter().any(|&(_, role)| role == id)
}

pub fn name_key(name: &str) -> String {
    let normalized = ComposingNormalizer::new_nfc().normalize(name);
    let folded = casefold(&normalized);
    let mut normalized = String::new();
    for word in folded.split(is_space).filter(|word| !word.is_empty()) {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        for ch in word.chars() {
            match ch {
                'ā' => normalized.push_str("aa"),
                'ī' => normalized.push_str("ii"),
                'ū' => normalized.push_str("uu"),
                'ē' => normalized.push_str("ee"),
                'ō' => normalized.push_str("ou"),
                _ => normalized.push(ch),
            }
        }
    }
    normalized
}

const GROUP_NOUNS: &str = "crowd|group|students|classmates|boys|girls|people|voices|soldiers|guards|villagers|children|friends|audience|onlookers|spectators|everyone|everybody";
const GROUP_PREFIXES: &str = "the|a|an|some|all|many|several|other|remaining|noisy|angry|excited|surrounding|nearby|male|female|young|old|school|fellow|our|their";
static GROUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(concat!(
    r"\A(?:(?:(?:{prefixes}) )*(?:{nouns})(?: of .+)?",
    r"|.+ (?:and|&) (?:(?:his|her|their) )?(?:friends|classmates|companions|others)",
    r"|(?:a |the )?(?:group|crowd|chorus) of .+",
    r"|(?:nhóm|một nhóm|đám|một đám|các|những) (?:học sinh|sinh viên|nam sinh|nữ sinh|bạn|người|binh lính|lính|trẻ em|giọng nói|dân làng)(?: .+)?",
    r"|class (?:[0-9]+[- ]?[a-z]?|[a-z])|クラス[0-9a-z]+",
    r"|(?:{nouns}) (?:and|&) (?:{nouns})|.+ và (?:các bạn|bạn bè|đồng bọn)",
    r"|đám đông|mọi người|tất cả mọi người|cả lớp|cả nhóm|khán giả|các bạn|những người khác",
    r"|みんな|皆|皆さん|群衆|観客|生徒たち|学生たち|クラスメイトたち|彼ら|彼女ら)\z",
), prefixes = GROUP_PREFIXES, nouns = GROUP_NOUNS)).unwrap()
});

pub fn is_group(name: &str) -> bool {
    GROUP.is_match(name_key(name).trim_matches(|ch| " .!?…。！？".contains(ch)))
}

pub fn valid_alias(alias: &str) -> bool {
    let clean = trim(alias);
    !clean.is_empty()
        && !clean.starts_with("char_")
        && !clean.starts_with("SYS_")
        && !is_group(clean)
        && !matches!(
            name_key(clean).as_str(),
            "sys_narrator"
                | "narrator"
                | "người kể chuyện"
                | "người dẫn chuyện"
                | "sys_crowd"
                | "crowd"
                | "đám đông"
                | "sys_extra_male"
                | "extra_male"
                | "extra male"
                | "vai phụ nam"
                | "sys_extra_female"
                | "extra_female"
                | "extra female"
                | "vai phụ nữ"
        )
}

/// Track only labels requested by this response, even for a very large roster.
/// The first check scans the registry, stopping early on a conflict. Later
/// checks use the same snapshot, without adding any newly proposed aliases.
pub(crate) struct LabelOwners<'a> {
    roster: Option<&'a BTreeMap<String, Character>>,
    requested: HashMap<String, Owner<'a>>,
}

#[derive(Clone, Copy)]
enum Owner<'a> {
    Unknown,
    One(&'a Character),
    Multiple,
}

impl<'a> Owner<'a> {
    fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, owner) | (owner, Self::Unknown) => owner,
            (Self::One(a), Self::One(b)) if a.id == b.id => self,
            _ => Self::Multiple,
        }
    }
}

impl<'a> LabelOwners<'a> {
    /// Only later rows need cached answers. The first row is checked directly.
    pub(crate) fn new<'b>(
        roster: &'a BTreeMap<String, Character>,
        later_labels: impl Iterator<Item = &'b str>,
    ) -> Self {
        Self {
            roster: Some(roster),
            requested: later_labels
                .map(|label| (name_key(label), Owner::Unknown))
                .collect(),
        }
    }

    pub(crate) fn check_alias(
        &mut self,
        alias: &str,
        owner: &'a Character,
    ) -> Result<(), ScriptError> {
        if !valid_alias(alias) {
            return Err(ScriptError::new(
                "alias",
                "Alias must identify one individual",
            ));
        }
        let key = name_key(alias);
        let conflict = if let Some(roster) = self.roster.filter(|_| self.requested.is_empty()) {
            // A single analysis alias needs no index or scan of its own character.
            roster
                .values()
                .any(|row| row.id != owner.id && row.labels().any(|label| name_key(label) == key))
        } else {
            self.find(&BTreeSet::from([key]), Some(owner)).is_err()
        };
        if conflict {
            return Err(ScriptError::new(
                "alias",
                "Alias belongs to another character",
            ));
        }
        Ok(())
    }

    /// An analysis alias already has a claimed owner. Reconciliation must
    /// discover a single owner across the description, aliases and proposed name.
    pub(crate) fn find(
        &mut self,
        keys: &BTreeSet<String>,
        claimed: Option<&'a Character>,
    ) -> Result<Option<&'a Character>, ()> {
        let mut owner = claimed.map_or(Owner::Unknown, Owner::One);
        if let Some(roster) = self.roster.take() {
            for row in roster.values() {
                for label in row.labels() {
                    let key = name_key(label);
                    if let Some(entry) = self.requested.get_mut(&key) {
                        *entry = entry.union(Owner::One(row));
                    }
                    if keys.contains(&key) {
                        owner = owner.union(Owner::One(row));
                        if matches!(owner, Owner::Multiple) {
                            return Err(());
                        }
                        if self.requested.is_empty() {
                            break;
                        }
                    }
                }
            }
        } else {
            for key in keys {
                owner = owner.union(self.requested[key]);
            }
        }
        match owner {
            Owner::Unknown => Ok(None),
            Owner::One(row) => Ok(Some(row)),
            Owner::Multiple => Err(()),
        }
    }
}
