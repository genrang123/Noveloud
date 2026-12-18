use super::*;
use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};

fn control(ui: &impl ComponentHandle, label: &str) -> i_slint_core::item_tree::ItemRc {
    use i_slint_core::{
        accessibility::AccessibleStringProperty, item_tree::ItemRc, window::WindowInner,
    };
    use std::ops::ControlFlow;
    let window = ui.window();
    ItemRc::new_root(WindowInner::from_pub(window).component())
        .visit_descendants(|item| {
            if item.is_visible()
                && matches!(
                    item.accessible_role(),
                    i_slint_core::items::AccessibleRole::Button
                        | i_slint_core::items::AccessibleRole::Combobox
                        | i_slint_core::items::AccessibleRole::TextInput
                        | i_slint_core::items::AccessibleRole::Checkbox
                        | i_slint_core::items::AccessibleRole::RadioButton
                )
                && (item.accessible_role() != i_slint_core::items::AccessibleRole::Button
                    || item
                        .accessible_string_property(AccessibleStringProperty::Description)
                        .as_deref()
                        .is_none_or(str::is_empty))
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .as_deref()
                    == Some(label)
            {
                ControlFlow::Break(item.clone())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap_or_else(|| panic!("Missing {label}"))
}

fn click(ui: &impl ComponentHandle, label: &str) {
    let window = ui.window();
    let item = control(ui, label);
    let center = item.map_to_window(item.geometry().center());
    let position = slint::LogicalPosition::new(center.x, center.y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn check_hint(ui: &Setup, label: &str, name: &str) {
    use i_slint_core::{
        accessibility::AccessibleStringProperty as Prop, item_tree::ItemRc, window::WindowInner,
    };
    use std::ops::ControlFlow;
    let window = ui.window();
    let inner = WindowInner::from_pub(window);
    let item = ItemRc::new_root(inner.component())
        .visit_descendants(|item| {
            if item.is_visible()
                && item.accessible_string_property(Prop::Label).as_deref() == Some(label)
                && item
                    .accessible_string_property(Prop::Description)
                    .is_some_and(|d| !d.is_empty())
            {
                ControlFlow::Break(item.clone())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap_or_else(|| panic!("No tip for {label}"));
    let center = item.map_to_window(item.geometry().center());
    let position = slint::LogicalPosition::new(center.x, center.y);
    let button = PointerEventButton::Left;
    item.accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
    assert_eq!(inner.active_popups().len(), 1);
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    assert_eq!(inner.active_popups().len(), 0);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    let check = |mode| {
        mock_elapsed_time(std::time::Duration::from_millis(600));
        let stem = format!("tip-{name}-{mode}");
        shot(ui, &stem);
        let image = window.take_snapshot().unwrap();
        let (w, h) = (image.width() as usize, image.height() as usize);
        let mut bounds = (w, h, 0, 0);
        let mut count = 0;
        for (i, p) in image.as_slice().iter().enumerate() {
            if (p.r, p.g, p.b) == (39, 33, 70) {
                let (x, y) = (i % w, i / w);
                bounds = (
                    bounds.0.min(x),
                    bounds.1.min(y),
                    bounds.2.max(x),
                    bounds.3.max(y),
                );
                count += 1;
            }
        }
        assert!(
            count > 5000
                && bounds.0 >= 12
                && bounds.1 >= 12
                && bounds.2 + 12 < w
                && bounds.3 + 12 < h,
            "{stem} {bounds:?} {count}"
        );
        if mode == "hover" {
            let y = position.y as usize;
            assert!(
                bounds.3 + 12 < y || bounds.1 >= y + 12,
                "{stem} covers its trigger"
            );
        }
        for y in bounds.3 - 7..=bounds.3 {
            let line = &image.as_slice()[y * w + bounds.0 + 12..y * w + bounds.2 - 12];
            assert!(
                line.iter().all(|pixel| pixel.g < 166),
                "{stem} clipped text"
            );
        }
    };
    check("hover");
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(inner.active_popups().len(), 1);
    check("pinned");
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    assert_eq!(inner.active_popups().len(), 0);
    window.dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(3., 3.),
    });
}

fn shot(ui: &impl ComponentHandle, name: &str) {
    let Some(dir) = std::env::var_os("SETUP_SHOTS") else {
        return;
    };
    let buffer = ui.window().take_snapshot().unwrap();
    let mut bytes = format!("P6\n{} {}\n255\n", buffer.width(), buffer.height()).into_bytes();
    for pixel in buffer.as_slice() {
        bytes.extend([pixel.r, pixel.g, pixel.b]);
    }
    std::fs::write(Path::new(&dir).join(format!("{name}.ppm")), bytes).unwrap();
}

#[derive(Default)]
struct Spy {
    installs: Cell<u32>,
    uninstalls_keep: Cell<u32>,
    uninstalls_wizard: Cell<u32>,
    launches: RefCell<Vec<bool>>,
    fail_launch: Cell<bool>,
}

impl Spy {
    fn hooks(self: &Rc<Self>) -> Hooks {
        let a = self.clone();
        let b = self.clone();
        let c = self.clone();
        let d = self.clone();
        Hooks {
            install: Rc::new(move |ui, previous, local| {
                // Every interactive install must produce a valid app-only (/STORYTTS=0) command.
                let layout = previous.layout(&ui.get_folder(), local).unwrap();
                assert_eq!(ui.get_data_path(), layout.data.as_str());
                let args = engine::interactive(&layout, code(ui), ui.get_desktop()).unwrap();
                assert!(args.contains(&"/STORYTTS=0".into()));
                a.installs.set(a.installs.get() + 1);
            }),
            uninstall_keep_data: Rc::new(move |ui, previous, local| {
                let layout = previous.layout(&ui.get_folder(), local).unwrap();
                assert_eq!(ui.get_data_path(), layout.data.as_str());
                b.uninstalls_keep.set(b.uninstalls_keep.get() + 1);
            }),
            uninstall_wizard: Rc::new(move |ui, previous, local| {
                let _ = previous.layout(&ui.get_folder(), local)?;
                c.uninstalls_wizard.set(c.uninstalls_wizard.get() + 1);
                Ok(())
            }),
            launch: Rc::new(move |_, _, _, models| {
                if d.fail_launch.get() {
                    anyhow::bail!("simulated launch failure");
                }
                d.launches.borrow_mut().push(models);
                Ok(())
            }),
        }
    }
}

#[test]
fn setup_journey() -> Result<()> {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let tmp = tempfile::tempdir()?;
    let ui = Setup::new()?;
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(856., 600.));
    let root = tmp.path().join("Noveloud");
    let root_str = root.to_string_lossy().into_owned();
    ui.set_folder(root_str.clone().into());
    let spy = Rc::new(Spy::default());
    let exit = connect(&ui, Previous::default(), tmp.path().to_owned(), spy.hooks());
    ui.show()?;
    let key = |text: slint::SharedString| {
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    };
    let snap = |name| {
        mock_elapsed_time(std::time::Duration::from_millis(650));
        shot(&ui, name);
    };

    // G1 · Language selection
    assert_eq!(ui.get_page(), 0);
    assert_eq!(ui.get_language(), 0);
    assert_eq!(code(&ui), "en");
    assert_eq!(ui.get_languages().row_count(), 14);
    assert_eq!(ui.get_data_path(), format!(r"{root_str}\Data"));
    snap("g1-en");
    click(&ui, text("en", "next"));
    assert_eq!(ui.get_page(), 1);
    click(&ui, text("en", "back"));
    assert_eq!(ui.get_page(), 0);
    click(&ui, text("en", "interface_language"));
    snap("g1-dropdown");
    key(Key::DownArrow.into());
    key(Key::Escape.into());
    assert_eq!(code(&ui), "en");
    click(&ui, text("en", "interface_language"));
    key("v".into());
    key("i".into());
    key(Key::Return.into());
    assert_eq!(code(&ui), "vi");
    snap("g1-vi");

    // G2 · Install Noveloud (no model selection)
    click(&ui, text("vi", "next"));
    assert_eq!(ui.get_page(), 1);
    ui.set_folder(r"\\host\bad".into());
    click(&ui, text("vi", "install"));
    assert_eq!(ui.get_page(), 1);
    assert!(!ui.get_error().is_empty());
    ui.set_folder(format!(r"C:\{}", "X".repeat(143)).into());
    click(&ui, text("vi", "install"));
    assert_eq!(ui.get_page(), 1);
    assert_eq!(ui.get_error(), text("vi", "invalid"));
    ui.set_folder(root_str.clone().into());
    ui.invoke_folder_edited(root_str.clone().into());
    assert_eq!(ui.get_error(), "");
    assert_eq!(ui.get_data_path(), format!(r"{root_str}\Data"));
    let readable_path = || {
        let pixels = window.take_snapshot().unwrap();
        let input = control(&ui, text("vi", "folder"));
        let center = input.map_to_window(input.geometry().center());
        let left = (center.x - input.geometry().width() / 2.) as usize + 8;
        let field = pixels
            .as_slice()
            .chunks_exact(pixels.width() as usize)
            .skip(center.y as usize - 10)
            .take(20)
            .flat_map(|line| &line[left..left + 200]);
        let dark = field.clone().filter(|p| p.r.max(p.g).max(p.b) < 80).count();
        let light = field.filter(|p| p.r.min(p.g).min(p.b) > 230).count();
        assert!(
            dark > 40 && light > 2500,
            "Path contrast: {dark} dark and {light} light pixels"
        );
    };
    snap("g2-vi");
    readable_path();
    click(&ui, text("vi", "folder"));
    readable_path();
    check_hint(&ui, text("vi", "folder"), "folder");
    assert!(ui.get_desktop());
    click(&ui, text("vi", "shortcut"));
    assert!(!ui.get_desktop());
    click(&ui, text("vi", "shortcut"));
    assert!(ui.get_desktop());
    window.set_size(slint::LogicalSize::new(560., 410.));
    snap("g2-compact");
    window.set_size(slint::LogicalSize::new(856., 600.));

    // All 14 locales on G1 and G2
    click(&ui, text("vi", "back"));
    assert_eq!(ui.get_page(), 0);
    ui.set_reduced(true);
    for (index, lang) in CODES.iter().enumerate() {
        let current = code(&ui);
        click(&ui, text(current, "interface_language"));
        key(Key::Home.into());
        for _ in 0..index {
            key(Key::DownArrow.into());
        }
        key(Key::Return.into());
        assert_eq!(code(&ui), *lang);
        click(&ui, text(lang, "next"));
        assert_eq!(ui.get_page(), 1);
        assert!(ui.get_desktop());
        assert_eq!(ui.get_folder(), root_str);
        shot(&ui, &format!("g2-{lang}"));
        let pixels = window.take_snapshot().unwrap();
        let caption = pixels
            .as_slice()
            .chunks_exact(pixels.width() as usize)
            .skip(548)
            .take(26)
            .flat_map(|line| &line[690..826]);
        assert!(
            caption.filter(|p| p.r > 190 && p.g > 190).count() > 12,
            "Missing Install button text for {lang}"
        );
        click(&ui, text(lang, "back"));
        assert_eq!(ui.get_page(), 0);
    }

    // Switch back to Vietnamese, go straight from G2 -> G3 (no model picker!)
    click(&ui, text(code(&ui), "interface_language"));
    key(Key::Home.into());
    key(Key::DownArrow.into());
    key(Key::Return.into());
    assert_eq!(code(&ui), "vi");
    click(&ui, text("vi", "next"));
    assert_eq!(ui.get_page(), 1);
    click(&ui, text("vi", "install"));

    // G3 · Installing Noveloud
    assert_eq!(ui.get_page(), 4);
    assert_eq!(spy.installs.get(), 1);
    ui.invoke_cancel();
    ui.invoke_back();
    assert_eq!(ui.get_page(), 4);
    assert!(window.is_visible());
    snap("g3-vi");

    // G7 · Interrupted -> Back to G2 -> Install -> Interrupted -> Retry -> G3
    finish_install(&ui, 7);
    assert_eq!(ui.get_page(), 6);
    assert!(ui.get_can_retry());
    assert!(ui.get_error().contains(text("vi", "blocked")));
    snap("g7-vi");
    click(&ui, text("vi", "back"));
    assert_eq!(ui.get_page(), 1);
    click(&ui, text("vi", "install"));
    assert_eq!(ui.get_page(), 4);
    assert_eq!(spy.installs.get(), 2);
    finish_install(&ui, 5);
    assert_eq!(ui.get_page(), 6);
    click(&ui, text("vi", "retry"));
    assert_eq!(ui.get_page(), 4);
    assert_eq!(spy.installs.get(), 3);

    // G4 · Installed (legacy exit 17 fallback + clean exit 0 + Audio settings + Open + Close)
    finish_install(&ui, 17);
    assert_eq!(ui.get_page(), 5);
    assert!(ui.get_incomplete());
    finish_install(&ui, 0);
    assert_eq!(ui.get_page(), 5);
    assert!(!ui.get_incomplete());
    snap("g4-vi");
    spy.fail_launch.set(true);
    click(&ui, text("vi", "audio_settings"));
    assert_eq!(ui.get_error(), text("vi", "open_failed"));
    spy.fail_launch.set(false);
    click(&ui, text("vi", "audio_settings"));
    assert_eq!(*spy.launches.borrow(), [true]);
    assert_eq!(exit.get(), 0);

    // Re-show G4 to verify Open Noveloud and Close
    ui.show()?;
    exit.set(2);
    click(&ui, text("vi", "open_app"));
    assert_eq!(*spy.launches.borrow(), [true, false]);
    assert_eq!(exit.get(), 0);

    ui.show()?;
    exit.set(2);
    click(&ui, text("vi", "close"));
    assert_eq!(spy.launches.borrow().len(), 2);
    assert_eq!(exit.get(), 0);
    Ok(())
}

#[cfg(windows)]
#[test]
fn removal_journey() -> Result<()> {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    for lang in CODES {
        let ui = Removal::new()?;
        removal::localize(&ui, lang);
        ui.set_reduced(true);
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        ui.set_has_models(true);
        let committed = Rc::new(Cell::new(None));
        let result = committed.clone();
        ui.on_commit(move |both| result.set(Some(both)));
        let window = ui.window();
        window.set_size(slint::LogicalSize::new(560., 410.));
        ui.show()?;
        let press = |name: &str| click(&ui, &ui.invoke_message(name.into()));
        let snap = |phase: &str| {
            mock_elapsed_time(std::time::Duration::from_millis(600));
            shot(&ui, &format!("remove-{phase}-{lang}"));
        };
        press("both");
        press("next"); // Disabled until explicit consent.
        press("consent");
        press("only");
        press("both");
        press("next"); // Switching away cleared consent.
        press("consent");
        snap("choice");
        press("next");
        press("uninstall");
        assert_eq!(committed.get(), None, "double click {lang}");
        snap("review");
        press("back");
        press("next");
        press("consent");
        press("next");
        mock_elapsed_time(std::time::Duration::from_millis(600));
        press("uninstall");
        assert_eq!(committed.get(), Some(true), "{lang}");
        ui.set_status("working".into());
        snap("working");
        ui.set_status("busy".into());
        snap("busy");
        ui.set_status("done".into());
        snap("done");
        ui.hide()?;
    }
    Ok(())
}

#[test]
fn registered_modes_and_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("Noveloud");
    let dest = root.display().to_string();
    let mut old = Previous {
        app: Some(root.join("App").display().to_string()),
        root: Some(dest.clone()),
        data: Some(root.join("Data").display().to_string()),
        ..Default::default()
    };
    assert_eq!(old.mode(), Mode::Invalid);
    for (ver, mode) in [
        ("0.1.0.1", Mode::Update),
        ("0.1.0.9", Mode::Update),
        ("0.1.0.39", Mode::Update),
        (engine::VERSION, Mode::Maintain),
        ("1.0.0.0", Mode::Downgrade),
        ("0.1.0.65536", Mode::Invalid),
        ("0.1.0.x", Mode::Invalid),
        ("0.1.1", Mode::Invalid),
        ("0.1.0.38.1", Mode::Invalid),
    ] {
        old.version = Some(ver.into());
        assert_eq!(old.mode(), mode);
        assert!(engine::deployment(&["/silent".into()], &old, tmp.path()).is_err()); // missing marker
    }
    let data = root.join("Data");
    std::fs::create_dir_all(&data)?;
    std::fs::write(
        data.join(".storyaudiobook-data-v1"),
        b"StoryAudiobook Native data v1",
    )?;
    for silent in [
        vec!["/silent".into()],
        vec!["/QUIET".into()],
        vec!["/q".into()],
        vec!["--quiet".into()],
    ] {
        for ver in ["1.0.0.0", "bad"] {
            old.version = Some(ver.into());
            assert!(engine::deployment(&silent, &old, tmp.path()).is_err());
        }
        old.version = Some("0.1.0.39".into());
        let args = engine::deployment(&silent, &old, tmp.path())?;
        assert!(
            !args
                .iter()
                .any(|s| s.to_string_lossy().contains("STORYTTS"))
        );
        assert!(args.contains(&format!(r"/DIR={dest}\App").into()));
        assert!(args.contains(&format!(r"/STORYDATA={dest}\Data").into()));
    }
    old.version = Some("0.1.0.39".into());
    assert!(
        old.layout(tmp.path().join("other").to_str().unwrap(), tmp.path())
            .is_err()
    );
    assert!(
        engine::deployment(
            &["/quiet".into(), format!("/DIR={}other", dest).into()],
            &old,
            tmp.path()
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn maintenance_and_uninstall_journey() -> Result<()> {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("Noveloud");
    let data = root.join("Data");
    std::fs::create_dir_all(&data)?;
    std::fs::write(
        data.join(".storyaudiobook-data-v1"),
        b"StoryAudiobook Native data v1",
    )?;
    let previous = Previous {
        app: Some(root.join("App").display().to_string()),
        root: Some(root.display().to_string()),
        data: Some(data.display().to_string()),
        version: Some("0.1.0.39".into()),
        language: Some("vi".into()),
    };

    // G5 (Update), G6 (Maintain), G7 Blocked (Downgrade)
    for (ver, expected_page) in [("0.1.0.39", 7), (engine::VERSION, 8), ("1.0.0.0", 6)] {
        let ui = Setup::new()?;
        ui.set_reduced(true);
        ui.set_folder(previous.initial(tmp.path()).into());
        let old = Previous {
            version: Some(ver.into()),
            ..previous.clone()
        };
        let spy = Rc::new(Spy::default());
        let exit = connect(&ui, old, tmp.path().to_owned(), spy.hooks());
        ui.window().set_size(slint::LogicalSize::new(856., 600.));
        ui.show()?;
        assert_eq!(ui.get_page(), expected_page);
        assert_eq!(code(&ui), "vi");
        ui.set_checking(false);
        let estimates = [786, 383, 0, 16, 12].map(|mb| preflight::Estimate {
            health: match mb {
                0 => inventory::InstallHealth::Ready,
                12 => inventory::InstallHealth::NeedsRepair,
                _ => inventory::InstallHealth::NotInstalled,
            },
            mb,
            tools: false,
        });
        preflight::apply(&ui, &estimates);
        assert_eq!(ui.get_installed_models(), "OmniVoice");
        ui.set_voice_count(33);
        for (i, lang) in CODES.iter().enumerate() {
            ui.set_language(i as i32);
            sync_locale(&ui);
            shot(&ui, &format!("mode-{expected_page}-{lang}"));
        }
        ui.set_language(1);
        sync_locale(&ui);
        ui.window().set_size(slint::LogicalSize::new(560., 410.));
        shot(&ui, &format!("compact-{expected_page}"));
        ui.window().set_size(slint::LogicalSize::new(856., 600.));

        if expected_page == 7 {
            // G5 · Update Noveloud: legacy "advanced" must not open a model selector.
            assert!(ui.get_update_summary().contains("0.1.0.39"));
            ui.invoke_manage("advanced".into());
            assert_eq!(ui.get_page(), 7);
            assert!(ui.get_keep_existing());
            shot(&ui, "g5-vi");
            click(&ui, text("vi", "update_action"));
            assert_eq!(ui.get_page(), 4);
            assert_eq!(spy.installs.get(), 1);
            finish_install(&ui, 0);
            assert_eq!(ui.get_page(), 5);
        } else if expected_page == 8 {
            // G6 · Maintenance: Repair, legacy models launch, G8 Uninstall -> G9 Uninstalled
            assert!(ui.get_maintenance_summary().contains(engine::VERSION));
            shot(&ui, "g6-vi");
            ui.invoke_manage("models".into());
            assert_eq!(*spy.launches.borrow(), [true]);
            assert_eq!(exit.get(), 0);
            ui.show()?;
            exit.set(2);
            click(&ui, text("vi", "repair_files"));
            assert_eq!(ui.get_page(), 4);
            assert_eq!(spy.installs.get(), 1);
            finish_install(&ui, 7);
            assert_eq!(ui.get_page(), 6);
            assert!(ui.get_can_retry());
            click(&ui, text("vi", "back"));
            assert_eq!(ui.get_page(), 8);

            // G6 -> G8 (Uninstall confirm) -> Cancel -> back to G6 -> G8 -> G3 -> G7 -> Retry -> G9
            click(&ui, text("vi", "uninstall_app"));
            assert_eq!(ui.get_page(), 12);
            assert!(ui.get_keep_data_on_uninstall());
            shot(&ui, "g8-vi");
            click(&ui, text("vi", "cancel"));
            assert_eq!(ui.get_page(), 8);
            click(&ui, text("vi", "uninstall_app"));
            assert_eq!(ui.get_page(), 12);
            click(&ui, text("vi", "uninstall_action"));
            assert_eq!(ui.get_page(), 4);
            assert!(ui.get_uninstalling());
            assert_eq!(spy.uninstalls_keep.get(), 1);
            finish_uninstall(&ui, 1);
            assert_eq!(ui.get_page(), 6);
            assert!(ui.get_can_retry());
            assert!(ui.get_uninstalling());
            click(&ui, text("vi", "retry"));
            assert_eq!(ui.get_page(), 4);
            assert_eq!(spy.uninstalls_keep.get(), 2);
            finish_uninstall(&ui, 0);
            assert_eq!(ui.get_page(), 13);
            assert!(
                ui.get_uninstalled_summary()
                    .contains(data.to_str().unwrap())
            );
            shot(&ui, "g9-vi");
            click(&ui, text("vi", "close"));
            assert_eq!(exit.get(), 0);

            // G8 with keep-data unchecked hands off to verified /STORYUI Removal wizard
            ui.show()?;
            exit.set(2);
            ui.set_page(12);
            click(&ui, text("vi", "keep_all_data"));
            assert!(!ui.get_keep_data_on_uninstall());
            shot(&ui, "g8-remove-models-vi");
            click(&ui, text("vi", "uninstall_action"));
            assert_eq!(spy.uninstalls_wizard.get(), 1);
            assert_eq!(exit.get(), 0);
        } else {
            // G7 · Downgrade blocked
            assert!(!ui.get_can_retry());
            assert_eq!(ui.get_error(), text("vi", "downgrade"));
            shot(&ui, "g7-downgrade-vi");
            ui.invoke_next();
            assert_eq!(spy.installs.get(), 0);
            click(&ui, text("vi", "close"));
            assert_eq!(exit.get(), 2);
        }
        ui.hide()?;
    }

    // Existing marked data reuse (page 10) & Separate library confirmation (page 11)
    let ui = Setup::new()?;
    ui.set_reduced(true);
    ui.set_folder(previous.initial(tmp.path()).into());
    let spy = Rc::new(Spy::default());
    connect(
        &ui,
        Previous {
            app: None,
            version: None,
            ..previous
        },
        tmp.path().to_owned(),
        spy.hooks(),
    );
    ui.window().set_size(slint::LogicalSize::new(856., 600.));
    ui.show()?;
    ui.invoke_next(); // G1 -> G2
    assert_eq!(ui.get_page(), 1);
    ui.invoke_next(); // G2 -> Reuse existing data (page 10)
    assert_eq!(ui.get_page(), 10);
    shot(&ui, "reuse-en");
    ui.invoke_back();
    assert_eq!(ui.get_page(), 1);
    let separate = tmp.path().join("new").display().to_string();
    ui.set_folder(separate.clone().into());
    ui.invoke_folder_edited(separate.into());
    ui.invoke_next(); // G2 -> Separate library confirmation (page 11)
    assert_eq!(ui.get_page(), 11);
    shot(&ui, "separate-en");
    ui.invoke_next(); // Straight to G3 (no model picker!)
    assert_eq!(ui.get_page(), 4);
    assert_eq!(spy.installs.get(), 1);
    assert!(!tmp.path().join("new").exists());
    ui.hide()?;
    Ok(())
}

#[test]
fn selections_and_unattended_contract() {
    let dir = r"C:\Tủ sách\Studio";
    let previous = engine::Previous::default();
    let layout = previous.layout(dir, Path::new(r"C:\Local")).unwrap();
    let data = format!(r"{dir}\Data");
    assert_eq!(layout.app, format!(r"{dir}\App"));
    assert_eq!(layout.data, data);

    // Silent & quiet compatibility
    let args = engine::deployment(
        &["/silent".into(), format!("/dir={dir}").into()],
        &previous,
        Path::new(r"C:\Local"),
    )
    .unwrap();
    assert!(args.contains(&format!(r"/DIR={dir}\App").into()));
    assert!(args.contains(&format!("/STORYDATA={data}").into()));
    assert!(
        !args
            .iter()
            .any(|s| s.to_string_lossy().contains("STORYTTS"))
    );

    for quiet in ["/QUIET", "/q", "--quiet"] {
        assert!(engine::unattended(&[quiet.into()]).unwrap());
        let args = engine::deployment(
            &[
                quiet.into(),
                format!("/DIR={dir}").into(),
                "/LANG=ja".into(),
            ],
            &previous,
            Path::new(r"C:\Local"),
        )
        .unwrap();
        assert!(args.contains(&"/VERYSILENT".into()));
        assert!(args.contains(&"/SUPPRESSMSGBOXES".into()));
        assert!(args.contains(&"/NORESTART".into()));
        assert!(args.contains(&"/LANG=en".into()));
        assert!(args.contains(&"/STORYLANG=ja".into()));
        assert!(args.contains(&format!(r"/DIR={dir}\App").into()));
        assert!(args.contains(&format!("/STORYDATA={data}").into()));
        assert!(
            !args
                .iter()
                .any(|s| s.to_string_lossy().contains("STORYTTS"))
        );
    }

    let vi_quiet = engine::deployment(
        &["/QUIET".into(), "/LANG=vi".into()],
        &previous,
        Path::new(r"C:\Local"),
    )
    .unwrap();
    assert!(vi_quiet.contains(&"/LANG=vi".into()));
    assert!(vi_quiet.contains(&"/STORYLANG=vi".into()));
    assert!(
        engine::deployment(
            &["/QUIET".into(), "/LANG=xx".into()],
            &previous,
            Path::new(r"C:\Local"),
        )
        .is_err()
    );
    assert!(
        engine::deployment(
            &["/QUIET".into(), "/LANG=en".into(), "/LANG=vi".into()],
            &previous,
            Path::new(r"C:\Local"),
        )
        .is_err()
    );

    for invalid in [
        dir,
        r"C:\TỦ SÁCH",
        r"C:\Tủ sách\studio\Books",
        r"C:\NUL.txt",
        r"C:\x\COM1",
        r"C:\test\..\x",
    ] {
        assert!(!engine::valid_data(dir, invalid));
    }

    // Reject private internal switches in all unattended/quiet modes
    for switch in ["/silent", "/verysilent", "/quiet", "/q", "--quiet"] {
        assert!(engine::unattended(&[switch.into(), format!("/STORYDATA={data}").into()]).is_err());
        assert!(engine::unattended(&[switch.into(), "/STORYTTS=0".into()]).is_err());
        assert!(engine::unattended(&[switch.into(), "/sToRyTTs=4".into()]).is_err());
        assert!(engine::unattended(&[switch.into(), "/StoryLang=ja".into()]).is_err());
    }

    // Interactive always produces app-only (/STORYTTS=0) arguments
    for lang in CODES {
        let args = engine::interactive(&layout, lang, false).unwrap();
        assert!(args.contains(&format!("/STORYDATA={data}").into()));
        assert!(args.contains(&format!("/STORYLANG={lang}").into()));
        assert!(args.contains(&"/STORYTTS=0".into()));
        assert!(args.contains(&"/TASKS=!desktopicon".into()));
        assert!(engine::unattended(&args).is_err());
    }
    assert!(engine::interactive(&layout, "xx", false).is_err());
    let desktop_on = engine::interactive(&layout, "en", true).unwrap();
    assert!(desktop_on.contains(&"/LANG=en".into()));
    assert!(desktop_on.contains(&"/TASKS=desktopicon".into()));
    assert!(desktop_on.contains(&format!(r"/DIR={dir}\App").into()));
    assert!(desktop_on.contains(&"/STORYTTS=0".into()));
    let vi_off = engine::interactive(&layout, "vi", false).unwrap();
    assert!(vi_off.contains(&"/LANG=vi".into()));
    assert!(vi_off.contains(&"/TASKS=!desktopicon".into()));
    assert!(vi_off.contains(&"/STORYTTS=0".into()));

    assert!(engine::unattended(&["/verysilent".into(), "/LOG".into()]).unwrap());
    assert!(!engine::unattended(&["/LANG=en".into()]).unwrap());

    for path in [
        "",
        "relative",
        r"\\host\test",
        r"C:\",
        r"C:\bad\..\new",
        r"C:\bad:stream",
        r"C:\folder.",
        r"C:\{tmp}",
    ] {
        assert!(!data_location::valid_folder(path));
    }
    assert_eq!(locale::size(56, "en"), "56 MB");
    assert_eq!(locale::size(3710, "vi"), "3,71 GB");
    assert_eq!(locale::size(1281, "vi"), "1,281 GB");
}
