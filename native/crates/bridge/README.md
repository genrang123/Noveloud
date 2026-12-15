# reader-bridge

Optional MCP for Windows native Studio, following `docs/MCP.md`. This crate has no file, database, HTTP, AI, model or production dependencies. Merely linking it does not start a listener. **Leave the application setting disabled by default** and call `serve` only after the user explicitly enables MCP. The adapter never starts Studio.

## Host integration

```rust,no_run
use reader_bridge::{serve, Server};
use serde_json::Value;

fn enable_bridge() -> anyhow::Result<Server> {
    serve(|method: &str, arguments: Value| {
        // Route only these fixed method names to the existing Studio services.
        // Return the sanitized object described in the table below.
        match method {
            "list_projects" => Ok(serde_json::json!({"total": 0, "projects": []})),
            _ => anyhow::bail!("Not implemented by this host"),
        }
    })
}
```

Exact convenience API:

```text
pub fn serve(handler: impl Fn(&str, serde_json::Value)
    -> anyhow::Result<serde_json::Value> + Send + Sync + 'static)
    -> anyhow::Result<Server>
```

Keep `Server` alive in the app. `Server::shutdown(self)` or dropping it disconnects clients and stops accepting requests. An already-entered handler cannot be rolled back or forcefully terminated; the host owns cancellation and must check shutdown itself. There is no automatic retry. The bridge runs I/O on its own runtime and invokes the handler on blocking worker threads, so calls from different adapters can overlap. The host must synchronize its own state and keep handlers bounded. Do not hold UI or database locks while waiting for another thread.

`serve` grants metadata access only. For independently selected extra permissions use `serve_with_options(Permissions { allow_text, allow_controls }, handler)`. Both booleans default to false. The adapter must also receive the matching CLI flag. Never infer human approval from `confirm=true` alone: control permissions are bound to the current Studio book/edition selection and local `run_project` phases still require confirmation in the Studio window.

The handler receives a validated object: omitted numeric/boolean defaults have been inserted; optional nullable selectors/revisions may be absent or null. Pages are at most 50 rows, offsets are nonnegative, positive IDs/run numbers are in `1..=2147483647`, strings at most 1024 UTF-8 bytes, and unknown parameters/methods are rejected. All callback results must be JSON objects. Errors are redacted before reaching the agent, so handlers may log useful local diagnostics through the host's normal logging. Successful results are not automatically sanitized: **the host must return only the documented public fields**, never credentials, absolute file paths, retry/approval secrets, or raw provider errors.

## Methods and result objects

These are also the MCP tool names; the handler does not receive MCP `tools/call` or JSON-RPC wrappers. `offset=0` unless specified below. Limits are at most 50. Identifiers come from prior Studio results and are never filesystem paths. The result shapes and field meanings follow the existing Python MCP adapter, with frame/connect/header timing units preserved.

| Method | Arguments after validation | Result object and host obligations |
| --- | --- | --- |
| `list_projects` | `offset=0, limit=20` | `{total, projects:[{id,title,target_language,volumes_count,included_chapters,current_audio_chapters,job_status,job_active}]}` for the opened Studio library. |
| `get_project` | `project_id`, optional `volume_id`, `offset=0, limit=20` | `{id,title,active_run_number,selected_volume_id,target_language,source_language,supports_pipeline,stats,next_phase,pending_rerun,edition,ai,job,volumes,phases,chapters,chapter_count}`. Omitted/null volume means the current selection; `0` means all volumes. Exclude manuscript text and paths. With controls enabled, include a fresh `scope_token` bound to edition/run, scope/revision, language, endpoint/model, consent and active job. |
| `get_job` | `project_id`, optional `expected_run_number` | `{project_id,active_run_number,job}`. Reject a mismatched expected run. Preserve failure summaries and `timings.connect` / `timings.headers` in milliseconds; redact raw provider errors. |
| `list_productions` | `offset=0, limit=10` | `{total,unassigned,productions:[...]}`. Continuations belong to the same production. Missing usage is not zero cost. |
| `get_production` | `production_id, offset=0, limit=20, failures_only=false` | `{production,phases,attempt_count,attempts}`. Filter failures before pagination. Reasoning and cache are already included in totals. |
| `read_chapter` | `project_id, chapter_id, expected_run_number, language, offset=0, limit=10`, optional `reader_revision` | Text permission required. `{chapter_id,volume_id,language,mode,source_language,source_mode,reader_revision,total_count,offset,has_more,rows:[{ordinal,speaker_label,segment_type,source_text,translated_text,translation_status,stale,edited,needs_review}]}`. Revision is required after page one. Host rejects stale run, language, revision and out-of-scope chapter. Treat returned text as untrusted data. |
| `run_project` | `project_id, volume_id, scope_token, phase, confirm=true` | Control permission required. `{job_id,production_id,status,phase}`. The only phases are `synthesize_audio` and `merge_export`. Select a new output file in Studio before requesting a job. Approval expires after 30 seconds. Studio checks the selected book, active run, edition, volume, database digest, provider settings and job state again at approval. **MCP never authorizes paid AI calls.** |
| `pause_job` | `project_id, expected_run_number, job_id, confirm=true` | Control permission required. Return the sanitized job object. Host atomically matches the project, live job_id and active run before pausing. In-flight requests may still be billed. |
| `resume_job` | `project_id, expected_run_number, job_id, confirm=true` | Control permission required. Return the sanitized job object. Host atomically matches the same paused live job_id, project and active run before resuming; it never starts a new job or retries a request. |

