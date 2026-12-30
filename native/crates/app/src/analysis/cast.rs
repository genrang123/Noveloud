//! A suggestion changes only the visible draft. Local voice samples, paths,
//! chapter text and credentials never belong to the model payload.
use super::*;
use crate::{
    Studio,
    casting::gender::{DraftCatalog, Genders},
    jobs, local,
};
use reader_ai::{AiError, Journal, Prompt, Unit};
use serde_json::{Value, json};
use slint::Model;
use std::collections::BTreeSet;

#[derive(PartialEq, Eq)]
pub(crate) struct CastRequest {
    options: Options,
    book: String,
    chapter: i64,
    language: String,
    engine: String,
    roles: Vec<String>,
    voices: Vec<String>,
    genders: Genders,
    draft: String,
    default: String,
}

impl CastRequest {
    pub fn capture(
        ui: &Studio,
        book: &reader_storage::Book,
        chapter: usize,
        edition: usize,
        engine: String,
        catalog: &DraftCatalog,
    ) -> Result<Self> {
        ensure!(
            !ui.get_lock_cast() && !ui.get_reuse() && !engine.is_empty(),
            "Cast unavailable or locked"
        );
        let chapter = book.chapters.get(chapter).context("Select a chapter")?.id;
        let language = book
            .languages
            .get(edition)
            .context("Select an edition")?
            .clone();
        let draft = ui.get_casting().to_string();
        let existing = jobs::roles(&draft)?;
        let roles = ui
            .get_speakers()
            .iter()
            .map(|s| s.to_string())
            .filter(|s| !existing.contains_key(s))
            .collect::<Vec<_>>();
        let voices = ui
            .get_voices()
            .iter()
            .filter(|v| catalog.allows(v, true))
            .map(|s| s.to_string())
            .collect::<Vec<_>>();
        ensure!(
            !roles.is_empty() && !voices.is_empty(),
            "No missing roles or compatible voices"
        );
        ensure!(
            roles.iter().all(|s| !s.contains('='))
                && voices.iter().chain(&roles).all(|s| !s.trim().is_empty()
                    && s.trim() == s
                    && !s.chars().any(char::is_control)),
            "Invalid speaker or voice name"
        );
        ensure!(
            roles.iter().all(|name| voices
                .iter()
                .any(|id| catalog.genders.rank(name, id).is_some())),
            "Không có giọng phù hợp. Hãy thêm giọng hoặc phân vai thủ công. · No matching voice. Add a voice or assign one manually."
        );
        Ok(Self {
            genders: catalog.genders.clone(),
            options: Options::from_ui(ui),
            book: book.cache_id(chapter),
            chapter,
            language,
            engine,
            roles,
            voices,
            draft,
            default: ui.get_voice_id().to_string(),
        })
    }

    fn apply(&self, value: &Value) -> Result<String> {
        let assignments = value["assignments"]
            .as_array()
            .context("Missing assignments")?;
        ensure!(assignments.len() == self.roles.len(), "Incomplete cast");
        let mut seen = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut draft = self.draft.clone();
        let existing = jobs::roles(&draft)?;
        let mut used = existing
            .values()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        used.insert(&self.default);
        for row in assignments {
            let index = |value: &Value| {
                value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .and_then(|n| n.checked_sub(1))
                    .context("Invalid assignment index")
            };
            let role = index(&row["role"])?;
            let voice = index(&row["voice"])?;
            ensure!(seen.insert(role), "Duplicate role");
            let name = self.roles.get(role).context("Unknown role")?;
            let proposed = self.voices.get(voice).context("Unavailable voice")?;
            let id = self
                .genders
                .suggestion(name, proposed, &self.voices, &used)?;
            used.insert(id);
            // capture validates both fields and excludes speakers already in the draft.
            if names.insert(name) {
                local::append_role(&mut draft, name, id)?;
            } else {
                draft = local::assign_role(&draft, name, Some(id))?;
            }
        }
        Ok(draft)
    }

