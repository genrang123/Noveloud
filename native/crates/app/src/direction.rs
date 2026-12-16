//! Map display-only selector indices to immutable public IDs from one revision.
mod preview;
use super::*;
use anyhow::{Context, ensure};
pub use preview::{assign_role_action, preview_direction, preview_role};
use reader_storage::editing::{AddressScope, AddressTerms, Direction, DirectionDraft};
use slint::Model;

const GENDERS: [&str; 5] = ["unknown", "male", "female", "other", "nonbinary"];

fn fill_address(value: &mut AddressValues, terms: Option<&AddressTerms>) {
    if let Some(terms) = terms {
        value.first = terms.self_term.as_str().into();
        value.second = terms.address_term.as_str().into();
        value.note = terms.note.as_str().into();
        value.approved = terms.approved;
        value.present = true;
    }
}

fn scene_indices(d: &Direction, start: i64, end: i64) -> (i32, i32) {
    let passages = d.passages();
    let from = passages
        .iter()
        .position(|p| p.0 == start)
        .map_or(-1, |i| i as i32);
    let to = passages
        .iter()
        .position(|p| p.1 == end)
        .map_or(-1, |i| i as i32);
    (from, to)
}

pub fn show_address(ui: &Studio, d: &Direction, scope: i32) {
    let mut value = AddressValues {
        scope,
        first: Default::default(),
        second: Default::default(),
        note: Default::default(),
        approved: true,
        present: false,
        remove: false,
        start: -1,
        end: -1,
        from: -1,
        to: -1,
    };
    match scope {
        0 => fill_address(&mut value, d.address(AddressScope::Default)),
        1 => fill_address(&mut value, d.address(AddressScope::FromHere)),
        2 => {
            let (bounds, terms) = match d.scene() {
                Some((start, end, terms)) => ((start, end), Some(terms)),
                None => (d.current_passage(), None),
            };
            let (from, to) = scene_indices(d, bounds.0, bounds.1);
            value.start = i32::try_from(bounds.0).unwrap_or(i32::MAX);
            value.end = i32::try_from(bounds.1).unwrap_or(i32::MAX);
            value.from = from;
            value.to = to;
            fill_address(&mut value, terms);
        }
        _ => {}
    }
    ui.set_saved_address(value.clone());
    ui.set_address(value);
}

pub fn address_draft(ui: &Studio) -> Result<(AddressScope, Option<AddressTerms>)> {
    let values = ui.get_address();
    let saved = ui.get_saved_address();
    ensure!(
        values.scope == saved.scope
            && (!values.remove
                || (saved.present && values.start == saved.start && values.end == saved.end)),
        "Invalid address draft"
    );
    let scope = match saved.scope {
        0 => AddressScope::Default,
        1 => AddressScope::FromHere,
        2 => {
            ensure!(
                values.start >= 0 && values.end > values.start,
                "Invalid scene range"
            );
            AddressScope::Scene {
                start: i64::from(values.start),
                end: i64::from(values.end),
            }
        }
        _ => anyhow::bail!("Invalid address scope"),
    };
    Ok((
        scope,
        (!values.remove).then(|| AddressTerms {
            self_term: values.first.to_string(),
            address_term: values.second.to_string(),
            note: values.note.to_string(),
            approved: values.approved,
        }),
    ))
}

