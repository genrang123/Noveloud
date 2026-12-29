use super::*;
use std::io::BufReader;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    name: String,
    url: String,
    model: String,
    stream: bool,
    schema: bool,
    stored: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profiles {
    list: Vec<Profile>,
    routes: [Option<usize>; 4],
}
impl Profiles {
    pub fn load(ui: &Studio, root: &Path) -> Self {
        let result = fs::File::open(root.join("connections.json"))
            .ok()
            .filter(|f| f.metadata().is_ok_and(|m| m.len() <= 256 * 1024))
            .and_then(|f| serde_json::from_reader::<_, Self>(BufReader::new(f)).ok())
            .unwrap_or_default();
        result.bind(ui);
        if let Some(i) = result.routes[0] {
            result.select(ui, i);
        }
        result
    }
    fn bind(&self, ui: &Studio) {
        ui.set_api_profiles(model(
            self.list.iter().map(|p| p.name.as_str().into()).collect(),
        ))
    }
    fn select(&self, ui: &Studio, i: usize) {
        ui.set_key_input(Default::default());
        ui.set_api_index(i as i32);
        let v = self.list.get(i);
        ui.set_api_name(v.map_or("", |p| p.name.as_str()).into());
        ui.set_ai_url(v.map_or("", |p| p.url.as_str()).into());
        ui.set_ai_model(v.map_or("", |p| p.model.as_str()).into());
        ui.set_ai_schema(v.is_some_and(|p| p.schema));
        ui.set_ai_stream(v.is_some_and(|p| p.stream));
        ui.set_ai_credential(v.is_some_and(|p| p.stored));
    }
    pub fn options(&self, ui: &Studio, scope: usize) -> Option<analysis::Options> {
        let p = self.list.get(self.routes[scope].or(self.routes[0])?)?;
        let mut opts = analysis::Options::from_ui(ui);
        opts.endpoint = p.url.clone();
        opts.model = p.model.clone();
        opts.streaming = p.stream;
        opts.schema = p.schema;
        opts.credential = p.stored;
        opts.parallel = false;
        Some(opts)
    }
    fn save(&self, ui: &Studio, root: &Path) -> Result<Self> {
        let mut new = self.clone();
        let url = ui.get_ai_url().trim().to_owned();
        let model = ui.get_ai_model().trim().to_owned();
        reader_ai::Endpoint::parse(&url)?;
        ensure!(
            !model.is_empty() && !model.chars().any(char::is_control),
            "Invalid model"
        );
        let mut name = ui.get_api_name().trim().to_owned();
        if name.is_empty() {
            name = model.clone()
        }
        let index = usize::try_from(ui.get_api_index()).unwrap_or(self.list.len());
        ensure!(
            index <= self.list.len() && index < 64 && name.len() <= 200,
            "Invalid connection"
        );
        ensure!(
            !self
                .list
                .iter()
                .enumerate()
                .any(|(i, p)| i != index && p.name == name),
            "Connection name already used"
        );
        let profile = Profile {
            name,
            url,
            model,
            stream: ui.get_ai_stream(),
            schema: ui.get_ai_schema(),
            stored: ui.get_ai_credential() || !ui.get_key_input().trim().is_empty(),
        };
        if index == self.list.len() {
            new.list.push(profile)
        } else {
            new.list[index] = profile
        }
        let scope = usize::try_from(ui.get_api_usage())?;
        ensure!(scope < 4, "Invalid scope");
        if scope == 0 {
            new.routes = [Some(index), None, None, None]
        } else {
            new.routes[scope] = Some(index)
        }
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut file, &new)?;
        ensure!(
            file.as_file().metadata()?.len() <= 256 * 1024,
            "Too many profiles"
        );
        file.as_file().sync_all()?;
        let secret = ui.get_key_input().to_string();
        ui.set_key_input(Default::default());
        if !secret.trim().is_empty() {
            let ctx = ContextJob {
                control: Arc::default(),
                tx: None,
                language: i18n::code(ui.global::<Locale>().get_current()),
                workspace: root.into(),
            };
            analysis::Options::from_ui(ui).update_key(&ctx, false, secret)?;
        }
        file.persist(root.join("connections.json"))?;
        new.bind(ui);
        new.select(ui, index);
        Ok(new)
    }
}
impl Reader {
    pub(super) fn connection_action(&mut self, ui: &Studio, action: &str) -> Result<bool> {
        if ui.get_panel() != 3 || ui.get_settings_section() != 2 || self.demo {
            return Ok(false);
        }
        let c = &self.studio.connections;
        match action {
            "api-scope" => {
                let scope = ui.get_api_usage() as usize;
                c.select(
                    ui,
                    c.routes
                        .get(scope)
                        .copied()
                        .flatten()
                        .or(c.routes[0])
                        .unwrap_or(usize::MAX),
                );
            }
            "new-api" => c.select(ui, usize::MAX),
            "load-api" => c.select(ui, ui.get_api_index() as usize),
            "save-connection" => {
                self.studio.connections = c.save(ui, &self.studio.root)?;
                self.studio
                    .message(ui, tr(ui, "Đã lưu kết nối", "Connection saved"), false);
            }
            "return-api" => {
                let page = ui.get_return_page();
                ui.set_key_input(Default::default());
                ui.set_return_page(0);
                let was_tts = ui.get_tts_open();
                ui.set_tts_open(false);
                ui.set_tts_secret(Default::default());
                ui.invoke_studio_page(if page == 4 { 4 } else { 1 });
                if was_tts
                    && page == 1
                    && ui.get_import_step() == 2
                    && !ui.get_cast_review()
                    && quick::engine(ui).is_ok()
                {
                    self.operation(ui, "quick-voices")?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[test]
fn restore_connections_checks_the_size_limit_and_trailing_data() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("connections.json");
    let mut bytes = serde_json::to_vec(&json!({
        "list": [
            {"name": "B", "url": "http://127.0.0.1", "model": "one",
             "stream": true, "schema": false, "stored": false},
            {"name": "Ánh", "url": "http://127.0.0.1", "model": "two",
             "stream": false, "schema": true, "stored": true}
        ],
        "routes": [1, 0, null, 1]
    }))?;
    bytes.resize(256 * 1024, b' ');
    fs::write(&path, &bytes)?;
    let profiles = Profiles::load(&ui, dir.path());
    assert_eq!(profiles.routes, [Some(1), Some(0), None, Some(1)]);
    assert_eq!(ui.get_api_profiles().row_data(0).unwrap(), "B");
    assert_eq!(ui.get_api_name(), "Ánh");
    assert!(ui.get_ai_credential());

    bytes.push(b' ');
    fs::write(&path, &bytes)?;
    assert!(Profiles::load(&ui, dir.path()).list.is_empty());

    bytes.pop();
    *bytes.last_mut().unwrap() = b'!';
    fs::write(&path, &bytes)?;
    assert!(Profiles::load(&ui, dir.path()).list.is_empty());
    assert_eq!(ui.get_api_profiles().row_count(), 0);
    Ok(())
}
