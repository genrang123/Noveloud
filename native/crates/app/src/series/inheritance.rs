use super::*;
use crate::analysis::direct::Edition;
use rusqlite::OptionalExtension;
use std::collections::HashSet;

pub const LEGACY_REVIEW: &str = "Bộ truyện · Cần đối chiếu nhân vật";

pub fn linked(root: &Path, key: &str, project: Option<&Path>) -> Result<Option<Link>> {
    Ok(find(&list(root)?, key, project))
}
pub fn bind(root: &Path, recipe: &mut Recipe, key: &str, project: Option<&Path>) -> Result<()> {
    let all = list(root)?;
    recipe.series = find(&all, key, project);
    let Some(l) = &recipe.series else {
        return Ok(());
    };
    let s = all
        .iter()
        .find(|s| s.id == l.id)
        .context("Unknown series")?;
    let v = s.volume(l)?;
    if v.options.settings
        && let Some(old) = s.settings(l.number)
    {
        recipe.speed = old.speed;
        recipe.bitrate = old.bitrate;
        recipe.pause_ms = old.pause_ms;
        recipe.format = old.format;
        recipe.split = old.split;
        recipe.stereo = old.stereo;
        recipe.cover = old.cover;
        recipe.intro = old.intro;
        recipe.preface = old.preface;
        recipe.notes = old.notes;
    }
    for (role, rule) in s.inherited(l.number, &recipe.engine, &recipe.language) {
        if role.is_empty() {
            recipe.voice = rule.voice;
        } else if let Some(voice) = recipe.roles.get_mut(&role) {
            *voice = rule.voice;
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct Assignment {
    pub roles: BTreeMap<String, Rule>,
    pub reserved: BTreeSet<String>,
}
pub fn prepare(
    ctx: &jobs::ContextJob,
    provider: &analysis::Options,
    book: &Book,
    recipe: &Recipe,
    profiles: &[Profile],
) -> Result<Assignment> {
    let Some(l) = &recipe.series else {
        return Ok(Assignment::default());
    };
    // Compare profiles outside the SQLite write transaction. A concurrent edit
    // invalidates this snapshot instead of overwriting newer roles or voice locks.
    let root = &ctx.workspace;
    let mut snapshot = list(root)?
        .into_iter()
        .find(|s| s.id == l.id)
        .context("Unknown series")?;
    snapshot.volume(l)?;
    let volume = snapshot.volumes.get_mut(&l.number).unwrap();
    volume.projects.insert(book.project_root()?.to_owned());
    volume.recipe.get_or_insert_with(|| recipe.clone());
    snapshot.identify(l.number, profiles)?;
    suggestion::resolve_pending(ctx, provider, &mut snapshot, l.number)?;
    ctx.control.checkpoint()?;
    edit(root, l.id, Some(snapshot.revision), |s| {
        *s = snapshot;
        let v = s.volume(l)?;
        let mut result = Assignment {
            roles: s.inherited(l.number, &recipe.engine, &recipe.language),
            ..Default::default()
        };
        if v.options.voices && v.options.people {
            for p in s.people.values() {
                if let Some(r) = p.voice(l.number, &recipe.engine, &recipe.language) {
                    result.reserved.insert(r.voice.clone());
                }
            }
        }
        Ok(result)
    })
}
fn record(
    s: &mut Series,
    n: u32,
    recipe: &Recipe,
    labels: &BTreeMap<String, String>,
    seed: bool,
) -> Result<()> {
    let v = &s.volumes[&n];
    for (role, voice) in recipe
        .roles
        .iter()
        .chain(std::iter::once((&String::new(), &recipe.voice)))
    {
        if voice.is_empty() {
            continue;
        }
        let id = if role.is_empty() {
            0
        } else if let Some(id) = v.roles.get(role) {
            *id
        } else {
            continue;
        };
        let p = s.people.get_mut(&id).context("Unknown person")?;
        if let Some(old) = p.voice(n, &recipe.engine, &recipe.language) {
            if old.voice == *voice {
                continue;
            }
            if seed {
                continue;
            }
            if old.locked
                && (if id == 0 {
                    v.options.narrator
                } else {
                    v.options.voices
                })
            {
                anyhow::bail!("Giọng đã khóa · {}. Hãy đổi giọng trong Bộ truyện.", p.name)
            }
        }
        let only = if id == 0 {
            !v.options.narrator
        } else {
            !v.options.voices
        };
        let rule = Rule {
            engine: recipe.engine.clone(),
            language: recipe.language.clone(),
            voice: voice.clone(),
            label: labels.get(voice).unwrap_or(voice).clone(),
            locked: true,
            from: n,
            only,
        };
        // Backfilling an earlier book must not erase deliberate changes in later volumes.
        let pos = p
            .voices
            .iter()
            .position(|v| v.from > n)
            .unwrap_or(p.voices.len());
        p.voices.insert(pos, rule);
    }
    Ok(())
}
pub fn publish_cast(root: &Path, cast: &Cast, recipe: &Recipe) -> Result<()> {
    let Some(l) = &recipe.series else {
        return Ok(());
    };
    edit(root, l.id, None, |s| {
        s.volume(l)?;
        let labels = cast
            .ids
            .iter()
            .cloned()
            .zip(cast.labels.iter().cloned())
            .collect();
        record(s, l.number, recipe, &labels, false)?;
        let v = s.volumes.get_mut(&l.number).unwrap();
        v.recipe = Some(recipe.clone());
        v.audio_project = Some(cast.project.clone());
        Ok(())
    })
}
pub fn register_audio(root: &Path, recipe: &Recipe, project: &Path) -> Result<()> {
    if let Some(l) = &recipe.series {
        edit(root, l.id, None, |s| {
            s.volume(l)?;
            let v = s.volumes.get_mut(&l.number).unwrap();
            v.projects.insert(project.into());
            v.audio_project = Some(project.to_owned());
            v.recipe = Some(recipe.clone());
            if recipe.roles.is_empty() {
                record(s, l.number, recipe, &BTreeMap::new(), true)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}
/// Import existing cast metadata locally, even if TTS stopped after casting.
pub fn seed(root: &Path, l: &Link, book: &Book, mut recipe: Recipe) -> Result<()> {
    let people = if book.has_characters {
        book.directory(root)?.people().to_vec()
    } else {
        vec![]
    };
    let mut saved = false;
    for idx in 0..book.languages.len() {
        if let Some(c) = local::optional_cast(root, book, idx, &recipe.engine)? {
            recipe.voice = c.voice;
            recipe.roles = jobs::roles(&c.speakers)?;
            saved = true;
            break;
        }
    }
    let translation = Edition::load(root, &l.key, &recipe.language)?;
    edit(root, l.id, None, |s| {
        s.volume(l)?;
        s.identify(l.number, &people)?;
        if let Some(edition) = translation {
            s.volumes
                .get_mut(&l.number)
                .unwrap()
                .context
                .insert(edition.target, terms(&edition.context));
        }
        if saved || !recipe.voice.is_empty() {
            recipe.series = Some(l.clone());
            record(s, l.number, &recipe, &BTreeMap::new(), true)?;
            let v = s.volumes.get_mut(&l.number).unwrap();
            v.recipe = Some(recipe);
            v.audio_project = Some(book.project_root()?.to_owned());
        }
        Ok(())
    })
}
pub fn link_export(root: &Path, edition: &Edition, path: &Path) -> Result<()> {
    if let Some(l) = linked(root, &edition.hash, None)? {
        let key = analysis::fingerprint(path)?;
        ensure!(
            linked(root, &key, None)?.is_none_or(|current| current == l),
            "Bản dịch đã thuộc tập khác"
        );
        edit(root, l.id, None, |s| {
            s.volume(&l)?;
            let v = s.volumes.get_mut(&l.number).unwrap();
            v.editions.insert(key);
            v.context
                .insert(edition.target.clone(), terms(&edition.context));
            Ok(())
        })?;
    }
    Ok(())
}
fn terms(context: &TranslationContext) -> TranslationContext {
    TranslationContext {
        glossary: context.glossary.clone(),
        address_rules: context.address_rules.clone(),
        ..Default::default()
    }
}
pub fn translation_seed(
    root: &Path,
    l: &Link,
    job: i64,
    target: &str,
) -> Result<TranslationContext> {
    // A resumed translation must see exactly the same initial terms as its first request.
    let mut db = open(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw: String = tx.query_row("SELECT profile FROM series WHERE id=?", [l.id], |r| {
        r.get(0)
    })?;
    let s: Series = serde_json::from_str(&raw)?;
    let v = s.volume(l)?;
    let key = params![l.id, l.number, job, target];
    let saved=tx.query_row(
        "SELECT seed FROM translation_seeds WHERE series_id=? AND volume=? AND job=? AND target=?",
        key,|r|r.get::<_,String>(0),
    ).optional()?;
    if let Some(seed) = saved {
        return Ok(serde_json::from_str(&seed)?);
    }
    let mut seed = TranslationContext::default();
    if v.options.terms {
        // Scan backwards to keep the last occurrence of each key, then restore their order.
        let mut seen_terms = HashSet::new();
        let mut seen_rules = HashSet::new();
        for (_, prior) in s.volumes.range(..l.number).rev() {
            if let Some(c) = prior.context.get(target) {
                for term in c.glossary.iter().rev() {
                    if seen_terms.insert(norm(&term.source)) {
                        seed.glossary.push(term.clone());
                    }
                }
                for rule in c.address_rules.iter().rev() {
                    if seen_rules.insert((&rule.speaker, &rule.listener)) {
                        seed.address_rules.push(rule.clone());
                    }
                }
            }
        }
        seed.glossary.reverse();
        seed.address_rules.reverse();
    }
    tx.execute(
        "INSERT INTO translation_seeds VALUES(?,?,?,?,?)",
        params![l.id, l.number, job, target, serde_json::to_string(&seed)?],
    )?;
    tx.commit()?;
    Ok(seed)
}
pub fn translated(root: &Path, l: &Link, project: &Path, edition: &Edition) -> Result<()> {
    edit(root, l.id, None, |s| {
        s.volume(l)?;
        let v = s.volumes.get_mut(&l.number).unwrap();
        v.projects.insert(project.into());
        v.context
            .insert(edition.target.clone(), terms(&edition.context));
        Ok(())
    })
}
