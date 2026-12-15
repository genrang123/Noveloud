use std::path::PathBuf;

pub fn find_test_python() -> PathBuf {
    if let Some(path) = std::env::var_os("READER_REFERENCE_PYTHON") {
        let python = PathBuf::from(path);
        assert!(
            python.is_absolute() && python.is_file(),
            "Set READER_REFERENCE_PYTHON to an absolute interpreter path"
        );
        return python;
    }
    if let Ok(root) = reader_speech::discover_workspace_root() {
        for dir in [".venv", "runtime/venv"] {
            let python = root.join(dir).join(if cfg!(windows) {
                "Scripts/python.exe"
            } else {
                "bin/python"
            });
            if python.is_file() {
                return python;
            }
        }
    }
    // WorkerConfig checks the file before spawning, so resolve PATH here.
    let name = if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .expect("Set READER_REFERENCE_PYTHON or add Python to PATH")
}
