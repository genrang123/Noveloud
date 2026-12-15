# reader-script

Transport-independent M4 script processing. The crate accepts source text, character records and JSON values. It returns data for the caller to send, validate, or persist.

## Integration

1. Use `segmentation::plan` with chapter text and protected spans. It returns the Python-compatible analysis chunk with numbered sentences. `start` and `end` are half-open chapter offsets in Unicode scalar values. Segment `first` and `last` are inclusive, one-based sentence IDs. `Segment::source_range` resolves those IDs back to chapter offsets.
2. Build a canonical payload and call `IdentityMap::encode_payload` once for the request. Keep the resulting map for `AnalysisContext::validate_wire` or `ReconcileContext::validate_wire`. The map scopes permitted character IDs to that request. Use a map created from the full registry to validate saved analysis receipts. Keep the registry ordering supplied by `IdentityMap` when building the prompt.
3. Obtain the relevant instruction and `Schema::json()`. `analysis_instruction()` returns the checkpoint instruction. Add `COVERAGE_INSTRUCTION` when sending a fresh metadata request. For legacy combined analysis and translation, use `combined_instruction`; for batch translation, use `batch_instruction`. `target_locale` supplies the exact optional locale field used in Python.
4. Preserve the unmodified request for checkpoint identity and candidate repair. Call `prompt::prepare_prompt` on initial generation only, then `prompt::compact_json` on the returned payload. Both use insertion order, including nested objects. `request_digest(&[...])` computes Python `_digest(*values)` using a JSON array of arguments with recursive key sorting and SHA-256. Supply the original arguments from the corresponding Python fingerprint formula, including the appropriate semantic or wire instruction version. `digest_json` exposes the UTF-8 text used for the hash.
5. Validate metadata with `AnalysisContext::validate_wire`. It fills compact defaults, expands public IDs, validates evidence and internal coverage, and checks fixed POV and listener relationships. Select `AnalysisMode::Combined` to require translated `text_vi` in each segment. `validate_receipt` handles the legacy defaults used by stored Python responses.
6. Use `translation::passages_from_analysis` and `plan_batches` to compute half-open passage groups. `batch_payload` adds local IDs and nearby references to the canonical request. Pass accepted translations, including manual edits, in order to the next group. `validate_batch` validates IDs, nonblank text, and sustained alignment. `attach_translation` also supports legacy replies keyed by every source sentence. It returns a copy of the metadata with translations attached.
7. Use `ReconcileContext` with the full registry and chapter TEMP declarations. A verified short-name mapping can be supplied from an independently verified prescan. The response identifies proposed promotions and aliases for the caller to persist. Once the caller resolves promotions to public IDs, `remap_segment` applies the final mapping to an unprotected segment and returns review flags.

## Scope and parity

Python fixtures cover exact compact JSON and appended instructions, recursive digests, localized instructions, Unicode character offsets, and protected cuts. Digests accept finite JSON values, including large JSON integers. The JSON interface requires valid Unicode scalar strings.

The current Python planner analyzes one whole chapter at a time. The Rust metadata validator makes deterministic quote-boundary repairs. Ambiguous boundary choices return a coverage error for the caller. Full-volume prescan, remote repair, protected-span publication, receipt and job persistence, and retry policy belong to the integration layer. End-to-end reuse of paid Python receipts needs verification there.

Check the embedded instructions, schemas, Unicode tables and fixtures against the current Python reference from the repository root using the project environment (Python 3.12). The check regenerates all outputs in a temporary directory and reports only mismatched paths. It compares instruction bytes exactly and tolerates CRLF in JSON and TSV.

```bash
PYTHONPATH=src python native/crates/script/tests/generate_fixtures.py --check
```

After reviewing an intentional reference change, regenerate the fixtures and embedded assets with the following command.

```bash
PYTHONPATH=src python native/crates/script/tests/generate_fixtures.py
```

Run the crate checks from `native/`.

```bash
source .tools/env.sh
cargo test --offline --release -p reader-script
cargo clippy --offline --release -p reader-script --all-targets -- -D warnings
cargo fmt -p reader-script --check
```
