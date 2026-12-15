# reader-history (M4)

Standalone Rust auxiliary token history and AI endpoint/credential identity. No HTTP server, network client, DNS lookup, Python process or UI is started by this crate.

## Integration API

```rust,no_run
use reader_history::{History, SyntheticHistory, Run, Attempt};
use std::path::Path;

// Read-only: use the library's token-usage.db, not project.db.
let history = History::open_read_only(Path::new("library/token-usage.db"), "process-session-id")?;
let page = history.list_runs(0, 50, true)?; // true = productions; false = jobs
let detail = history.run_detail("production-id", true)?; // None = unknown ID
let totals = history.totals()?;
let operations = history.usage_rows()?;
# Ok::<(), anyhow::Error>(())
```

`list_runs` returns WebApp-compatible JSON `{runs,total,unassigned}`. `run_detail` returns `{run,phases,attempts}` plus `jobs` for a production, following `chat/usage_history.py`. This is an in-process command API, ready for an app/bridge adapter; it does not bind a local HTTP endpoint. Page offset/limit are unsigned, with limit at most 200. Missing databases return empty history without creating their parent directory or a file. Corrupt and unsupported database schemas return errors.

Reads use SQLite `READ_ONLY`, a five-second busy timeout, short snapshot transactions, and TEMP views for optional historical columns. Neither `user_version`, main tables, indexes nor stored running statuses are changed. No `immutable` flag is used. WAL-format databases and databases with WAL/rollback journals are refused before SQLite opens them, because a read-only SQLite connection may still need shared-memory writes. Supply a consistent isolated rollback-journal snapshot from the recovery layer for that case; this crate does not recover or checkpoint a source database. A missing `production_id` is projected to NULL; each legacy job remains a separate production. A running job/phase from another session displays as `interrupted` in the returned JSON only. The caller must pass the same unique session ID to `Run::new` and `History::open_read_only` during a process lifetime.

The JSON metric names, nullable reasoning/cache counts, UTC attempt stamps, per-phase request aggregation, chronological attempt details and summed execution durations follow Python. Production summaries use the first job's metadata, the last job's status, and exclude probe jobs. Execution time sums job durations before joining attempts; pause gaps and multiple attempts cannot inflate it. Unfinished productions have a NULL duration. Counts missing either input or output increment `missing`; the detail total for that attempt remains NULL. Summary totals sum known input/output only. NULL historical `sent` is treated as sent. Unsent attempts remain visible but contribute only to `unsent`, never token totals. Cached tokens are included in input, reasoning tokens in output; neither is added again. `usage_rows` preserves a separate `legacy` residual for totals written before per-request history existed.

## Synthetic-only writes

```rust,no_run
# use reader_history::{SyntheticHistory, Run, Attempt};
# use std::path::Path;
let mut writer = SyntheticHistory::create(Path::new("native/target/new-synthetic-library"))?;
let mut run = Run::new("job-1", "translate", "continue", "2026-02-01T00:00:00Z", "session-1");
run.production_id = Some("production-1".into());
writer.start_run(&run)?;
writer.begin_phase("job-1", "translate", "2026-02-01T00:00:00Z")?;
let mut attempt = Attempt::new("script_translation", Some(12), Some(4));
attempt.job_id = Some("job-1".into());
attempt.phase = Some("translate".into());
attempt.request_id = Some("local-request-1".into());
writer.record(&attempt)?;
writer.finish_run("job-1", "completed", "2026-02-01T00:00:01Z")?;
# Ok::<(), anyhow::Error>(())
```

Only `SyntheticHistory::create` can obtain a writer. It requires an entirely new directory under existing real directory ancestors, rejects symlinks and Windows reparse points, and creates only `token-usage.db` with Python-compatible tables and indexes. There is no API for enabling writes to an existing library or reopening a writable path. The capability owns its SQLite connection; mutations need `&mut self`, so callers serialize their writer. SQLite uses `foreign_keys=ON`, `synchronous=FULL`, and a five-second busy timeout. Attempt insertion and totals increment are one transaction, as are run finish and phase closure. `end_phase` and `reject` match Python's conditional updates. Request IDs are correlation IDs, not a uniqueness constraint: intentionally repeated attempts are retained, matching Python.

