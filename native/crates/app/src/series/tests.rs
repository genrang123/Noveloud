use super::*;
use crate::queue::{AttentionKind, JobFailure, JobLane, NewJob, Queue};
use reader_ai::direct::{AddressRule, GlossaryEntry, TermKind};
fn source(i: u32) -> Source {
    Source {
        key: format!("hash{i}"),
        title: format!("Book {i}"),
        project: None,
    }
}
fn setup() -> Result<(tempfile::TempDir, Series)> {
    let dir = tempfile::tempdir()?;
    attach(
        dir.path(),
        None,
        "Night",
        1,
        &[source(1), source(2), source(3)],
        &Options::default(),
    )?;
    let s = list(dir.path())?.pop().unwrap();
    Ok((dir, s))
}
fn person(name: &str, gender: &str, aliases: &[&str]) -> Identity {
    Identity {
        name: name.into(),
        gender: gender.into(),
        traits: String::new(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
        candidates: vec![],
    }
}
fn rule(voice: &str, from: u32, only: bool) -> Rule {
    Rule {
        engine: "omnivoice".into(),
        language: "vi".into(),
        voice: voice.into(),
        label: voice.into(),
        locked: true,
        from,
        only,
    }
}
fn add(s: &mut Series, n: u32, role: &str, item: Identity) -> Result<()> {
    s.match_people(n, std::iter::once((&role.to_string(), item)))
}
#[test]
fn series_identity_and_voice_survive_reopen_and_require_unambiguous_aliases() -> Result<()> {
    let (dir, s) = setup()?;
    edit(dir.path(), s.id, Some(s.revision), |s| {
        s.match_people(
            1,
            [
                (
                    "Mai A".to_string(),
                    person("Mai A", "female", &["Aki", "Mai"]),
                ),
                ("Mai B".into(), person("Mai B", "female", &["Mai"])),
            ]
            .iter()
            .map(|(r, p)| (r, p.clone())),
        )?;
        s.people
            .get_mut(&1)
            .unwrap()
            .assign(rule("voice1", 1, false));
        s.people
            .get_mut(&0)
            .unwrap()
            .assign(rule("narrator", 1, false));
        Ok(())
    })?;
    assert!(edit(dir.path(), s.id, Some(s.revision), |_| Ok(())).is_err());
    let mut s = list(dir.path())?.pop().unwrap();
    add(&mut s, 2, "role-x", person("AKI", "female", &[]))?;
    assert_eq!(s.volumes[&2].roles["role-x"], 1);
    let roles = s.inherited(2, "omnivoice", "vi");
    assert_eq!(roles["role-x"].voice, "voice1");
    assert_eq!(roles[""].voice, "narrator");
    assert!(s.inherited(2, "other", "vi").is_empty());
    assert!(s.inherited(2, "omnivoice", "en").is_empty());
    add(&mut s, 2, "role-y", person("Mai", "female", &[]))?;
    assert_eq!(s.volumes[&2].review["role-y"].candidates.len(), 2);
    s.resolve(2, "role-y", Some(2))?;
    assert_eq!(s.volumes[&2].roles["role-y"], 2);
    add(&mut s, 3, "role-z", person("Aki", "male", &[]))?;
    assert!(s.volumes[&3].review.contains_key("role-z"));
    s.resolve(3, "role-z", None)?;
    assert_ne!(s.volumes[&3].roles["role-z"], 1);
    assert!(s.merge(1, 2).is_err());
    s.split(2, 1, "Another person")?;
    assert_ne!(s.volumes[&2].roles["role-x"], 1);
    let fresh = s.volumes[&2].roles["role-x"];
    s.merge(fresh, 1)?;
    assert_eq!(s.volumes[&2].roles["role-x"], 1);
    assert!(
        attach(
            dir.path(),
            Some(s.id),
            "",
            3,
            &[source(8)],
            &Options::default()
        )
        .is_err()
    );
    assert!(
        attach(
            dir.path(),
            None,
            "Other",
            1,
            &[source(2)],
            &Options::default()
        )
        .is_err()
    );
    assert_eq!(list(dir.path())?.len(), 1);
    Ok(())
}
#[test]
fn series_auto_match_reuses_ai_decisions_and_only_shares_metadata() -> Result<()> {
    use crate::analysis::direct::tests::{FakeReply, FakeServer, test_ctx, test_options};
    let (dir, mut s) = setup()?;
    add(&mut s, 1, "mira", person("Mira Lane", "female", &[]))?;
    s.people
        .get_mut(&1)
        .unwrap()
        .assign(rule("PRIVATE_VOICE_ID", 1, false));
    add(&mut s, 2, "candidate", person("Myra Lane", "female", &[]))?;
    let server = FakeServer::spawn(vec![FakeReply::Json(serde_json::json!({"id":1}), None)])?;
    let options = test_options(server.endpoint.clone(), "vi", "vi");
    for _ in 0..2 {
        let mut copy = s.clone();
        suggestion::resolve_pending(&test_ctx(dir.path()), &options, &mut copy, 2)?;
        assert!(copy.volumes[&2].review.is_empty());
        assert_eq!(copy.volumes[&2].roles["candidate"], 1);
        assert!(copy.people[&1].aliases.contains("Myra Lane"));
        assert_eq!(
            copy.inherited(2, "omnivoice", "vi")["candidate"].voice,
            "PRIVATE_VOICE_ID"
        );
    }
    assert_eq!(server.call_count(), 1);
    assert!(
        !server.requests.lock().unwrap()[0]
            .to_string()
            .contains("PRIVATE_VOICE_ID")
    );
    server.join();
    Ok(())
}
#[test]
fn series_existing_review_for_an_occupied_role_becomes_a_new_person_offline() -> Result<()> {
    use crate::analysis::direct::tests::{test_ctx, test_options};
    let (dir, initial) = setup()?;
    let root = dir.path();
    edit(root, initial.id, None, |s| {
        add(s, 1, "Hondou", person("Hondou", "male", &[]))?;
        s.people
            .get_mut(&1)
            .unwrap()
            .assign(rule("original", 1, false));
        // A near match can appear before the exact role in a directory.
        add(s, 2, "Kondou", person("Kondou", "male", &[]))?;
        add(s, 2, "Hondou", person("Hondou", "male", &[]))?;
        assert_eq!(s.volumes[&2].review["Kondou"].candidates, vec![1]);
        Ok(())
    })?;
    let mut s = list(root)?.pop().unwrap();
    let provider = test_options("http://127.0.0.1:1".into(), "vi", "vi");
    let ctx = test_ctx(root);
    suggestion::resolve_pending(&ctx, &provider, &mut s, 2)?;
    suggestion::resolve_pending(&ctx, &provider, &mut s, 2)?;
    let v = &s.volumes[&2];
    assert!(v.review.is_empty());
    assert_eq!(v.roles["Hondou"], 1);
    assert_ne!(v.roles["Kondou"], 1);
    assert_eq!(s.people[&v.roles["Kondou"]].name, "Kondou");
    let inherited = s.inherited(2, "omnivoice", "vi");
    assert_eq!(inherited["Hondou"].voice, "original");
    assert!(!inherited.contains_key("Kondou"));
    assert!(!root.join("ai-trial").exists());
    Ok(())
}
#[test]
fn series_uncertain_or_invalid_match_keeps_a_separate_profile() -> Result<()> {
    use crate::analysis::direct::tests::{FakeReply, FakeServer, test_ctx, test_options};
    for id in [0, 99] {
        let (dir, mut s) = setup()?;
        add(&mut s, 1, "mira", person("Mira Lane", "female", &[]))?;
        add(&mut s, 2, "myra", person("Myra Lane", "female", &[]))?;
        let server = FakeServer::spawn(vec![FakeReply::Json(serde_json::json!({"id":id}), None)])?;
        let provider = test_options(server.endpoint.clone(), "vi", "vi");
        suggestion::resolve_pending(&test_ctx(dir.path()), &provider, &mut s, 2)?;
        assert!(s.volumes[&2].review.is_empty());
        assert_ne!(s.volumes[&2].roles["myra"], 1);
        assert_eq!(server.call_count(), 1);
        server.join();
    }
    Ok(())
}
#[test]
fn series_scoped_overrides_do_not_mutate_prior_volumes() {
    let mut p = Person::default();
    p.assign(rule("one", 1, false));
    p.assign(rule("two", 2, true));
    p.assign(rule("three", 3, false));
    let voice = |n| p.voice(n, "omnivoice", "vi").unwrap().voice.clone();
    assert_eq!(voice(1), "one");
    assert_eq!(voice(2), "two");
    assert_eq!(voice(4), "three");
    p.assign(rule("all", 1, false));
    assert_eq!(p.voice(2, "omnivoice", "vi").unwrap().voice, "all");
}
#[test]
fn series_terms_frozen_for_retry_and_exclude_story_context() -> Result<()> {
    let (dir, s) = setup()?;
    let root = dir.path();
    let l = linked(root, "hash2", None)?.unwrap();
    edit(root, s.id, None, |s| {
        let mut c = TranslationContext::default();
        c.glossary
            .push(GlossaryEntry::locked("a", "b", TermKind::Term));
        c.address_rules
            .push(AddressRule::locked("Mira", "May", "tôi", "bạn"));
        c.previous_excerpt = Some("Private".into());
        s.volumes
            .get_mut(&1)
            .unwrap()
            .context
            .insert("vi".into(), c);
        Ok(())
    })?;
    let first = translation_seed(root, &l, 10, "vi")?;
    assert_eq!(first.glossary.len(), 1);
    assert_eq!(first.address_rules.len(), 1);
    assert!(first.previous_excerpt.is_none());
    edit(root, s.id, None, |s| {
        s.volumes.get_mut(&1).unwrap().context.clear();
        Ok(())
    })?;
    assert_eq!(translation_seed(root, &l, 10, "vi")?, first);
    assert!(translation_seed(root, &l, 11, "vi")?.glossary.is_empty());
    Ok(())
}
#[test]
fn series_queue_orders_ai_and_allows_export_and_unrelated_books() -> Result<()> {
    let (dir, _) = setup()?;
    let q = Queue::open(dir.path())?;
    let new = |series: i64, number: u32, kind: &str| {
        let link = serde_json::json!({"id":series,"number":number,"key":"sample"});
        let data = if kind == "translation" {
            serde_json::json!({"series":link})
        } else {
            serde_json::json!({"recipe":{"series":link}})
        };
        let mut job = NewJob::new(
            kind,
            if kind == "audio" {
                JobLane::Audio
            } else {
                JobLane::Ai
            },
            "Volume",
            data.to_string(),
        );
        job.project_id = format!("{series}-{number}");
        job
    };
    q.enqueue_batch(&[
        new(1, 2, "ensemble"),
        new(1, 1, "translation"),
        new(2, 1, "ensemble"),
    ])?;
    let first = q.claim_next()?.unwrap();
    assert_eq!(first.kind, "translation");
    q.fail(
        first.id,
        first.generation,
        JobFailure::needs_attention(AttentionKind::Other, "Review"),
    )?;
    let other = q.claim_next()?.unwrap();
    assert_eq!(other.project_id, "2-1");
    q.done(other.id, other.generation, None)?;
    assert!(q.claim_next()?.is_none());
    q.resume(first.id)?;
    let first = q.claim_next()?.unwrap();
    q.done_with_child(
        first.id,
        first.generation,
        None,
        Some(&new(1, 1, "ensemble")),
    )?;
    let cast = q.claim_next()?.unwrap();
    assert_eq!(cast.project_id, "1-1");
    q.done_with_child(cast.id, cast.generation, None, Some(&new(1, 1, "audio")))?;
    let second = q.claim_next()?.unwrap();
    assert_eq!(second.project_id, "1-2");
    let output = q.claim_series_lane(JobLane::Audio)?.unwrap();
    assert_eq!(output.project_id, "1-1");
    q.fail(
        output.id,
        output.generation,
        JobFailure::needs_attention(AttentionKind::Other, "TTS"),
    )?;
    q.done(second.id, second.generation, None)?;
    q.enqueue(new(1, 3, "ensemble"))?;
    assert_eq!(q.claim_next()?.unwrap().project_id, "1-3");
    Ok(())
}