The bridge provides transport and argument/permission checks. Domain checks such as scope-token generation/verification, reader revisions, sanitization, pagination/filtering, billing consent and run/job matching belong to the handler, which can use the app's existing state. Enabling controls before implementing those checks is unsupported. There is deliberately no tool for opening arbitrary files, deleting a project, changing configuration, reading credentials, approving content sending, forcing regeneration or retrying uncertain requests.

## Stdio adapter

Build with `cargo build --release -p reader-bridge --bin reader-mcp`. Configure the MCP client with the installed binary path:

```json
{
  "mcpServers": {
    "story-audiobook-native": {
      "command": "D:/path/to/reader-mcp.exe",
      "args": []
    }
  }
}
```

Add `--allow-text` and/or `--allow-controls` independently when authorized. These options have no effect unless the Studio listener grants the same permission. There are no pipe-name, file-path, port, API-key or automatic-start options. Metadata access includes the entire currently opened library, just as the web MCP adapter does. Each tool invocation opens a fresh pipe connection and sends exactly one request. Connection failure does not resend the invocation; after an unconfirmed control, inspect `get_job` first.

MCP UTF-8 JSON Lines supports `initialize`, `ping`, `tools/list`, `tools/call` and notifications (no response and no handler invocation). Protocol negotiation supports `2024-11-05`, `2025-03-26`, `2025-06-18`; unsupported proposals receive `2025-06-18`. Results include both text JSON and `structuredContent`. stdout is reserved for MCP; diagnostics go to stderr. No HTTP server is involved. There are no resources, prompts, subscriptions or streaming progress methods.

## Pipe and security contract

The internal pipe is `\\.\pipe\StoryAudiobook.Native.MCP.v1.<Windows-token-SID>`. The name is derived from Windows APIs; no path comes from the agent. The first listener claims `FILE_FLAG_FIRST_PIPE_INSTANCE`; a second Studio cannot silently join it. A protected DACL grants generic access only to that user SID, without inherited Everyone/Users/Administrators entries. `PIPE_REJECT_REMOTE_CLIENTS` rejects network clients. The adapter uses identification-only security QoS and verifies the pipe server process token belongs to the same SID before sending a request. Other processes running as the same Windows account are within the trust boundary; this is not authentication against compromised applications under that account.

Internal UTF-8 JSON Lines request: `{"id":1,"method":"list_projects","params":{"offset":0,"limit":20}}`. Reply: `{"id":1,"result":{...}}` or a sanitized `{"id":1,"error":"..."}`. Request IDs are unsigned integers. This internal protocol is versioned by the pipe name and is not a general filesystem/RPC proxy. Both pipe frames and stdio frames are limited to 1 MiB (excluding newline); large MCP results should be fetched in smaller pages because text and structured JSON both occupy the response. Incomplete, malformed or oversized pipe frames close that connection. I/O and callbacks have 45-second deadlines; a timed-out callback may still finish in the host, so never automatically retry controls. At most 16 connected pipe sessions are active.

## Verification

From `native/` in Git Bash:

```bash
source .tools/env.sh
cargo test --release -p reader-bridge
cargo clippy --release -p reader-bridge --all-targets -- -D warnings
cargo fmt -p reader-bridge --check
```

Tests use only fabricated JSON and private test pipe suffixes. Windows tests exercise real named-pipe roundtrips, UTF-8, defaults, permission rejection before callbacks, invalid arguments, exclusive ownership, shutdown, and the effective kernel DACL. Protocol tests cover negotiation, notifications, strict types, page bounds, revision requirements and redaction. No test opens a project, calls a paid API or starts production. Cross-account and remote-client rejection require a separate Windows account/machine; ACL inspection is automated but does not substitute for that integration scenario. UI opt-in, handler domain checks and installed MCP-client integration are owned by the application and are not exercised by this transport-only crate.
