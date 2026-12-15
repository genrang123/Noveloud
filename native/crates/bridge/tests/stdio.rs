#![cfg(windows)]

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn stdio_negotiation_permissions_notifications_and_parse_errors() -> Result<()> {
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_project","arguments":{"project_id":"sample","volume_id":0,"phase":"analyze","scope_token":"fake","confirm":true}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"ping"}),
    ];
    let mut process = Command::new(env!("CARGO_BIN_EXE_reader-mcp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut input = process.stdin.take().context("Missing child stdin")?;
        for message in messages {
            writeln!(input, "{message}")?;
        }
        writeln!(input, "{{malformed")?;
    }
    let output = process.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let lines = String::from_utf8(output.stdout)?;
    let replies: Vec<Value> = lines
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(replies.len(), 5); // notifications have no response
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(replies[2]["result"]["isError"], true); // never connects or calls production
    assert_eq!(replies[3]["result"], json!({}));
    assert_eq!(replies[4]["error"]["code"], -32700);
    Ok(())
}

#[test]
fn stdio_permissions_are_independent() -> Result<()> {
    for (flag, expected, present, absent) in [
        ("--allow-text", 6, "read_chapter", "run_project"),
        ("--allow-controls", 8, "run_project", "read_chapter"),
    ] {
        let mut process = Command::new(env!("CARGO_BIN_EXE_reader-mcp"))
            .arg(flag)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        {
            let mut input = process.stdin.take().context("Missing child stdin")?;
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
            )?;
        }
        let output = process.wait_with_output()?;
        assert!(output.status.success());
        let reply: Value = serde_json::from_slice(&output.stdout)?;
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), expected);
        assert!(tools.iter().any(|tool| tool["name"] == present));
        assert!(!tools.iter().any(|tool| tool["name"] == absent));
        if flag == "--allow-controls" {
            for name in ["pause_job", "resume_job"] {
                assert!(tools.iter().any(|tool| tool["name"] == name));
            }
        }
    }
    Ok(())
}

#[test]
fn stdio_controls_require_confirmation_before_pipe_access() -> Result<()> {
    let mut process = Command::new(env!("CARGO_BIN_EXE_reader-mcp"))
        .arg("--allow-controls")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut input = process.stdin.take().context("Missing child stdin")?;
        for (id, name) in [(1, "pause_job"), (2, "resume_job"), (3, "run_project")] {
            let arguments = match name {
                "run_project" => {
                    json!({"project_id":"sample","volume_id":0,"scope_token":"fake","phase":"synthesize_audio"})
                }
                _ => json!({"project_id":"sample","expected_run_number":1,"job_id":"job-1"}),
            };
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
            )?;
        }
    }
    let output = process.wait_with_output()?;
    assert!(output.status.success());
    let lines = String::from_utf8(output.stdout)?;
    let replies: Vec<Value> = lines
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(replies.len(), 3);
    for reply in replies {
        assert_eq!(reply["result"]["isError"], true);
        let text = reply.to_string();
        assert!(!text.contains("SECRET") && !text.contains("fake"));
    }
    Ok(())
}
