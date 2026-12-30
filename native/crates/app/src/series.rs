//! Series membership is explicit. Project IDs and model character IDs are local to a book.
mod inheritance;
pub mod library;
mod suggestion;
/// Build fresh output paths. The renderer reuses matching clips, including unchanged roles.
pub fn rebuilds(
    root: &Path,
    s: &Series,
    id: u64,
    rule: &Rule,
) -> Result<Vec<crate::queue::NewJob>> {
    let mut jobs = vec![];
    let mut reserved = vec![];
    for (&n, v) in &s.volumes {
        if !rule.covers(n) {
            continue;
        }
        let Some(recipe) = v
            .recipe
            .as_ref()
            .filter(|r| r.engine == rule.engine && r.language == rule.language)
        else {
            continue;
        };
        let role = if id == 0 {
            String::new()
        } else if let Some((role, _)) = v.roles.iter().find(|(_, i)| **i == id) {
            role.clone()
        } else {
            continue;
        };
        let Some(project) = v
            .audio_project
            .as_ref()
            .filter(|p| p.parent() == Some(root.join("Books").as_path()) && p.is_dir())
        else {
            continue;
        };
        if id != 0 && !recipe.roles.contains_key(&role) {
            continue;
        }
        let mut recipe = recipe.clone();
        let book = crate::production::open_project(project)?;
        let edition = book
            .languages
            .iter()
            .find(|v| *v == "original" || **v == recipe.language)
            .context("Missing edition")?;
        for (key, r) in s.inherited(n, &recipe.engine, &recipe.language) {
            if key.is_empty() {
                recipe.voice = r.voice
            } else {
                recipe.roles.insert(key, r.voice);
            }
        }
        if role.is_empty() {
            if recipe.voice == rule.voice {
                continue;
            }
            recipe.voice = rule.voice.clone()
        } else {
            if recipe.roles.get(&role) == Some(&rule.voice) {
                continue;
            }
            recipe.roles.insert(role, rule.voice.clone());
        }
        let plan = crate::production::Plan::build(recipe, &book, edition, None, &reserved)?;
        plan.task()?;
        jobs.push(plan.job(&book.title)?);
        reserved.push(plan.destination);
    }
    Ok(jobs)
}
pub use inheritance::*;
#[cfg(test)]
mod tests;
use crate::{analysis, casting::Cast, jobs, local, production::Recipe};
use anyhow::{Context, Result, ensure};
use reader_ai::direct::TranslationContext;
use reader_storage::{Book, editing::Profile};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Link {
    pub id: i64,
    pub number: u32,
    pub key: String,
}
pub fn job_link(job: &crate::queue::JobRecord) -> Option<Link> {
    let v: serde_json::Value = serde_json::from_str(&job.payload_json).ok()?;
    serde_json::from_value(
        v.get("series")
            .or_else(|| v.get("recipe")?.get("series"))?
            .clone(),
    )
    .ok()
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Options {
    pub narrator: bool,
    pub voices: bool,
    pub people: bool,
    pub settings: bool,
    pub terms: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            narrator: true,
            voices: true,
            people: true,
            settings: true,
            terms: true,
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Person {
    pub name: String,
    pub aliases: BTreeSet<String>,
    pub gender: String,
    pub traits: String,
    pub voices: Vec<Rule>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Rule {
    pub engine: String,
    pub language: String,
    pub voice: String,
    pub label: String,
    pub locked: bool,
    pub from: u32,
    pub only: bool,
}
impl Rule {
    fn covers(&self, n: u32) -> bool {
        self.from == n || (!self.only && n > self.from)
    }
}
impl Person {
    pub fn voice(&self, n: u32, engine: &str, lang: &str) -> Option<&Rule> {
        self.voices
            .iter()
            .rev()
            .find(|v| v.engine == engine && v.language == lang && v.covers(n))
    }
    pub fn assign(&mut self, v: Rule) {
        self.voices.retain(|old| {
            old.engine != v.engine
                || old.language != v.language
                || if v.only {
                    !old.only || v.from != old.from
                } else {
                    old.from < v.from
                }
        });
        self.voices.push(v);
    }
    fn labels(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub aliases: Vec<String>,
    pub gender: String,
    pub traits: String,
    pub candidates: Vec<u64>,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Volume {
    pub key: String,
    pub title: String,
    pub projects: BTreeSet<PathBuf>,
    #[serde(default)]
    pub audio_project: Option<PathBuf>,
    #[serde(default)]
    pub editions: BTreeSet<String>,
    pub options: Options,
    pub roles: BTreeMap<String, u64>,
    // Existing databases use this key for matches deferred until the next AI cast.
    pub review: BTreeMap<String, Identity>,
    pub recipe: Option<Recipe>,
    pub context: BTreeMap<String, TranslationContext>,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Series {
    pub id: i64,
    pub name: String,
    pub volumes: BTreeMap<u32, Volume>,
    pub people: BTreeMap<u64, Person>,
    pub next_id: u64,
    pub revision: u64,
}
#[derive(Clone)]
pub struct Source {
    pub key: String,
    pub title: String,
    pub project: Option<PathBuf>,
}
impl Source {
    pub fn project(book: &Book) -> Result<Self> {
        let project = book.project_root()?.to_owned();
        let original = project.join("source/original.epub");
        let key = if original.is_file() {
            analysis::fingerprint(&original)?
        } else {
            book.cache_id(0)
        };
        Ok(Self {
            key,
            title: book.title.clone(),
            project: Some(project),
        })
    }
}
fn open(root: &Path) -> Result<Connection> {
    let db = Connection::open(root.join("series.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS series(id INTEGER PRIMARY KEY AUTOINCREMENT, name_key TEXT UNIQUE NOT NULL, profile TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS translation_seeds(series_id INTEGER,volume INTEGER,job INTEGER,target TEXT,seed TEXT NOT NULL,PRIMARY KEY(series_id,volume,job,target));")?;
    Ok(db)
}
fn read(db: &Connection) -> Result<Vec<Series>> {
    let mut stmt = db.prepare("SELECT profile FROM series ORDER BY id")?;
    stmt.query_map([], |r| r.get::<_, String>(0))?
        .map(|r| Ok(serde_json::from_str(&r?)?))
        .collect()
}
pub fn list(root: &Path) -> Result<Vec<Series>> {
    if !root.join("series.sqlite3").try_exists()? {
        return Ok(vec![]);
    }
    read(&open(root)?)
}
fn norm(s: &str) -> String {
    reader_script::casefold(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}
fn save(db: &Connection, s: &mut Series) -> Result<()> {
    s.revision += 1;
    ensure!(
        db.execute(
            "UPDATE series SET profile=? WHERE id=?",
            params![serde_json::to_string(s)?, s.id]
        )? == 1,
        "Series changed"
    );
    Ok(())
}
pub fn edit<T>(
    root: &Path,
    id: i64,
    revision: Option<u64>,
    change: impl FnOnce(&mut Series) -> Result<T>,
) -> Result<T> {
    let mut db = open(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw: String = tx.query_row("SELECT profile FROM series WHERE id=?", [id], |r| r.get(0))?;
    let mut s: Series = serde_json::from_str(&raw)?;
    ensure!(
        s.id == id && revision.is_none_or(|v| v == s.revision),
        "Bộ truyện đã thay đổi. Mở lại để cập nhật."
    );
    let result = change(&mut s)?;
    save(&tx, &mut s)?;
    tx.commit()?;
    Ok(result)
}
pub fn find(all: &[Series], key: &str, project: Option<&Path>) -> Option<Link> {
    all.iter().find_map(|s| {
        s.volumes
            .iter()
            .find(|(_, v)| {
                v.key == key
                    || v.editions.contains(key)
                    || project.is_some_and(|p| v.projects.contains(p))
            })
            .map(|(&number, v)| Link {
                id: s.id,
                number,
                key: v.key.clone(),
            })
    })
}
pub fn attach(
    root: &Path,
    existing: Option<i64>,
    name: &str,
    start: u32,
    sources: &[Source],
    opts: &Options,
) -> Result<i64> {
    ensure!(
        start > 0 && !sources.is_empty() && start as usize + sources.len() <= 1000000,
        "Số tập không hợp lệ"
    );
    let mut db = open(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let all = read(&tx)?;
    let mut s = if let Some(id) = existing {
        all.iter()
            .find(|s| s.id == id)
            .context("Unknown series")?
            .clone()
    } else {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 160 && !name.chars().any(char::is_control),
            "Nhập tên bộ truyện"
        );
        ensure!(
            tx.execute(
                "INSERT OR IGNORE INTO series(name_key,profile)VALUES(?,'{}')",
                [norm(name)]
            )? == 1,
            "Tên bộ truyện đã tồn tại"
        );
        Series {
            id: tx.last_insert_rowid(),
            name: name.into(),
            people: BTreeMap::from([(0, Person::default())]),
            ..Default::default()
        }
    };
    let mut seen = BTreeSet::new();
    for (i, src) in sources.iter().enumerate() {
        let n = start + i as u32;
        ensure!(seen.insert(&src.key), "Trùng tệp trong danh sách");
        let prior = find(&all, &src.key, src.project.as_deref());
        ensure!(
            src.project.as_ref().is_none_or(|p| !s
                .volumes
                .iter()
                .any(|(num, v)| *num != n && v.projects.contains(p))),
            "Dự án đã thuộc tập khác"
        );
        ensure!(
            prior.as_ref().is_none_or(|l| l.id == s.id && l.number == n),
            "Sách đã thuộc tập khác. Tách khỏi bộ trước khi chuyển."
        );
        ensure!(
            !s.volumes.contains_key(&n) || prior.is_some(),
            "Tập {n} đã có sách"
        );
        let v = s.volumes.entry(n).or_insert_with(|| Volume {
            key: src.key.clone(),
            title: src.title.clone(),
            ..Default::default()
        });
        v.options = opts.clone();
        if let Some(p) = &src.project {
            v.projects.insert(p.clone());
        }
    }
    save(&tx, &mut s)?;
    tx.commit()?;
    Ok(s.id)
}
impl Series {
    pub fn volume(&self, l: &Link) -> Result<&Volume> {
        self.volumes
            .get(&l.number)
            .filter(|v| self.id == l.id && v.key == l.key)
            .context("Liên kết tập đã thay đổi")
    }
    fn add(&mut self, item: &Identity) -> u64 {
        self.next_id += 1;
        self.people.insert(
            self.next_id,
            Person {
                name: item.name.clone(),
                gender: item.gender.clone(),
                traits: item.traits.clone(),
                aliases: item.aliases.iter().cloned().collect(),
                ..Default::default()
            },
        );
        self.next_id
    }
    fn resolve(&mut self, n: u32, role: &str, target: Option<u64>) -> Result<()> {
        let item = self
            .volumes
            .get_mut(&n)
            .context("Unknown volume")?
            .review
            .remove(role)
            .context("Unknown role")?;
        let id = target.unwrap_or_else(|| self.add(&item));
        ensure!(
            id != 0
                && self.people.contains_key(&id)
                && !self.volumes[&n].roles.values().any(|v| *v == id),
            "Nhân vật đã có vai trong tập này"
        );
        let p = self.people.get_mut(&id).unwrap();
        for name in std::iter::once(item.name).chain(item.aliases) {
            if norm(&name) != norm(&p.name) {
                p.aliases.insert(name);
            }
        }
        self.volumes
            .get_mut(&n)
            .unwrap()
            .roles
            .insert(role.into(), id);
        Ok(())
    }
    pub fn identify(&mut self, n: u32, profiles: &[Profile]) -> Result<()> {
        self.match_people(
            n,
            profiles.iter().map(|profile| {
                (
                    &profile.voice_role,
                    Identity {
                        name: profile.name.clone(),
                        aliases: profile.aliases.clone(),
                        gender: profile.gender.clone(),
                        traits: profile.traits.clone(),
                        candidates: vec![],
                    },
                )
            }),
        )
    }
    fn match_people<'a>(
        &mut self,
        n: u32,
        profiles: impl Iterator<Item = (&'a String, Identity)>,
    ) -> Result<()> {
        if !self.volumes[&n].options.people {
            return Ok(());
        }
        let snapshot = OnceCell::new();
        let mut owners = None;
        for (role, mut item) in profiles {
            if self.volumes[&n].roles.contains_key(role)
                || self.volumes[&n].review.contains_key(role)
            {
                continue;
            }
            // Snapshot only once, before resolving the first new role. Aliases and people
            // added by resolve must not influence later matches in the same batch.
            let known = snapshot.get_or_init(|| {
                self.people
                    .range(1..)
                    .map(|(&id, person)| (id, MatchPerson::new(person)))
                    .collect::<BTreeMap<_, _>>()
            });
            let mut matched = None;
            if !known.is_empty() {
                let names: BTreeSet<_> = std::iter::once(&item.name)
                    .chain(&item.aliases)
                    .map(|x| norm(x))
                    .filter(|x| !x.is_empty())
                    .collect();
                let owners = owners.get_or_insert_with(|| LabelOwners::new(known));
                matched = owners.unique(&names).filter(|id| {
                    compatible(&known[id].gender, &item.gender)
                        && !self.volumes[&n].roles.values().any(|v| v == id)
                });
                // Only automatic matches discard their candidates. All other cases need
                // the full review list in person ID order, exact matches before fuzzy ones.
                if matched.is_none() {
                    let mut exact = vec![];
                    let incoming: Vec<_> = names.iter().map(|s| MatchLabel::new(s)).collect();
                    for (&id, person) in known.iter() {
                        if person
                            .labels
                            .iter()
                            .any(|label| names.contains(&label.text))
                        {
                            exact.push(id);
                        } else if person
                            .labels
                            .iter()
                            .any(|label| incoming.iter().any(|other| label.similar(other)))
                        {
                            item.candidates.push(id);
                        }
                    }
                    item.candidates.splice(0..0, exact);
                }
            }
            let resolve = matched.is_some() || item.candidates.is_empty();
            self.volumes
                .get_mut(&n)
                .unwrap()
                .review
                .insert(role.clone(), item);
            if resolve {
                self.resolve(n, role, matched)?;
            }
        }
        Ok(())
    }
    pub fn merge(&mut self, source: u64, target: u64) -> Result<()> {
        ensure!(
            source != target && source != 0 && target != 0 && self.people.contains_key(&target),
            "Chọn hai nhân vật khác nhau"
        );
        ensure!(
            !self
                .volumes
                .values()
                .any(|v| v.roles.values().any(|id| *id == source)
                    && v.roles.values().any(|id| *id == target)),
            "Hai vai cùng xuất hiện trong một tập. Hãy kiểm tra lại."
        );
        let prior = self.people.remove(&source).context("Unknown person")?;
        let p = self.people.get_mut(&target).unwrap();
        p.aliases.insert(prior.name);
        p.aliases.extend(prior.aliases);
        for r in prior.voices {
            if p.voice(r.from, &r.engine, &r.language).is_none() {
                p.voices.insert(0, r);
            }
        }
        for v in self.volumes.values_mut() {
            for id in v.roles.values_mut() {
                if *id == source {
                    *id = target
                }
            }
            for item in v.review.values_mut() {
                for id in &mut item.candidates {
                    if *id == source {
                        *id = target
                    }
                }
            }
        }
        Ok(())
    }
    pub fn split(&mut self, n: u32, id: u64, name: &str) -> Result<()> {
        ensure!(id != 0 && !name.trim().is_empty(), "Nhập tên nhân vật mới");
        let role = self
            .volumes
            .get(&n)
            .and_then(|v| v.roles.iter().find(|(_, key)| **key == id))
            .context("Nhân vật không xuất hiện trong tập này")?
            .0
            .clone();
        let fresh = self.add(&Identity {
            name: name.trim().into(),
            aliases: vec![],
            gender: self.people[&id].gender.clone(),
            traits: String::new(),
            candidates: vec![],
        });
        self.volumes.get_mut(&n).unwrap().roles.insert(role, fresh);
        Ok(())
    }
    pub fn settings(&self, n: u32) -> Option<&Recipe> {
        self.volumes
            .range(..=n)
            .rev()
            .find_map(|(_, v)| v.recipe.as_ref())
    }
    pub fn inherited(&self, n: u32, engine: &str, lang: &str) -> BTreeMap<String, Rule> {
        let v = &self.volumes[&n];
        let mut map = BTreeMap::new();
        if v.options.narrator
            && let Some(rule) = self.people[&0].voice(n, engine, lang)
        {
            map.insert(String::new(), rule.clone());
        }
        if v.options.voices && v.options.people {
            for (role, id) in &v.roles {
                if let Some(rule) = self.people[id].voice(n, engine, lang) {
                    map.insert(role.clone(), rule.clone());
                }
            }
        }
        map
    }
}
fn compatible(a: &str, b: &str) -> bool {
    a == b
        || [a, b]
            .iter()
            .any(|v| matches!(*v, "" | "unknown" | "unspecified"))
}

// Borrow the prepared snapshot's text. None marks a label shared by distinct people.
struct LabelOwners<'a>(HashMap<&'a str, Option<u64>>);
impl<'a> LabelOwners<'a> {
    fn new(known: &'a BTreeMap<u64, MatchPerson>) -> Self {
        let mut owners = HashMap::with_capacity(known.values().map(|p| p.labels.len()).sum());
        for (&id, person) in known {
            for label in &person.labels {
                owners
                    .entry(label.text.as_str())
                    .and_modify(|owner| {
                        if *owner != Some(id) {
                            *owner = None;
                        }
                    })
                    .or_insert(Some(id));
            }
        }
        Self(owners)
    }

    fn unique(&self, names: &BTreeSet<String>) -> Option<u64> {
        // Ignore unseen aliases, but even one shared label rules out a unique match.
        let mut hits = names.iter().filter_map(|s| self.0.get(s.as_str()).copied());
        let id = hits.next().flatten()?;
        hits.all(|owner| owner == Some(id)).then_some(id)
    }
}

struct MatchPerson {
    gender: String,
    labels: Vec<MatchLabel>,
}
impl MatchPerson {
    fn new(person: &Person) -> Self {
        Self {
            gender: person.gender.clone(),
            labels: person.labels().map(MatchLabel::new).collect(),
        }
    }
}

struct MatchLabel {
    text: String,
    words: Vec<String>,
    letters: Vec<char>,
}
impl MatchLabel {
    fn new(label: &str) -> Self {
        let text = norm(label);
        Self {
            words: text
                .split_whitespace()
                .filter(|word| word.chars().count() >= 3)
                .map(str::to_owned)
                .collect(),
            letters: text.chars().filter(|c| c.is_alphanumeric()).collect(),
            text,
        }
    }

    fn similar(&self, other: &Self) -> bool {
        self.words.iter().any(|word| other.words.contains(word))
            || self.letters == other.letters
            || (self.letters.len() >= 5
                && self.letters.len() == other.letters.len()
                && self
                    .letters
                    .iter()
                    .zip(&other.letters)
                    .filter(|(x, y)| x != y)
                    .take(2)
                    .count()
                    <= 1)
    }
}
