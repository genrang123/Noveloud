# Chapter and volume production in Native Studio

`reader-pipeline` takes one chapter snapshot and runs a chapter-scoped prescan, script analysis, TEMP identity reconciliation, and direct translation. Use the API from a worker thread. A dedicated native SQLite journal stores validated replies and attempt history across application restarts.

## Slint integration

1. Build a `ChapterInput` with the chapter title, unmodified source, source language, current `reader_script::identities::Character` registry, and existing `PassageEdit` rows. Set `ChapterKey.book` to a stable book and project edition ID. Use the same run ID for Continue and a fresh run ID for an intentional rerun. `target_language` accepts a language code such as `en` or `original`.
2. Open `Pipeline::open` on a dedicated journal in the demo workspace. Reopen the same journal after restarting the app. Use one handle per worker. Construct `reader_ai::ChatClient` and `reader_ai::Consent` for the confirmed endpoint, book, and edition language.
3. Call `pipeline.run(&input, &client, &consent, retry, |phase| pause_requested())`. The callback receives `Prescan`, `Analysis`, `Reconciliation`, `Translation { batch }`, and `Publish` as applicable. It can forward the phase to the Slint event loop and check an atomic pause flag. Returning true stops before that phase. An in-flight request finishes and checkpoints before the worker checks the flag again.
4. Handle `RunState::Paused { next }` by keeping the input snapshot and current UI results. On `RunState::Complete(output)`, compare the live project revision to the worker's input revision before publishing. Each passage has source, speaker ID, translation, half-open Unicode scalar offsets, and a review flag. The source slices concatenate to the input, including whitespace. Slint or Rust components that operate on UTF-8 bytes or UTF-16 code units must convert the offsets at their boundary.

A protected edit keeps one output passage even if the model returns multiple script segments inside it. The first script segment supplies metadata the edit leaves unspecified. A supplied speaker or translation takes precedence, including an explicitly empty translation. Reconciliation skips the provider when there are no temporary identities. Original and matching-primary-language editions use source text with the same edit precedence. Translation groups contain at most 50 passages, and groups fully covered by manual translations are reused locally.

## Continue and usage

Call `run` again with the same snapshot, journal and provider configuration to reuse accepted replies. A changed source, registry or edit snapshot produces `PipelineError::Changed`. Keep the previous results visible while processing any new revision. The input snapshot and journal belong to the same project revision. Each caller owns that revision check when publishing.

`PipelineError::Request` identifies the phase and its `reader_ai::AiError`. For `NeedsConfirmation(attempt)`, show the attempt to the user. After approval, Continue with `Some(Retry::Resend { phase, attempt })`. For `NeedsRepair(attempt)`, ask separately for a script correction and pass `Some(Retry::Repair { attempt })`. The two permissions cannot be exchanged. The journal accepts only the latest incomplete attempt in that unit. A lost response, provider error or invalid reply does not trigger an automatic resend.

`ChapterOutput.receipts` contains accepted units and their usage. Use each receipt's `attempt` as the journal-local ID and `reused` to distinguish replay from a new provider request. `pipeline.history(&input.key, phase)` includes failed and incomplete attempts. Missing counters stay `None`. Cache tokens are included in input and reasoning tokens are included in output when the provider reports them.

## Running a volume

Studio holds a Native production file lock, calls `begin_production` and keeps its returned run ID in every chapter key. `run_volume` scans included chapters together, checks literal evidence and one POV per chapter, then carries the registry forward in source order. New character IDs derive from the book and normalized name. Independent chapter execution remains sequential. The caller publishes only a complete validated result, then calls `mark_published`. `analyze_volume` stops with script receipts, so later translation can reuse them without publishing source text as a translation.

### Source evidence and whitespace

When an AI response quotes a TEMP sample or description, a fact, an alias, a pause or reconciliation evidence, Native checks the original text first. If whitespace differs, the validator can recover a unique source span, preserving its exact spelling, punctuation and Unicode positions. A TEMP description must occur inside its sample. Sentence evidence stays within a single sentence, with the cited sentence preferred. Ambiguous matches and changes to non-whitespace characters still fail. This applies to provider replies, including local rechecks of saved replies. The original assistant content and saved receipt format stay unchanged.

### Dialogue listeners and saved analyses

On the wire, `m`, `f`, `SYS_EXTRA_MALE` and `SYS_EXTRA_FEMALE` are generic speaker roles. When a character listener uses one of these codes, the validator records an unknown listener with a null ID and preserves the speaker. For `group`, `self` and `unknown`, an omitted ID defaults to null. A character listener still needs a valid individual ID.

