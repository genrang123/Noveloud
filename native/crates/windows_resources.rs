use std::{env, fs, path::PathBuf, process::Command};

pub fn windows_resources(binary: &str, description: &str) {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let revision = env!("CARGO_PKG_VERSION_PRE")
        .strip_prefix("alpha.")
        .unwrap_or("65535");
    let version = format!(
        "{}.{}.{}.{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        revision
    );
    let rc = include_str!("app/windows.rc")
        .replace("APP_BINARY", binary)
        .replace("APP_DESCRIPTION", description)
        .replace("APP_VERSION_TEXT", env!("CARGO_PKG_VERSION"))
        .replace("APP_VERSION", &version.replace('.', ","));
    fs::write(out.join("studio.rc"), rc).unwrap();
    let ico = include_bytes!("../packaging/art/studio.ico");
    fs::write(out.join("studio.ico"), ico).unwrap();
    let (compiler, args, resource) = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        (
            "rc.exe",
            &["/nologo", "/fostudio.res", "studio.rc"][..],
            "studio.res",
        )
    } else {
        (
            "windres",
            &["-i", "studio.rc", "-O", "coff", "-o", "studio.o"][..],
            "studio.o",
        )
    };
    let status = Command::new(compiler)
        .args(args)
        .current_dir(&out)
        .status()
        .expect("Windows resource compiler required");
    assert!(status.success(), "Windows resource compilation failed");
    println!("cargo:rustc-link-arg-bins={}", out.join(resource).display());
}
