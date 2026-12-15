#[path = "../windows_resources.rs"]
mod resources;

fn main() {
    slint_build::compile("../../ui/studio.slint").expect("compile Studio UI");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        resources::windows_resources("Noveloud.exe", "Noveloud");
    }
}