Before an approved analysis repair, or on ordinary continuation, Native can revalidate the latest rejected original reply locally. The request fingerprint, saved response, parsed result and any repair digest must agree. A successful recheck reuses the original attempt and meter. A failed recheck grants no new permission to send a request.

### Resuming a rejected prescan

When checking a name, the validator accepts a hesitation (`…` or `...`) between consecutive parts of the name in a single verified quote. The quote must still match its source chapter.

Prescan resolves exact character IDs first. For a POV reference or character update, it can recover one omitted, extra or substituted lowercase hex digit after `char_native_` if exactly one 64-digit ID in the supplied registry matches. Short provisional labels and system roles require exact matches. Duplicate IDs, conflicting POVs, name changes and unsupported aliases still fail validation. The correction applies in memory and preserves the original assistant response, request fingerprint and usage.

Continue checks the latest complete prescan response again locally when its original request fingerprint matches and the failure was a domain validation error. It checks the saved assistant content against the decoded result, schema, chapter evidence, registry and points of view. If accepted, the same attempt becomes `done` and keeps its original usage. Missing or inconsistent captures and rejected responses still require approval for a resend. New partitions may incur their usual API charges. Treat the journal as private book data.

### Oversized prescan context partitioning

Inputs whose prescan prompt fits within the 96 KiB context budget (`MAX_PRESCAN_CONTEXT_BYTES`) keep the single `pipeline/prescan` unit and prompt format unchanged for full receipt compatibility. For a new volume or chapter that exceeds the budget, prescan runs sequentially under the first chapter's key in units named `pipeline/prescan/1`, `pipeline/prescan/2` and so on.

- Each request fits as many complete chapters as the budget permits. A longer chapter is split on UTF-8 boundaries, preferring paragraph, line, sentence or whitespace breaks. The registry, title, instructions and schema count toward the limit. If they leave insufficient space, the next request is blocked. Existing whole-volume attempts retain their original unit and retry policy.
- Each partition is validated strictly against its own supplied chapter text (`validate_partition`) before updating the sorted `BTreeMap` registry and chapter POVs. When a single chapter spans multiple slices, a resolved `first_person` ID overrides `third_person` or unresolved `first_person`, while conflicting distinct `first_person` narrator IDs fail validation for that partition.
- Each partition journals its own receipt in `ai_attempts`, and `pipeline.history(&key, Phase::Prescan)` returns both unpartitioned and partitioned prescan attempts in ID order. Pausing, reopening, or resuming replays completed partitions (`reused: true`) without resending, checks the volume input seal before proceeding, and limits `Some(Retry::Resend { phase: Phase::Prescan, attempt })` strictly to the single unit whose latest incomplete attempt matches `attempt`.

Continue selects the latest generation. After publication, an explicit rerun from translation inherits scan, analysis and reconciliation. Rerunning from analysis inherits only the scan. A full rerun creates fresh units. Inherited phases enforce `RequestPolicy::ReplayOnly` under the journal lock. Missing or mismatched upstream receipts stop processing. Results and usage stay with their original attempts. Repeated runs never replace an existing project. These rules apply to the dedicated Native journal. Python production remains read-only.

The Python compatibility tests generate synthetic databases in separate temporary directories using the repository virtual environment. No book databases need to be checked in.

## Approved address terms

Leave `ChapterInput.address_preferences` empty by default. This preserves existing fingerprints. With explicit permission to share approved forms of address, call `DirectionEdits::validate_for_translation` before reserving a generation and populate the list from `DirectionEdits::preferences`. Rules are ordered by scene width, latest marker and default. The input seal includes this ordered list. Each translation batch receives only the two terms for a matching dialogue pair and its batch-local segment ID and encoded role IDs. No editorial notes are included. Changed rules require a new translation generation. Local transfer of corrections and voices remains independent of this permission.

## Independent translations

With explicit opt-in, `Pipeline::run_parallel` first analyzes chapters in order to preserve cast updates and freezes each chapter's registry. Up to two independent chapters translate at once on separate journal handles. Requests within a chapter remain sequential. Original-language runs, single chapters and retry decisions use the serial path. Existing incomplete requests force serial recovery. A failed request stops scheduling later pairs. In-flight work can still complete and is checkpointed. The two paths reuse each other's receipts.

## Python Continue checkpoint compatibility

`reader_pipeline::python_checkpoints` provides strictly read-only offline inspection and validation of paid Python checkpoints for Continue (`PythonProject::open_readonly`, `inspect_volume_prescan`, `inspect_chapter_continue`).

