//! Validate TEMP identity decisions and project their effects onto analysis rows.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::analysis::{ListenerKind, PovType, Segment, SegmentType, TempEntity};
use crate::identities::{
    CROWD, EXTRA_FEMALE, EXTRA_MALE, Gender, IdentityMap, LabelOwners, NARRATOR, is_group,
    is_system, name_key, valid_alias,
};
use crate::unicode::{is_alpha, trim};
use crate::{ScriptError, Value, nullable, schema_error};

const UNPROVEN_MERGE: &str =
    "Chưa đủ bằng chứng để gộp nhân vật tạm với nhân vật đã biết. Đoạn này cần duyệt lại.";
const UNPROVEN_PROMOTION: &str = "Không đủ bằng chứng tên riêng lặp lại; dùng vai phụ cố định.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Merge,
    Promote,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub temp_id: String,
    pub action: Action,
    #[serde(deserialize_with = "nullable")]
    pub speaker_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub canonical_name: Option<String>,
    pub gender: Gender,
    pub aliases: Vec<String>,
    pub evidence: Vec<Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconciliation {
    pub mappings: Vec<Mapping>,
}

impl Mapping {
    fn labels<'a>(&'a self, entity: &'a TempEntity) -> impl Iterator<Item = &'a str> {
        std::iter::once(entity.description.as_str())
            .chain(self.aliases.iter().map(String::as_str))
            .chain(
                self.canonical_name
                    .as_deref()
                    .filter(|_| self.action == Action::Promote),
            )
    }

    fn fallback(&mut self, id: &str, review: Option<&str>) {
        self.action = Action::Fallback;
        self.speaker_id = Some(id.into());
        self.canonical_name = None;
        self.aliases.clear();
        self.review = review.map(str::to_owned);
    }

    fn merge(&mut self, id: &str) {
        self.action = Action::Merge;
        self.speaker_id = Some(id.into());
        self.canonical_name = None;
    }
}

pub struct ReconcileContext<'a> {
    pub source: &'a str,
    pub identities: &'a IdentityMap,
    pub temps: &'a BTreeMap<String, TempEntity>,
    /// Verified short name to public ID, supplied by the volume prescan caller.
    pub verified_short_names: &'a BTreeMap<String, String>,
}