    pub fn suggest(self, ctx: &ContextJob, retry: Option<i64>) -> Result<Outcome> {
        let (client, endpoint) = self.options.client(ctx)?;
        let consent = Consent::confirmed(endpoint, &self.book, &self.language)?;
        let folder = ctx.workspace.join("ai-trial");
        fs::create_dir_all(&folder)?;
        let journal = Journal::open(folder.join("checkpoint.sqlite3"))?;
        let existing = jobs::roles(&self.draft)?;
        let roles = self
            .roles
            .iter()
            .enumerate()
            .map(|(i, name)| json!({"role":i+1,"name":name}))
            .collect::<Vec<_>>();
        let voices=self.voices.iter().enumerate().map(|(i,id)| {
            // Only send labels for stock voices. Custom IDs can include local filenames.
            let label=if jobs::canonical_engine(&self.engine) == jobs::OMNI_LOCAL || id.contains(['/', '\\', ':']) || id.starts_with("clone") {"custom"} else {id.as_str()};
            json!({"voice":i+1,"label":label,"used":id==&self.default || existing.values().any(|v|v==id)})
        }).collect::<Vec<_>>();
        let prompt=Prompt {
            kind:"voice_assignment".into(),
            instruction:"Suggest a distinct compatible voice for each listed role where possible. Prefer unused voices. Use only numeric role and voice indices from the input. Return exactly one assignment per listed role.".into(),
            payload:json!({"language":self.language,"engine":self.engine,"roles":roles,"voices":voices}),
            schema:json!({"type":"object","additionalProperties":false,"required":["assignments"],"properties":{"assignments":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["role","voice"],"properties":{"role":{"type":"integer"},"voice":{"type":"integer"}}}}}}),
        };
        let run = format!(
            "cast-{}",
            reader_ai::fingerprint(std::slice::from_ref(&prompt.payload))?
        );
        let unit = Unit {
            book: &self.book,
            language: &self.language,
            run: &run,
            chapter: self.chapter,
            name: "cast",
        };
        let result = client.complete_validated(&journal, unit, &consent, &prompt, retry, |raw| {
            self.apply(raw)
                .map(|_| ())
                .map_err(|_| AiError::Invalid("invalid cast"))
        });
        let update = match result {
            Ok(reply) => Ok(self.apply(&reply.value)?),
            Err(AiError::NeedsConfirmation(id)) => Err(id),
            Err(e) => return Err(e.into()),
        };
        Ok(Outcome::CastSuggestion(Box::new(self), update))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suggest_only_missing_roles_and_check_indices_before_reusing() -> Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}/v1", listener.local_addr()?);
        let request = || CastRequest {
            options: Options {
                endpoint: endpoint.clone(),
                model: "fixture".into(),
                target: "vi",
                source_language: "en",
                credential: false,
                streaming: false,
                analysis_only: false,
                schema: true,
                send_address: false,
                parallel: false,
            },
            book: "local".into(),
            chapter: 2,
            language: "vi".into(),
            engine: "fixture".into(),
            genders: Default::default(),
            roles: vec!["Bình".into(), "Mai".into()],
            voices: vec!["one".into(), "two".into()],
            default: "one".into(),
            draft: "  PRIVATE_EDIT = one  \n".into(),
        };
        for (id, voice) in [(0, 1), (1, 1), (2, 3), (3, 2)] {
            assert!(
                request()
                    .apply(&json!({"assignments":[{"role":1,"voice":1},{"role":id,"voice":voice}]}))
                    .is_err()
            );
        }
        let mut duplicate = request();
        duplicate.roles[1] = duplicate.roles[0].clone();
        let reversed = json!({"assignments":[{"role":2,"voice":2},{"role":1,"voice":1}]});
        assert_eq!(
            duplicate.apply(&reversed)?,
            "  PRIVATE_EDIT = one  \nBình = one"
        );
        let mut original = request();
        original.draft = "  Other = id=3  \r\n\r\nLast = four".into();
        assert_eq!(
            original.apply(&reversed)?,
            "  Other = id=3  \r\n\r\nLast = four\nMai = two\nBình = one"
        );
        let temp = tempfile::tempdir()?;
        let ctx = ContextJob {
            workspace: temp.path().into(),
            language: "en",
            tx: None,
            control: Default::default(),
        };
        let server = std::thread::spawn(move || {
            crate::trial_tests::respond(
                &listener,
                Some(json!({"assignments":[{"role":1,"voice":2},{"role":2,"voice":1}]})),
            )
        });
        for _ in 0..2 {
            let Outcome::CastSuggestion(_, Ok(draft)) = request().suggest(&ctx, None)? else {
                panic!()
            };
            assert_eq!(draft, "  PRIVATE_EDIT = one  \nBình = two\nMai = one");
        }
        server.join().unwrap()?;
        // Reapply the same validated reply with local gender information.
        // The listener is gone, so another POST would fail this test.
        let mut corrected = request();
        corrected.genders = serde_json::from_value(json!({
            "roles":{"Mai":"female", "Bình":"male"},
            "voices":{"one":"male", "two":"female"}
        }))?;
        let Outcome::CastSuggestion(_, Ok(draft)) = corrected.suggest(&ctx, None)? else {
            panic!()
        };
        assert_eq!(draft, "  PRIVATE_EDIT = one  \nBình = one\nMai = two");
        assert_eq!(super::super::usage(temp.path())?.len(), 1);
        Ok(())
    }
}