Continue callers must reuse a production ID supplied by the production/checkpoint module; explicit reruns must supply a new ID. This history never decides whether to resume, retry, approve a destination, or send a request. Treat any write error as a metering failure; it must never cause another paid call. Persist the valid result in project.db independently, then record auxiliary metering. No paid content, prompts or API keys belong in attempt metadata.

## Endpoint and Credential Manager

```rust,no_run
use reader_history::{endpoint::Endpoint, credentials::{CredentialBackend, get_secret, set_secret}};
# fn example(backend: &impl CredentialBackend) -> anyhow::Result<()> {
let endpoint = Endpoint::parse("HTTPS://EXAMPLE.COM:443/v1/")?;
assert_eq!(endpoint.base_url(), "https://example.com:443/v1");
assert_eq!(endpoint.completion_url(), "https://example.com:443/v1/chat/completions");
let key = get_secret(backend, &endpoint)?;
set_secret(backend, &endpoint, "")?; // explicit delete
# Ok(()) }
```

`Endpoint` preserves Python's endpoint identity: lowercase scheme/host, preserve explicit default port, Unicode host and path spelling, remove trailing path slashes, reject embedded credentials, whitespace/control, queries/fragments and non-HTTP(S) schemes. Remote cleartext HTTP is rejected. Literal loopback is accepted. HTTP `localhost` needs the complete, nonempty exclusively-loopback resolver result through `Endpoint::with_localhost_addresses`; the crate performs no DNS itself. Transport must validate/pin addresses again at send time and enforce the separate project destination approval. Unlike Python's permissive URL parser, backslashes are rejected to avoid transport/parser disagreement.

`CredentialBackend` is injected. On Windows, the opt-in `WindowsCredentialManager` implements `CredReadW`, `CredWriteW`, `CredDeleteW` and frees reads through RAII `CredFree`. Target is exactly `StoryAudiobook:<normalized base URL>`; account is the normalized URL, type is GENERIC, persistence is LOCAL_MACHINE. Blob bytes are UTF-16LE with no terminator, as in Python. Missing keys return an empty string, empty writes delete, missing deletes succeed, malformed UTF-16 fails, NUL keys and blobs over 2560 bytes fail. Errors never include key/blob content. Importing/constructing the backend does not access the store; explicit get/set calls do.

## Validation and limitations

Verified in this workspace with `cargo test --offline --release -p reader-history` (9 tests passed, 0 ignored), `cargo clippy --offline --release -p reader-history --all-targets -- -D warnings` and `cargo fmt -p reader-history -- --check`. `CARGO_TARGET_DIR=native/target/history-build` (absolute when invoking Cargo from native/) isolates concurrent builds.

The offline `compatibility` example creates a new synthetic library and prints a JSON snapshot for comparison against the Python reader; it cannot open an existing library for writes. A direct comparison against the current Python `list_runs`, `run_detail`, `usage_totals` and `usage_rows` passed for all five output sections (production page, jobs, detail, totals, operations). The generated synthetic database and comparison result are under `native/target/history-python-compat*`.

Standard tests use fresh synthetic databases under `native/target/history-tests` and in-memory credential fakes. Coverage includes old-schema read-only byte preservation, WAL refusal with sidecar byte preservation, legacy residuals, interrupted phases, continuation/probe boundaries, token subsets and missing usage, rollback of an attempt when totals fail, endpoint normalization/loopback rules, exact target and UTF-16 bytes, size limits, malformed encoding and deletion. The ignored `isolated_windows_credential_lifecycle` test creates a unique `.invalid` target, writes and replaces synthetic data, then deletes the target and confirms its absence. Run on Windows with `cargo test --release --locked -p reader-history --test endpoint_credentials -- --include-ignored`. This test does not touch existing keys. Production libraries, concurrent filesystem replacement and physical disk exhaustion remain outside this suite. A trigger simulates a totals write failure; it is not a physical disk-full test. Historical optional columns are supported for reads; upgrades and writable existing libraries are deliberately outside the M4 test-only write boundary.