impl ReconcileContext<'_> {
    pub fn validate_wire(&self, raw: &Value) -> Result<Reconciliation, ScriptError> {
        self.validate(raw, true)
    }

    pub fn validate_receipt(&self, raw: &Value) -> Result<Reconciliation, ScriptError> {
        self.validate(raw, false)
    }

    fn validate(&self, raw: &Value, wire: bool) -> Result<Reconciliation, ScriptError> {
        let mut result: Reconciliation =
            serde_json::from_value(raw.clone()).map_err(schema_error)?;
        let mut owners = LabelOwners::new(
            self.identities.roster(),
            result
                .mappings
                .iter()
                .skip(1)
                .filter_map(|row| Some((row, self.temps.get(&row.temp_id)?)))
                .flat_map(|(row, entity)| row.labels(entity)),
        );
        let mut seen = BTreeSet::new();
        for (i, row) in result.mappings.iter_mut().enumerate() {
            let path = format!("/mappings/{i}");
            if wire && raw["mappings"][i].get("review").is_some() {
                return Err(ScriptError::new(
                    "schema",
                    "Review text is only allowed in saved decisions",
                )
                .at(path));
            }
            let entity = self
                .temps
                .get(&row.temp_id)
                .filter(|_| seen.insert(row.temp_id.clone()))
                .ok_or_else(|| {
                    ScriptError::new("temp_identity", "Each TEMP must be mapped exactly once")
                        .at(&path)
                })?;
            let mut saved_review = row.review.take().filter(|text| {
                !wire
                    && row.action == Action::Fallback
                    && row.aliases.is_empty()
                    && !trim(text).is_empty()
            });
            if wire {
                for evidence in &mut row.evidence {
                    crate::analysis::restore_quote(self.source, &mut evidence.quote);
                }
                if let Some(id) = row.speaker_id.as_mut() {
                    *id = self
                        .identities
                        .expand(id, row.action == Action::Merge, false)
                        .map_err(|error| error.at(&path))?;
                }
                if row.action == Action::Fallback && !is_fallback(row.speaker_id.as_deref()) {
                    return Err(ScriptError::new(
                        "identity",
                        "Fallback must use a fixed extra or crowd role",
                    )
                    .at(path));
                }
            } else if row.action == Action::Promote
                && let Some(id) = row
                    .speaker_id
                    .clone()
                    .filter(|id| self.identities.roster().contains_key(id))
            {
                row.merge(&id);
                saved_review = None;
            }
            self.validate_mapping(row, entity, saved_review, &mut owners)
                .map_err(|error| error.at(path))?;
        }
        if seen.len() != self.temps.len() {
            return Err(ScriptError::new(
                "temp_identity",
                "Reconciliation is missing TEMP mappings",
            ));
        }
        Ok(result)
    }

    fn validate_mapping(
        &self,
        row: &mut Mapping,
        entity: &TempEntity,
        saved_review: Option<String>,
        owners: &mut LabelOwners<'_>,
    ) -> Result<(), ScriptError> {
        let mut quotes = Vec::new();
        for evidence in &row.evidence {
            if trim(&evidence.quote).is_empty() || !self.source.contains(&evidence.quote) {
                return Err(ScriptError::new(
                    "evidence",
                    "Evidence must quote the chapter verbatim",
                ));
            }
            quotes.push(evidence.quote.clone());
        }
        let evidence = quotes.join("\n");
        if row
            .aliases
            .iter()
            .any(|alias| !valid_alias(alias) || !evidence.contains(alias))
        {
            return Err(ScriptError::new(
                "evidence",
                "Each alias must name one individual and appear in the source evidence",
            ));
        }
        if row.gender.conflicts(entity.gender) {
            return Err(ScriptError::new(
                "temp_identity",
                "Reconciliation contradicts the TEMP gender",
            ));
        }
        if row.gender == Gender::Unknown {
            row.gender = entity.gender;
        }
        if is_group(&entity.description) || row.canonical_name.as_deref().is_some_and(is_group) {
            row.fallback(CROWD, None);
        } else {
            self.choose_mapping(
                row,
                entity,
                &quotes,
                &evidence,
                saved_review.is_some(),
                owners,
            )?;
        }
        if row.action == Action::Fallback && saved_review.is_some() {
            row.review = saved_review;
        }
        Ok(())
    }

    fn choose_mapping(
        &self,
        row: &mut Mapping,
        entity: &TempEntity,
        quotes: &[String],
        evidence: &str,
        saved_review: bool,
        owners: &mut LabelOwners<'_>,
    ) -> Result<(), ScriptError> {
        let roster = self.identities.roster();
        let labels = row.labels(entity).map(name_key).collect();
        let owner = owners.find(&labels, None).map_err(|()| {
            ScriptError::new("alias", "Labels point to multiple registered characters")
        })?;
        let mut check_merge = None;
        if let Some(owner) = owner.filter(|_| !saved_review) {
            let belongs = |label: &str| {
                owner
                    .labels()
                    .any(|known| name_key(known) == name_key(label))
            };
            let description_owned = belongs(&entity.description);
            match row.action {
                Action::Merge => {
                    let candidate = row
                        .speaker_id
                        .as_ref()
                        .filter(|id| roster.contains_key(*id))
                        .ok_or_else(|| {
                            ScriptError::new("identity", "Merge requires a registered character")
                        })?;
                    if candidate != &owner.id {
                        return Err(ScriptError::new(
                            "alias",
                            "Alias belongs to another character",
                        ));
                    }
                    if row.canonical_name.is_some() {
                        return Err(ScriptError::new(
                            "identity",
                            "Merge cannot rename a character",
                        ));
                    }
                    if !description_owned {
                        check_merge = Some(owner);
                    }
                }
                Action::Promote => {
                    if row
                        .canonical_name
                        .as_deref()
                        .is_none_or(|name| !belongs(name) || !evidence.contains(name))
                        || quotes.is_empty()
                        || !evidence.contains(&entity.description)
                    {
                        return Err(ScriptError::new(
                            "alias",
                            "A name collision requires explicit merge evidence",
                        ));
                    }
                }
                Action::Fallback if !description_owned => {
                    return Err(ScriptError::new(
                        "alias",
                        "Alias belongs to another character",
                    ));
                }
                Action::Fallback => {}
            }
            check_gender(row.gender, owner.gender())?;
            row.merge(&owner.id);
        } else {
            match row.action {
                Action::Merge => {
                    let target = row
                        .speaker_id
                        .as_ref()
                        .and_then(|id| roster.get(id))
                        .ok_or_else(|| {
                            ScriptError::new("identity", "Merge requires a registered character")
                        })?;
                    if row.canonical_name.is_some() {
                        return Err(ScriptError::new(
                            "identity",
                            "Merge cannot rename a character",
                        ));
                    }
                    check_gender(row.gender, target.gender())?;
                    check_merge = Some(target);
                }
                Action::Promote => {
                    let name = row
                        .canonical_name
                        .as_deref()
                        .filter(|name| !trim(name).is_empty() && row.speaker_id.is_none())
                        .ok_or_else(|| {
                            ScriptError::new(
                                "identity",
                                "Promotion requires a name and no character ID",
                            )
                        })?;
                    if self.source.match_indices(name).take(2).count() < 2
                        || quotes.iter().collect::<BTreeSet<_>>().len() < 2
                        || !evidence.contains(name)
                        || !name.chars().any(is_alpha)
                    {
                        row.fallback(row.gender.fallback(), Some(UNPROVEN_PROMOTION));
                    }
                }
                Action::Fallback => {
                    if !is_fallback(row.speaker_id.as_deref()) || row.canonical_name.is_some() {
                        return Err(ScriptError::new(
                            "identity",
                            "Fallback requires a fixed extra or crowd role and a null name",
                        ));
                    }
                    if row.speaker_id.as_deref() != Some(CROWD) {
                        row.speaker_id = Some(row.gender.fallback().into());
                    }
                }
            }
        }
        if matches!(row.action, Action::Merge | Action::Promote) {
            // Ownership was checked together above. The aliases already passed
            // valid_alias during evidence validation.
            if !valid_alias(&entity.description) {
                return Err(ScriptError::new(
                    "alias",
                    "Alias must identify one individual",
                ));
            }
            if let Some(target) = check_merge {
                let verified =
                    self.verified_short_names.get(&entity.description) == Some(&target.id);
                if !quotes.iter().any(|quote| {
                    label_in_quote(&entity.description, quote)
                        && (verified || target.labels().any(|label| label_in_quote(label, quote)))
                }) {
                    row.fallback(row.gender.fallback(), Some(UNPROVEN_MERGE));
                }
            }
        }
        Ok(())
    }
}