fn pause_label(chars: &[char], offset: usize) -> String {
    let at = offset.min(chars.len());
    let clean = |span: &[char]| {
        span.iter()
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let left = clean(&chars[at.saturating_sub(12)..at]);
    let right = clean(&chars[at..(at + 12).min(chars.len())]);
    format!("… {left} ▸ {right} …")
}

const MOODS: [&str; 4] = ["neutral", "happy", "sad", "angry"];
const GAPS: [&str; 3] = ["", "shorter", "longer"];
const EXTRAS: [&str; 3] = ["SYS_CROWD", "SYS_EXTRA_MALE", "SYS_EXTRA_FEMALE"];
const NARRATOR: [&str; 1] = ["SYS_NARRATOR"];
const LISTENERS: [&str; 3] = ["unknown", "self", "group"];
fn systems(dialogue: bool) -> &'static [&'static str] {
    if dialogue { &EXTRAS } else { &NARRATOR }
}
fn index(values: &[&str], value: &str) -> i32 {
    values
        .iter()
        .position(|v| *v == value)
        .map_or(-1, |i| i as i32)
}
fn identity(direction: &Direction, system: &[&str], value: &str) -> i32 {
    direction
        .people()
        .iter()
        .position(|p| p.id == value)
        .map_or_else(|| index(system, value), |i| (system.len() + i) as i32)
}
pub fn show(ui: &Studio, d: &Direction) {
    let labels = |items: &[(&str, &str)]| {
        model(
            items
                .iter()
                .map(|(vi, en)| tr(ui, vi, en))
                .chain(d.people().iter().map(|p| p.name.as_str().into()))
                .collect(),
        )
    };
    ui.set_actor_names(if d.dialogue() {
        labels(&[
            ("Đám đông", "Crowd"),
            ("Vai phụ nam", "Male extra"),
            ("Vai phụ nữ", "Female extra"),
        ])
    } else {
        labels(&[("Ngôi thứ ba", "Third person")])
    });
    ui.set_listener_names(labels(&[
        ("Chưa rõ", "Unknown"),
        ("Tự nói", "Self"),
        ("Nhóm", "Group"),
    ]));
    ui.set_profiles(model(
        d.people()
            .iter()
            .map(|p| CharacterCard {
                name: p.name.as_str().into(),
                role: p.voice_role.as_str().into(),
                aliases: p.aliases.join("\n").into(),
                traits: p.traits.as_str().into(),
                gender: GENDERS
                    .iter()
                    .position(|g| *g == p.gender)
                    .unwrap_or_default() as i32,
                passages: i32::try_from(p.passages).unwrap_or(i32::MAX),
                chapter_count: i32::try_from(p.chapter_count).unwrap_or(i32::MAX),
            })
            .collect(),
    ));
    let passages = d.passages();
    ui.set_direction_passage_names(model(
        passages
            .iter()
            .enumerate()
            .map(|(i, _)| format!("{} {}", tr(ui, "Đoạn", "Passage"), i + 1).into())
            .collect(),
    ));
    ui.set_direction_passage_starts(model(
        passages
            .iter()
            .map(|&(start, _)| i32::try_from(start).unwrap_or(i32::MAX))
            .collect(),
    ));
    ui.set_direction_passage_ends(model(
        passages
            .iter()
            .map(|&(_, end)| i32::try_from(end).unwrap_or(i32::MAX))
            .collect(),
    ));
    show_address(ui, d, -1);
    ui.set_can_address(d.can_address());
    ui.set_is_dialogue(d.dialogue());
    ui.set_direction_text(d.text.as_str().into());
    let draft = d.draft();
    // Offer every internal boundary used by the speech worker. Unchanged
    // automatic rows remain absent from SQLite. Preserve existing custom marks.
    let chars: Vec<_> = d.text.chars().collect();
    let mut marks: std::collections::BTreeMap<_, _> = draft
        .interior
        .iter()
        .map(|(offset, level)| (*offset, index(&GAPS, level).max(0)))
        .collect();
    let mut parts = reader_script::reading::speech_parts(&d.text);
    parts.pop();
    for (_, offset, _) in parts {
        marks.entry(offset).or_insert(0);
    }
    let pauses: Vec<PauseItem> = marks
        .into_iter()
        .map(|(offset, level)| PauseItem {
            offset: i32::try_from(offset).unwrap_or(i32::MAX),
            level,
            label: pause_label(&chars, offset).into(),
        })
        .collect();
    ui.set_saved_direction_pauses(model(pauses.clone()));
    ui.set_direction_pauses(model(pauses));
    let values = DirectionValues {
        actor: identity(d, systems(d.dialogue()), &draft.speaker),
        listener: identity(d, &LISTENERS, &draft.listener),
        emotion: index(&MOODS, &draft.emotion).max(0),
        pause: index(&GAPS, &draft.pause),
        changed_pauses: 0,
        chapter: false,
    };
    ui.set_saved_direction(values.clone());
    ui.set_direction(values);
}
pub fn draft(ui: &Studio, d: &Direction) -> Result<DirectionDraft> {
    let v = ui.get_direction();
    let id = |i: i32, system: &[&str]| -> Result<String> {
        let i = usize::try_from(i)?;
        if let Some(s) = system.get(i) {
            return Ok(s.to_string());
        }
        Ok(d.people()
            .get(i - system.len())
            .context("Unknown character")?
            .id
            .clone())
    };
    let mut draft = d.draft();
    let baseline = ui.get_saved_direction();
    if baseline.actor != v.actor {
        draft.speaker = id(v.actor, systems(d.dialogue()))?;
    }
    if baseline.listener != v.listener {
        draft.listener = id(v.listener, &LISTENERS)?;
    }
    if baseline.emotion != v.emotion {
        draft.emotion = MOODS
            .get(v.emotion as usize)
            .context("Invalid emotion")?
            .to_string();
    }
    draft.pause = GAPS
        .get(v.pause as usize)
        .context("Invalid pause")?
        .to_string();
    let mut interior = Vec::new();
    for item in ui.get_direction_pauses().iter() {
        let offset = usize::try_from(item.offset).context("Invalid pause")?;
        let level = GAPS.get(item.level as usize).context("Invalid pause")?;
        if level.is_empty() {
            continue;
        }
        ensure!(
            offset > 0 && interior.last().is_none_or(|(last, _)| *last < offset),
            "Invalid pause"
        );
        interior.push((offset, (*level).to_string()));
    }
    draft.interior = interior;
    draft.chapter_pov = v.chapter;
    ensure!(
        d.dialogue() || !v.chapter || v.actor >= 0,
        "Unknown character"
    );
    Ok(draft)
}
pub fn close(ui: &Studio) {
    ui.set_can_address(false);
    ui.set_address(Default::default());
    ui.set_saved_address(Default::default());
    ui.set_direction(ui.get_saved_direction());
    ui.set_actor_names(Default::default());
    ui.set_listener_names(Default::default());
    ui.set_profiles(Default::default());
    ui.set_direction_text(Default::default());
    ui.set_direction_passage_names(Default::default());
    ui.set_direction_passage_starts(Default::default());
    ui.set_direction_passage_ends(Default::default());
    ui.set_direction_pauses(Default::default());
    ui.set_saved_direction_pauses(Default::default());
    ui.invoke_studio_page(0);
}
