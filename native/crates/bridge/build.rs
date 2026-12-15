#[path = "../windows_resources.rs"]
mod resources;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        resources::windows_resources("reader-mcp.exe", "Noveloud MCP Adapter");
    }
}
