#[path = "../windows_resources.rs"]
mod resources;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(setup_fixture)");
    println!(
        "cargo:rustc-env=PACKAGE_VERSION={}",
        resources::package_version()
    );
    println!("cargo:rerun-if-env-changed=STORY_SETUP_ENGINE");
    println!("cargo:rerun-if-env-changed=STORY_SETUP_STUDIO_SHA256");
    println!("cargo:rerun-if-changed=../windows_resources.rs");
    println!("cargo:rerun-if-changed=../app/windows.rc");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let data = if let Some(engine) = std::env::var_os("STORY_SETUP_ENGINE") {
        let path = std::path::Path::new(&engine);
        assert!(path.is_absolute());
        println!("cargo:rerun-if-changed={}", path.display());
        let digest = std::env::var("STORY_SETUP_STUDIO_SHA256").unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        format!(
            "const ENGINE: &[u8] = include_bytes!({path:?});\nconst STUDIO_HASH: &str = {digest:?};"
        )
    } else {
        // Workspace builds and UI tests never contain an installer payload.
        String::from(r#"const ENGINE: &[u8] = &[]; const STUDIO_HASH: &str = "";"#)
    };
    std::fs::write(out.join("payload.rs"), data).unwrap();
    slint_build::compile("../../ui/setup.slint").expect("compile setup UI");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        resources::windows_resources("story-setup.exe", "Noveloud Setup");
    }
}
