//! Studio never loads a secret into the editor or serializes it as a preference.
use super::*;
use reader_history::endpoint::Endpoint as Account;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    endpoint: String,
    model: String,
    streaming: bool,
    schema: bool,
}

impl Provider {
    fn validate(&self) -> Result<()> {
        Endpoint::parse(&self.endpoint)?;
        ensure!(
            !self.model.trim().is_empty() && !self.model.chars().any(char::is_control),
            "Invalid model ID"
        );
        Ok(())
    }
}

pub(in crate::analysis) fn restore(ui: &crate::Studio, root: &Path) -> Result<()> {
    let file = fs::File::open(root.join("ai-provider.json"))?;
    ensure!(file.metadata()?.len() <= 65536, "Invalid settings size");
    let provider: Provider = serde_json::from_reader(file)?;
    provider.validate()?;
    ui.set_ai_url(provider.endpoint.into());
    ui.set_ai_model(provider.model.into());
    ui.set_ai_stream(provider.streaming);
    ui.set_ai_schema(provider.schema);
    Ok(())
}

pub(super) fn account(raw: &str) -> Result<Account> {
    let account = Account::parse(raw)?;
    let endpoint = Endpoint::parse(raw)?;
    ensure!(
        account.completion_url() == endpoint.as_str() && endpoint.as_str().starts_with("https://"),
        "Credential destination mismatch"
    );
    Ok(account)
}

impl Options {
    pub(crate) fn save_provider(&self, ctx: &ContextJob) -> Result<Outcome> {
        let provider = Provider {
            endpoint: self.endpoint.trim().to_owned(),
            model: self.model.trim().to_owned(),
            streaming: self.streaming,
            schema: self.schema,
        };
        provider.validate()?;
        fs::create_dir_all(&ctx.workspace)?;
        let mut file = tempfile::NamedTempFile::new_in(&ctx.workspace)?;
        serde_json::to_writer(&mut file, &provider)?;
        ensure!(
            file.as_file().metadata()?.len() <= 65536,
            "Invalid settings size"
        );
        file.as_file().sync_all()?;
        file.persist(ctx.workspace.join("ai-provider.json"))?;
        Ok(Outcome::Inspection(
            if ctx.en {
                "Provider settings saved"
            } else {
                "Đã lưu cấu hình API"
            }
            .into(),
        ))
    }

    #[cfg(windows)]
    pub(crate) fn update_key(
        &self,
        ctx: &ContextJob,
        remove: bool,
        secret: String,
    ) -> Result<Outcome> {
        use reader_history::credentials::{WindowsCredentialManager, set_secret};
        let target = account(&self.endpoint)?;
        let key = secret.trim();
        ensure!(
            remove == key.is_empty() && !key.chars().any(char::is_control),
            "Enter a key to save it or clear the field to delete it"
        );
        set_secret(&WindowsCredentialManager, &target, key)?;
        Ok(Outcome::Inspection(
            match (remove, ctx.en) {
                (true, true) => "Windows key removed",
                (true, false) => "Đã xóa khóa trong Windows",
                (false, true) => "Key saved in Windows. Enable the saved key to use it.",
                (false, false) => "Đã lưu khóa trong Windows. Chọn dùng khóa đã lưu để sử dụng.",
            }
            .into(),
        ))
    }
    #[cfg(not(windows))]
    pub(crate) fn update_key(&self, _: &ContextJob, _: bool, _: String) -> Result<Outcome> {
        anyhow::bail!("Windows Credential Manager required")
    }

    pub(crate) fn probe(&self, ctx: &ContextJob) -> Result<Outcome> {
        let (client, endpoint) = self.client(ctx)?;
        let root = ctx.workspace.join("ai-trial");
        fs::create_dir_all(&root)?;
        // Every explicit probe is an independent operation. A lost reply never
        // becomes consent to retry a production unit or reuse its credentials.
        let tag = tempfile::Builder::new()
            .prefix("probe-")
            .tempdir_in(&root)?;
        let run = tag
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .context("Probe identifier")?;
        let unit = reader_ai::Unit {
            book: "provider-probe",
            language: "probe",
            run,
            chapter: 0,
            name: "probe",
        };
        let journal = reader_ai::Journal::open(root.join("checkpoint.sqlite3"))?;
        let consent = Consent::confirmed(endpoint, unit.book, unit.language)?;
        let completion = client.probe(&journal, unit, &consent, None)?;
        let tokens = completion
            .usage
            .total
            .map_or_else(|| "—".into(), |v| v.to_string());
        Ok(Outcome::Inspection(if ctx.en {
            format!("Connection verified · {tokens} tokens")
        } else {
            format!("Kết nối thành công · {tokens} token")
        }))
    }
}