fn is_fallback(id: Option<&str>) -> bool {
    matches!(id, Some(CROWD | EXTRA_MALE | EXTRA_FEMALE))
}

fn check_gender(temp: Gender, registered: Gender) -> Result<(), ScriptError> {
    if temp.conflicts(registered) {
        return Err(ScriptError::new(
            "temp_identity",
            "TEMP gender conflicts with the registered character",
        ));
    }
    Ok(())
}

fn name_character(ch: char) -> bool {
    // Python uses isdecimal, the Unicode Nd category, for the numeric word boundary.
    static DECIMAL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\A\p{Nd}\z").unwrap());
    ch == '_'
        || ch.to_lowercase().ne(ch.to_uppercase())
        || DECIMAL.is_match(ch.encode_utf8(&mut [0; 4]))
}

fn label_in_quote(label: &str, quote: &str) -> bool {
    let Some(first) = label.chars().next() else {
        return false;
    };
    let last = label.chars().next_back().expect("nonempty label");
    quote.match_indices(label).any(|(start, _)| {
        let left = quote[..start].chars().next_back();
        let right = quote[start + label.len()..].chars().next();
        !(name_character(first) && left.is_some_and(name_character)
            || name_character(last) && right.is_some_and(name_character))
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SegmentReview {
    pub unresolved_temp: bool,
    pub invalid_addressee: bool,
}

/// Apply finalized TEMP decisions to an unprotected segment. The caller assigns public IDs
/// to promoted characters and supplies them in `resolved`; review messages from mappings remain available.
pub fn remap_segment(
    segment: &Segment,
    resolved: &BTreeMap<String, String>,
    identities: &IdentityMap,
) -> Result<(Segment, SegmentReview), ScriptError> {
    let mut result = segment.clone();
    let mut review = SegmentReview::default();
    let remap = |id: &str| -> Result<String, ScriptError> {
        if let Some(chosen) = resolved.get(id) {
            return Ok(chosen.clone());
        }
        if crate::identities::is_temp(id) {
            return Err(ScriptError::new(
                "temp_identity",
                "TEMP has no finalized decision",
            ));
        }
        Ok(id.into())
    };
    let character = |id: &str| identities.roster().contains_key(id);
    let substituted = |id: &str| {
        resolved
            .get(id)
            .is_some_and(|id| matches!(id.as_str(), EXTRA_MALE | EXTRA_FEMALE))
    };
    review.unresolved_temp = substituted(&segment.speaker_id)
        || segment.pov_character_id.as_deref().is_some_and(substituted)
        || segment.addressee_id.as_deref().is_some_and(substituted);
    result.speaker_id = remap(&segment.speaker_id)?;
    if !(is_system(&result.speaker_id) || character(&result.speaker_id)) {
        return Err(ScriptError::new(
            "identity",
            "Finalized speaker is absent from the registry",
        ));
    }
    result.pov_character_id = segment
        .pov_character_id
        .as_deref()
        .map(remap)
        .transpose()?
        .filter(|id| character(id));
    if result.pov_type == PovType::FirstPerson
        && result.pov_character_id.is_none()
        && result.segment_type != SegmentType::Dialogue
    {
        result.speaker_id = NARRATOR.into();
    }
    if result.segment_type == SegmentType::Dialogue && result.speaker_id == NARRATOR {
        return Err(ScriptError::new(
            "identity",
            "Dialogue cannot use the system narrator",
        ));
    }
    result.addressee_id = segment.addressee_id.as_deref().map(remap).transpose()?;
    if result.addressee_kind == ListenerKind::Character
        && result
            .addressee_id
            .as_deref()
            .is_none_or(|id| !character(id))
    {
        if result.addressee_id.as_deref() == Some(CROWD) {
            result.addressee_kind = ListenerKind::Group;
        } else {
            result.addressee_kind = ListenerKind::Unknown;
            review.invalid_addressee = true;
        }
        result.addressee_id = None;
    }
    Ok((result, review))
}
