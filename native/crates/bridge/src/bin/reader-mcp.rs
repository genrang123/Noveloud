//! MCP stdio process. stdout is reserved for UTF-8 JSON-RPC lines.
#[cfg(windows)]
fn main() {
    if run().is_err() {
        eprintln!(
            "Native MCP adapter stopped. Check the running Studio and bridge permissions; check get_job before retrying a control request."
        );
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn run() -> anyhow::Result<()> {
    use anyhow::{bail, ensure};
    use reader_bridge::{Adapter, Client, MAX_FRAME_BYTES, Permissions};
    use serde_json::json;
    use std::io::{BufRead, Read, Write};

    let _install = reader_bridge::maintenance::startup_guard()?;
    let mut permissions = Permissions::default();
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--allow-text" => permissions.allow_text = true,
            "--allow-controls" => permissions.allow_controls = true,
            "--help" | "-h" => {
                eprintln!(
                    "reader-mcp [--allow-text] [--allow-controls]\nConnects only to this Windows account's already-enabled native Studio pipe. No automatic startup or retries."
                );
                return Ok(());
            }
            _ => bail!("Unknown adapter option"),
        }
    }
    let adapter = Adapter::new(permissions);
    let mut client = Client::new()?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut line = Vec::new();
        let count = (&mut input)
            .take((MAX_FRAME_BYTES + 2) as u64)
            .read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        ensure!(
            line.last() == Some(&b'\n'),
            "Incomplete or oversized MCP frame"
        );
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        ensure!(line.len() <= MAX_FRAME_BYTES, "Oversized MCP frame");
        let reply = match serde_json::from_slice(&line) {
            Ok(message) => adapter.respond(message, |method, args| client.call(method, args)),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(reply) = reply {
            let mut bytes = serde_json::to_vec(&reply)?;
            if bytes.len() > MAX_FRAME_BYTES {
                bytes = serde_json::to_vec(
                    &json!({"jsonrpc":"2.0","id":reply["id"],"error":{"code":-32603,"message":"Result too large; request a smaller page"}}),
                )?;
            }
            bytes.push(b'\n');
            output.write_all(&bytes)?;
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Native MCP requires Windows named pipes.");
    std::process::exit(1);
}