1. Open a closed, checkpointed Python project directory with `PythonProject::open_readonly(root)`. It rejects symlinks/reparse points, invalid `.project-runs/catalog.sqlite3` catalogs, and non-empty `-wal`/`-journal` sidecars, then opens the active run's `project.db` with `mode=ro&immutable=1` and `PRAGMA query_only=ON`.
2. Build `PythonProviderConfig::new(base_url, model, mode)` (or `PythonProviderConfig::from_chat_config(&config)`) and call `project.inspect_volume_prescan(volume_id, &provider)` or `project.inspect_chapter_continue(&ContinueRequest { ... })`.
3. Handle the explicit three-way outcome:
   - `ContinueOutcome::Complete(reusable)`: all required Phase-1 and Phase-2 outputs are validated against exact Python SHA-256 hashes (`_digest`), IDs, and span coverage (`0` AI calls needed).
   - `ContinueOutcome::Partial(partial)`: no blocking error or uncertain request exists; validated prefix stages/batches (`phase1`, `translation_batches`) are returned alongside `pending_stages`.
   - `ContinueOutcome::Blocked(blocked)`: Continue MUST NOT proceed or resend requests. Inspect `blocked.reason` (`Uncertain { receipts }`, `Failed`, `Running`, `HashMismatch`, `InvalidCheckpoint`, `DialogueNarratorSpeaker`, `RunMismatch`, `Unsupported`). Uncertain receipts from `work`, `script_chunks`, and `volume_prescans` (including orphan `script_chunks` rows) always block with exact `(chapter_id, kind, version, unit)` keys.

### Offline preview after an interrupted batch

A completed Python translation work item must have a matching result and fingerprint. Completed results must cover the full chapter or consecutive batches starting at the first passage, with matching Unicode offsets. A gap or inconsistent receipt blocks inspection before Native can classify the remaining work as pending.

For a paused multi-batch translation, `PythonProject::preview_translation_tail` takes the expected active run and a sequence of `OfflineTranslationBatch` replies. Each reply must match the Python request fingerprint for that batch. The preview validates IDs, coverage and alignment, applies manual edits and carries the effective text into the next batch. It rejects incomplete or extra responses and blocked chapters. It returns passages in memory. It does not authenticate the origin of supplied replies, make requests, publish a translation or record usage. Studio reports the number of verified batches and the next passage range using one-based passage numbers. Inspection stays offline.

`PythonProject::next_translation_batch` returns only the next batch number, half-open span range, source offsets and request fingerprint after the supplied prefix. A draft, conflicting work, missing prior receipt, changed dependency or wrong active run blocks planning. No later hash is predicted before the preceding translation is known. The synthetic test interrupts a 135-passage Python chapter after 40 passages, then checks batches of 40, 27 and 28 against a separately resumed copy, including protected wording at both batch boundaries.

### Confirmed continuation on a copy

Use `PythonTranslationPlan::prepare` with an expected active run and the exact provider settings. A supported v11/v12 chapter has one source chunk, a nonempty verified translation prefix and a clean missing tail. Keep the closed copy in place. Create a dedicated journal once outside all Python projects and retain its binding. Preview it without a key. For each approval, compare the latest preview against the displayed chapter, batch, fingerprint and retry attempt. Pass the matching consent to `resume_one`. It sends at most one request. Manual wording participates in subsequent context and survives in the output. A validated result can be exported with `text()`. Changes to the database, path or provider invalidate this continuation. Never start a fresh journal to clear an unresolved request.

Use `initial_progress()` when the Native journal does not yet exist. One matching pending translation draft immediately after the paid prefix can be rechecked locally. Both Python rows must be pending and agree with the calculated batch fingerprint. The saved response must pass the same coverage, ID, content and alignment checks as a new response. The parser can repair local comma errors in a nested JSON string. A rejected or exhausted attempt, another pending group, or an uncertain request blocks this path. `first_missing()` describes the first missing Python receipt. Display the next group returned by the preview for approval. A final valid draft can finish the chapter without opening a connection or creating a request journal.

Studio can also publish verified text in a managed Native copy through `Book::fill_translation`. Storage checks the active run, edition, database revision, Unicode offsets, source and all previously translated rows before writing. It saves a backup, preserves the Python work history and records its own receipt. The pipeline still opens Python projects read-only. Review the continuation log in Native request history before considering any resend.

### Unsupported operations

- LLM-assisted repair of Python `_repair_candidate` drafts.
- Writing, repairing, or migrating `project.db`, `catalog.sqlite3`, `token-usage.db`, or `library.db`.
- Legacy project schemas `v1`–`v10` (upgrade with Python or `reader-recovery` first) or schemas `> v12`.
- Recovering uncheckpointed `-wal` or hot `-journal` sidecars.
- Forced reruns or staged checkpoints (`force=True`, `staged=True`, `rerun_progress`, non-`continue` `studio.production.*`).
- Post-translation voice selection (`work(kind='voice')`), address proposal, speaker repair, and TTS audio synthesis.
