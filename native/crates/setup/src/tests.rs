use super::*;
use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};

fn click(ui: &impl ComponentHandle, label: &str) {
    use i_slint_core::{
        accessibility::AccessibleStringProperty, item_tree::ItemRc, window::WindowInner,
    };
    use std::ops::ControlFlow;
    let window = ui.window();
    let item = ItemRc::new_root(WindowInner::from_pub(window).component())
        .visit_descendants(|item| {
            if item.is_visible()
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
        .unwrap_or_else(|| panic!("Missing {label}"));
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
    if name == "download" {
        item.accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
        assert_eq!(inner.active_popups().len(), 1);
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        window.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        assert_eq!(inner.active_popups().len(), 0);
    }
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
        // The last line must have room to descend, even with a tall script font.
        for y in bounds.3 - 7..=bounds.3 {
            let line = &image.as_slice()[y * w + bounds.0 + 12..y * w + bounds.2 - 12];
            assert!(
                line.iter().all(|pixel| pixel.g < 166),
                "{stem} clipped text"
            );
        }
    };
    if MODELS.iter().any(|m| m.title == label) {
        // The model name is a checkbox label, not a second help trigger.
        window.dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(center.x - 130., center.y),
        });
        mock_elapsed_time(std::time::Duration::from_millis(600));
        assert!(!ui.get_showing_tip(), "model name showed help for {label}");
        window.dispatch_event(WindowEvent::PointerMoved { position });
    }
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

