//! Test-only bridge to the Python compatibility reference. Never linked into Studio.
use std::{env, path::Path, process::Command};

pub fn command() -> Command {
    let native = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let repo = native.parent().unwrap();
    let reference = env::var_os("READER_REFERENCE_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| repo.to_owned());
    assert!(
        reference.is_absolute()
            && reference
                .join("src/story_audiobook/projects/store.py")
                .is_file(),
        "Set READER_REFERENCE_ROOT to the absolute directory containing the test reference (see native/README.md)"
    );
    let python = env::var_os("READER_REFERENCE_PYTHON")
        .or_else(|| {
            if env!("CARGO_PKG_NAME") == "reader-versions" {
                env::var_os("READER_VERSIONS_PYTHON")
            } else {
                None
            }
        })
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            repo.join(if cfg!(windows) {
                ".venv/Scripts/python.exe"
            } else {
                ".venv/bin/python"
            })
        });
    let mut cmd = Command::new(python);
    cmd.current_dir(repo)
        .env("READER_NATIVE_SOURCE", native)
        .env("PYTHONPATH", reference.join("src"))
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-X", "utf8"]);
    cmd
}