#[test]
fn setup_journey() -> Result<()> {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = Setup::new()?;
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(856., 600.));
    let channel = Rc::new(RefCell::new(None));
    let tracker = channel.clone();
    let exit = connect(&ui, Previous::default(), move |_, _, rx| {
        tracker.replace(Some(rx));
    });
    let received = || channel.borrow().as_ref().unwrap().try_recv();
    ui.show()?;
    let key = |text: slint::SharedString| {
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    };
    let snap = |name| {
        mock_elapsed_time(std::time::Duration::from_millis(650));
        shot(&ui, name);
    };
    assert_eq!(ui.get_language(), 0);
    snap("language");
    assert_eq!(code(&ui), "en");
    assert_eq!(ui.get_languages().row_count(), 14);
    click(&ui, "Continue");
    assert_eq!(ui.get_page(), 1);
    ui.invoke_back();
    click(&ui, "Setup language");
    snap("dropdown");
    key(Key::DownArrow.into());
    key(Key::Escape.into());
    assert_eq!(code(&ui), "en");
    click(&ui, "Setup language");
    key("v".into());
    key("i".into());
    key(Key::Return.into());
    assert_eq!(code(&ui), "vi");
    for (frame, ms) in [1, 45, 65, 80, 120, 180, 240].into_iter().enumerate() {
        mock_elapsed_time(std::time::Duration::from_millis(ms));
        shot(&ui, &format!("motion-{frame}"));
    }
    click(&ui, "Continue");
    assert_eq!(ui.get_page(), 1);
    ui.set_folder(r"\\host\bad".into());
    click(&ui, "Tiếp tục");
    assert!(!ui.get_error().is_empty());
    ui.set_folder(format!(r"C:\{}", "X".repeat(143)).into());
    click(&ui, "Tiếp tục");
    assert_eq!(ui.get_page(), 1);
    assert_eq!(ui.get_error(), text("vi", "invalid"));
    let root = r"C:\Programs\Noveloud";
    ui.set_folder(root.into());
    ui.invoke_clear_error();
    // Sample only the inside of the field, away from its border, caret and clear icon.
    let readable_path = || {
        let pixels = window.take_snapshot().unwrap();
        let field = pixels
            .as_slice()
            .chunks_exact(pixels.width() as usize)
            .skip(320)
            .take(20)
            .flat_map(|line| &line[358..610]);
        let dark = field.clone().filter(|p| p.r.max(p.g).max(p.b) < 80).count();
        let light = field.filter(|p| p.r.min(p.g).min(p.b) > 230).count();
        assert!(
            dark > 50 && light > 3500,
            "Path contrast: {dark} dark and {light} light pixels"
        );
    };
    snap("folder-blur");
    window.set_size(slint::LogicalSize::new(560., 410.));
    snap("compact-data");
    window.set_size(slint::LogicalSize::new(856., 600.));
    snap("folder-vi-ready");
    readable_path();
    let position = slint::LogicalPosition::new(460., 330.);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    snap("folder-focus");
    readable_path();
    assert!(ui.get_desktop());
    click(&ui, text("vi", "shortcut"));
    assert!(!ui.get_desktop());
    snap("folder");
    readable_path();
    click(&ui, "Tiếp tục");
    click(&ui, "Tiếp tục");
    assert_eq!(ui.get_page(), 3);
    assert_eq!(ui.get_total(), "0 MB");
    snap("app-only");
    click(&ui, text("vi", "back"));
    assert_eq!(ui.get_page(), 2);
    assert_eq!(ui.get_count(), 0);
    snap("empty");
    check_hint(&ui, "Tải xuống dự kiến", "download");
    check_hint(&ui, "OmniVoice", "omni");
    check_hint(&ui, "Supertonic 3", "supertonic");
    assert_eq!(mask(&ui), 0);
    click(&ui, "OmniVoice");
    assert_eq!(mask(&ui), 4);
    assert_eq!(ui.get_total(), "3,75 GB");
    click(&ui, "VieNeu v3 Turbo");
    assert_eq!(mask(&ui), 5);
    snap("models");
    click(&ui, "Tiếp tục");
    assert_eq!(ui.get_page(), 3);
    assert!(!ui.get_desktop());
    snap("review-off");
    click(&ui, text("vi", "shortcut"));
    assert!(ui.get_desktop());
    snap("review");
    for _ in 0..3 {
        ui.invoke_back();
    }
    ui.set_reduced(true);
    for (index, lang) in CODES.iter().enumerate() {
        click(&ui, "Setup language");
        key(Key::Home.into());
        for _ in 0..index {
            key(Key::DownArrow.into());
        }
        key(Key::Return.into());
        assert_eq!(code(&ui), *lang);
        click(&ui, "Continue");
        assert!(ui.get_desktop());
        assert_eq!(ui.get_folder(), root);
        shot(&ui, &format!("folder-{lang}"));
        click(&ui, text(lang, "next"));
        assert_eq!(ui.get_page(), 2);
        assert_eq!(mask(&ui), 5);
        shot(&ui, &format!("models-{lang}"));
        for model in &MODELS {
            check_hint(&ui, model.title, &format!("{}-{lang}", model.id));
        }
        assert_eq!(mask(&ui), 5);
        let pixels = window.take_snapshot().unwrap();
        let caption = pixels
            .as_slice()
            .chunks_exact(pixels.width() as usize)
            .skip(550)
            .take(22)
            .flat_map(|line| &line[690..810]);
        assert!(
            caption.filter(|p| p.r > 190 && p.g > 190).count() > 12,
            "Missing Continue text for {lang}"
        );
        click(&ui, text(lang, "back"));
        click(&ui, text(lang, "back"));
        assert_eq!(ui.get_page(), 0);
    }
    click(&ui, "Setup language");
    key(Key::Home.into());
    key(Key::Return.into());
    assert_eq!(code(&ui), "en");
    ui.invoke_next();
    ui.invoke_next();
    assert_eq!(mask(&ui), 5);
    assert_eq!(ui.get_total(), "4.536 GB");
    click(&ui, "OmniVoice");
    assert_eq!(ui.get_total(), "826 MB");
    for i in 1..5 {
        ui.invoke_toggle(i);
    }
    assert_eq!(ui.get_total(), "5.374 GB");
    assert!(ui.get_disclosure());
    snap("models-en");
    click(&ui, "Continue");
    assert_eq!(ui.get_page(), 3);
    snap("review-en");
    window.set_size(slint::LogicalSize::new(560., 410.));
    snap("compact");
    click(&ui, text("en", "shortcut"));
    assert!(!ui.get_desktop());
    key(" ".into());
    assert!(ui.get_desktop());
    check_hint(&ui, "Estimated download", "compact");
    click(&ui, "Install");
    assert_eq!(ui.get_page(), 4);
    ui.invoke_cancel();
    ui.invoke_back();
    assert!(window.is_visible());
    snap("busy");
    finish(&ui, 7);
    assert_eq!(ui.get_page(), 3);
    assert!(!ui.get_error().is_empty());
    assert_eq!(mask(&ui), 31);
    snap("blocked");
    window.set_size(slint::LogicalSize::new(856., 600.));
    ui.invoke_next();
    assert!(received().is_err());
    progress(&ui, Event::Model(0, Step::Ready));
    progress(&ui, Event::Model(1, Step::Ready));
    progress(&ui, Event::Model(2, Step::Download(1512000000, 3200000000)));
    assert_eq!(ui.get_completed(), 2);
    assert_eq!(ui.get_active_model(), 2);
    assert_eq!(ui.get_fraction(), 0.4725);
    assert!(ui.get_activity().contains("1512.0 / 3200.0 MB"));
    snap("download");
    click(&ui, "Cancel");
    assert_eq!(received(), Ok(CANCEL));
    ui.invoke_cancel();
    assert!(received().is_err() && ui.get_stopping());
    progress(&ui, Event::Paused(Issue::Cancelled));
    assert_eq!(ui.get_page(), 6);
    snap("cancelled");
    click(&ui, "Retry");
    assert_eq!(received(), Ok(RETRY));
    assert!(ui.get_reason().is_empty() && !ui.get_stopping());
    assert_eq!(mask(&ui), 31);
    assert_eq!(ui.get_completed(), 2);
    progress(&ui, Event::Model(2, Step::Python));
    assert!(ui.get_fraction() < 0.);
    progress(&ui, Event::Model(2, Step::Failed));
    progress(&ui, Event::Paused(Issue::Space));
    assert_eq!(ui.get_reason(), text("en", "space"));
    snap("retry");
    window.set_size(slint::LogicalSize::new(560., 410.));
    for (index, lang) in CODES.iter().enumerate() {
        ui.set_language(index as i32);
        ui.set_locale_font(locale::font(lang).into());
        progress(&ui, Event::Paused(Issue::Space));
        click(&ui, text(lang, "retry"));
        assert_eq!(received(), Ok(RETRY));
        progress(&ui, Event::Model(2, Step::Download(50000000, 100000000)));
        shot(&ui, &format!("download-{lang}"));
        progress(&ui, Event::Model(2, Step::Failed));
        progress(&ui, Event::Paused(Issue::Busy));
        assert_eq!(ui.get_reason(), text(lang, "busy"));
        shot(&ui, &format!("retry-{lang}"));
    }
    ui.set_language(0);
    ui.set_locale_font(locale::font("en").into());
    click(&ui, "Install later");
    assert_eq!(received(), Ok(LEAVE));
    assert!(ui.get_stopping());
    window.set_size(slint::LogicalSize::new(856., 600.));
    finish(&ui, 17);
    assert_eq!(ui.get_page(), 5);
    assert!(ui.get_incomplete());
    assert!(!ui.get_launch());
    snap("partial");
    finish(&ui, 0);
    snap("finish");
    assert!(!ui.get_incomplete());
    click(&ui, "Finish");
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
    let silent = ["/silent".into()];
    for ver in ["1.0.0.0", "bad"] {
        old.version = Some(ver.into());
        assert!(engine::deployment(&silent, &old, tmp.path()).is_err());
    }
    old.version = Some("0.1.0.1".into());
    let args = engine::deployment(&silent, &old, tmp.path())?;
    assert!(
        !args
            .iter()
            .any(|s| s.to_string_lossy().contains("STORYTTS"))
    );
    assert!(
        old.layout(tmp.path().join("other").to_str().unwrap(), tmp.path())
            .is_err()
    );
    assert!(
        engine::deployment(
            &["/silent".into(), format!("/DIR={}other", dest).into()],
            &old,
            tmp.path()
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn maintenance_journey() -> Result<()> {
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
        version: Some("0.1.0.1".into()),
        language: Some("vi".into()),
    };
    for (ver, page) in [("0.1.0.1", 7), (engine::VERSION, 8), ("1.0.0.0", 9)] {
        let ui = Setup::new()?;
        ui.set_folder(previous.initial(tmp.path()).into());
        let old = Previous {
            version: Some(ver.into()),
            ..previous.clone()
        };
        let started = Rc::new(Cell::new(false));
        let flag = started.clone();
        connect(&ui, old, move |ui, _, _| {
            assert_eq!(mask(ui), 0);
            flag.set(true);
        });
        ui.window().set_size(slint::LogicalSize::new(856., 600.));
        ui.show()?;
        assert_eq!(ui.get_page(), page);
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
        ui.set_voice_count(33);
        for (i, lang) in CODES.iter().enumerate() {
            ui.set_language(i as i32);
            ui.set_locale_font(locale::font(lang).into());
            shot(&ui, &format!("mode-{page}-{lang}"));
        }
        ui.set_language(1);
        ui.set_locale_font(locale::font("vi").into());
        ui.window().set_size(slint::LogicalSize::new(560., 410.));
        shot(&ui, &format!("compact-{page}"));
        ui.window().set_size(slint::LogicalSize::new(856., 600.));
        if page == 7 {
            click(&ui, text("vi", "advanced"));
            assert_eq!(ui.get_page(), 2);
            ui.invoke_toggle(2);
            assert_eq!(mask(&ui), 0);
            ui.invoke_toggle(4);
            assert_eq!(ui.get_total(), "12 MB");
            shot(&ui, "installed-rows");
            ui.invoke_back();
            assert_eq!(ui.get_page(), 7);
            assert_eq!(mask(&ui), 0);
            click(&ui, text("vi", "update_now"));
        } else if page == 8 {
            click(&ui, text("vi", "repair_app"));
            assert_eq!(ui.get_page(), 3);
            ui.invoke_back();
            assert_eq!(ui.get_page(), 8);
            ui.invoke_manage("repair".into());
            ui.invoke_next();
        } else {
            assert!(!ui.get_error().is_empty());
            ui.invoke_next();
        }
        assert_eq!(started.get(), page != 9);
        ui.hide()?;
    }
    let ui = Setup::new()?;
    ui.set_folder(previous.initial(tmp.path()).into());
    connect(
        &ui,
        Previous {
            app: None,
            version: None,
            ..previous
        },
        |_, _, _| panic!("not approved"),
    );
    ui.show()?;
    ui.invoke_next();
    ui.invoke_next();
    assert_eq!(ui.get_page(), 10);
    shot(&ui, "reuse");
    ui.invoke_back();
    ui.set_folder(tmp.path().join("new").display().to_string().into());
    ui.invoke_next();
    assert_eq!(ui.get_page(), 11);
    shot(&ui, "separate");
    ui.invoke_next();
    assert_eq!(ui.get_page(), 2);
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
    let args = engine::deployment(
        &["/silent".into(), format!("/dir={dir}").into()],
        &previous,
        Path::new(r"C:\Local"),
    )
    .unwrap();
    assert!(args.contains(&format!(r"/DIR={dir}\App").into()));
    assert!(args.contains(&format!("/STORYDATA={data}").into()));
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
    assert!(engine::unattended(&["/silent".into(), format!("/STORYDATA={data}").into()]).is_err());
    for lang in CODES {
        let args = engine::interactive(&layout, lang, false, 5).unwrap();
        assert!(args.contains(&format!("/STORYDATA={data}").into()));
        assert!(args.contains(&format!("/STORYLANG={lang}").into()));
    }
    assert!(engine::interactive(&layout, "xx", false, 1).is_err());
    for i in 0..=31 {
        let args = engine::interactive(&layout, "en", true, i).unwrap();
        assert!(args.contains(&"/LANG=en".into()));
        assert!(args.contains(&"/TASKS=desktopicon".into()));
        assert!(args.contains(&format!(r"/DIR={dir}\App").into()));
        assert!(args.contains(&format!("/STORYTTS={i}").into()));
        assert!(engine::unattended(&args).is_err());
    }
    for value in [32, 255] {
        assert!(engine::interactive(&layout, "vi", false, value).is_err());
    }
    assert!(engine::unattended(&["/verysilent".into(), "/LOG".into()]).unwrap());
    assert!(!engine::unattended(&["/LANG=en".into()]).unwrap());
    assert!(engine::unattended(&["/silent".into(), "/sToRyTTs=4".into()]).is_err());
    assert!(engine::unattended(&["/silent".into(), "/StoryLang=ja".into()]).is_err());
    let args = engine::interactive(&layout, "vi", false, 8).unwrap();
    assert!(args.contains(&"/LANG=vi".into()));
    assert!(args.contains(&"/TASKS=!desktopicon".into()));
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
    assert_eq!(size(56, "en"), "56 MB");
    assert_eq!(size(3710, "vi"), "3,71 GB");
    assert_eq!(size(1281, "vi"), "1,281 GB");
}
