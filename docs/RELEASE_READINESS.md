# StoryAudiobook 0.1.1 release assessment

> **Historical audit snapshot (`0.1.1` / commits `c4e9325`–`9fc1234`):** This report preserves the original release readiness assessment for the `0.1.1` candidate prior to the subsequent React/FastAPI source layout reorganization (`frontend/src/`, `src/story_audiobook/web/{app.py,middleware.py,routers/,static/}`). Source references such as `app.js` below reflect the audited baseline.

**BLOCKED at 9.7/10.** Seventeen of the 18 criteria passed. The remaining mandatory gate requires two existing data-protection tests to create real file and directory symlinks on Windows. On Windows 11 Pro x64 build 26300.9974 with 64-bit Python 3.12.10, both link operations returned `WinError 1314` and both tests skipped. Independent verification found no accessible, approved Windows guest or runner with that permission. The repository lists zero registered Actions runners and zero workflows. Closing this gate requires **2 passed, 0 skipped** on such a Windows runner, with its Windows build and Python version recorded. [Native rerun](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-native-links.log) · [Issue #6](https://github.com/genrang123/Noveloud/issues/6)

**Local release artifacts**

| StoryAudiobook 0.1.1 | Bytes | SHA-256 |
|---|---:|---|
| [Wheel](../dist/story_audiobook-0.1.1-py3-none-any.whl) | 1,154,384 | `5c2a2699e6d92fe43a2c49a3638fc0a3b22f4659c07959d0cf68f3fb63f1ab92` |
| [Source distribution](../dist/story_audiobook-0.1.1.tar.gz) | 1,915,855 | `13b5449d3361ee30f8682bf512f6870117a4dfdcb6fce115f570eb05d060e68a` |

An independent comparison matched all 102 installed application files to the checkout and wheel. The source distribution contains all 207 frozen inputs and eight generated metadata files. Rebuilding it reproduced the wheel byte for byte. The extracted archive collected all 1,319 tests and passed both packaging checks that depend on the bundled fixtures. The changes and artifacts are local. Public distribution also awaits the owner's first-party licensing decision. [File comparison](C:/Users/sondo/AppData/Local/Temp/story-ship-qa-ZDLYcLEC/source-correspondence.json) · [Source rebuild](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-sdist.log) · [Archive fixture checks](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-source-fixtures.log) · [Issue #5](https://github.com/genrang123/Noveloud/issues/5)

| Category | Baseline passed weight | Final passed weight | Applicable weight |
|---|---:|---:|---:|
| Functional correctness and journeys | 11 | 30 | 30 |
| Reliability, data integrity and recovery | 0 | 20 | 20 |
| Build, packaging, upgrades and operations | 6 | 15 | 15 |
| Security, authorization and secrets | 15 | 15 | 15 |
| UI, accessibility and localization | 0 | 10 | 10 |
| Performance, resources and maintainability | 0 | 7 | 10 |
| **Total** | **32** | **97** | **100** |

P3 retains its three points in the denominator and earns zero until the native run passes. Both unchanged tests passed on a Linux filesystem under WSL. The separate Windows NTFS junction checks passed. The score is `10 × 97 / 100 = 9.7`.

| Mandatory release gate | Result | Evidence |
|---|---|---|
| Clean Windows install and start | PASS | B1, three launcher checks on each of Python 3.11–3.14 and five live resources per install |
| Import, consent, production and audible merged download | PASS | F1–F3, two Chrome runs on the installed wheel with VieNeu and FFmpeg |
| Upgrade, project ownership and current audio | PASS | B2, F3, R1 and R2, including schema 11 migration, scoped reset and legacy whole-book playback |
| Restart and recovery without duplicate AI sends | PASS | R2 and R3, including uncertain responses, one-use retry and reloading a finished book |
| Local HTTP controls, AI authorization, credentials and PDF dependency | PASS | S1–S3 and B3, including native credential roundtrip and minimum parser version |
| Repository browser and HTTP checks | PASS | 122 passed, 0 skipped, 46 JavaScript syntax checks |
| Full regression and static checks | UNVERIFIED | All static checks passed. Two Windows symlink tests skipped. |

## Final verification

| Criterion | Result | Evidence on the integrated candidate |
|---|---|---|
| F1 | PASS | Fresh Chromium EPUB import and reopen. The installed console accepted a text PDF with HTTP 201, reopened it, and returned a controlled 400 for a damaged PDF. Import left the job inactive and consent ungranted. |
| F2 | PASS | Real Chromium imported an English book, cancelled consent with zero provider requests, confirmed, completed all five production phases, played both files and downloaded the final attachment. A local deterministic chat provider handled prescan, segmentation, translation and voice assignment. VieNeu CPU and FFmpeg produced 2.52 s of mono 24 kHz MP3. Both cues had nonzero audio. An independent run on the same wheel downloaded and decoded a 2.62 s MP3, then reopened the book without another provider call. |
| F3 | PASS | Scoped chapter and merged downloads, byte ranges, actual browser attachments, playback and cues matched their files. Switching runs or restoring a different MP3 with the same size and timestamp rejected old URLs. Digest-aware checks cover new outputs and read-only legacy media. |
| F4 | PASS | Browser cast/lock and single/batch OmniVoice management passed. The engine-change, used emotion replacement, rename, lock-only and cross-volume cases verified both selective regeneration and cache reuse. |
| R1 | PASS | Verified rollback, concurrent settings writes, staged source publication, identical-byte independent file preservation, scoped reset and inactive-run ownership. An independent two-tab browser test rejected stale writes and preserved the model and credentials through a refresh. |
| R2 | PASS | Pause/cancel, worker-tree shutdown, failed audio repair, legacy restart and interrupted append passed. On installed Windows Python 3.11.18, deletion completed, the sibling opened in 45 ms from the repository working directory, and restart cleared a separate pending deletion while preserving the sibling. A real file held before detach returned 409. Holding it immediately after detach returned 202. Reopening the finished book preserved SQLite receipts and the provider request count. |
| R3 | PASS | A truncated response remained uncertain across a fresh process. Ordinary retry sent zero additional requests. The server rejected replay of a consumed retry token even when the client omitted the optional revision. Four concurrent accounting processes retained all 28 distinct requests. |
| B1 | PASS | Clean x64 Windows installs on Python 3.11.18, 3.12.10, 3.13.5 and 3.14.9 passed `pip check`, all three CLI help checks and five live endpoint checks each. The wheel includes 47 local assets. All 107 hashed `RECORD` entries verified. |
| B2 | PASS | Conventional pip upgrade from the preceding 0.1.0 GUI wheel installed the 0.1.1 console launcher. Data created with the actual preceding desktop source opened without a main-database change. A write migrated v11 to v12 and preserved the translation, voice and SQLite integrity. |
| B3 | PASS | Updated package metadata and instructions. Verified the new pypdf dependency floor and bundled font and Sakuga notices. Real clean Windows CPU installations exercised VieNeu, Kokoro and OmniVoice. Repaired runtime detection, cold imports, device reporting and incomplete model status. On default startup, an empty model path now leads to setup guidance or a complete alternate engine. An explicit engine selection keeps its own setup guidance. |
| S1 | PASS | Existing defensive HTTP tests covered localhost binding, Host/Origin, CSRF, CSP, bounded uploads, file access and junctions. The separate platform-specific completeness requirement is recorded under P3. |
| S2 | PASS | The installed browser disclosed the endpoint and scope before sending, cancelling sent zero requests and reload made no new calls. Cross-run and stale-endpoint checks rejected stale edits or grants. |
| S3 | PASS | Native Credential Manager roundtrip on a unique disposable target, endpoint scoping and redaction passed. The separate web acceptance fixture fails on any attempted native-vault access. |
| U1 | PASS | Verified desktop, 960 px, 390 px and 320 px layouts, merged download by keyboard, mobile drawer focus containment/restoration, and named API-key and bundle-folder fields in Vietnamese and English. |
| U2 | PASS | Language persistence, reduced-motion seek, notifications and the existing Sakuga visual/CSP gates passed. The installed primary run recorded zero page, console, HTTP or off-origin errors across 124 browser requests. |
| P1 | PASS | The 320,000-character reader fixture stayed paginated. The 260-span browser fixture maintained at most 150 mounted cards and six cached pages without blank scrolling. Repeated validation of a 400-chapter receipt dropped from 400 full fingerprint scans to one. With an unset model, both installed Python 3.11 and the independent 3.12 check opened zero unrelated files and loaded project detail in 85 ms and 68 ms. The previous wheel made 240 open calls against the 120-file fixture. From the repository directory it exceeded 45 s. |
| P2 | PASS | Eight distinct 72–75-character Vietnamese lines produced eight different, audible 24 kHz WAVs in one real OmniVoice CPU batch. The same workload had exceeded 300 s twice at baseline. Real FFmpeg decoded the 16-hour file's duration and 256 nonzero waveform bins in 0.139 s through the installed wheel. Timeout and cancellation cleanup and silent-take rejection passed. |
| P3 | UNVERIFIED | Full Windows suite had two privilege skips. Ruff, strict Pyright, mypy, whitespace checks and the required browser/HTTP suite passed. The outstanding coverage has a tracked owner request. |

The frozen Windows suite collected **1,319 tests**, with **1,317 passed, zero failed, two skipped** and three setuptools deprecation warnings. The separate `scripts/test-web-e2e.ps1 -IncludeHttpRegression` run passed **122 tests**, with zero failures, zero skips, 46 JavaScript syntax checks and one setuptools deprecation warning. These suites overlap. A third run imported the installed wheel and passed all 12 selected regressions for default project startup, AI retry, source recovery, media ownership, cleanup, CPU speech and long waveforms. [Full Windows results](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-tested-full.xml) · [Browser and HTTP log](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-serial-e2e.log) · [Installed-wheel regression log](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-serial-installed-regressions.log)

An initial startup regression used an incorrect project-detail field. After correction, it passed on both the checkout and installed wheel. During overlapping suite runs, Chrome reported `ERR_NO_BUFFER_SPACE` while fetching CSS and a test worker exceeded its 0.35 s startup deadline. The separate browser and installed-wheel runs passed with the same cases and deadlines. [Concurrent browser run](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-tested-e2e.log) · [Concurrent worker run](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-installed-regressions.log)

`ruff check src tests`, `mypy src` (55 source files), strict `pyright src` and `git diff --check` all passed. The two permission-limited tests passed unchanged under WSL in 2.01 s. [Linux result](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/final-wsl-links.log)

Both native test modules match Git commit `9fc1234` and the copies in the final source archive. Run the following from the candidate checkout on an approved Windows x64 runner with permission to create both link types. Record its Windows build, Python version and both test outcomes. [Issue #6](https://github.com/genrang123/Noveloud/issues/6)

```powershell
python -m pytest -q -rs `
  tests/test_project_runs.py::test_catalog_symlink_is_rejected `
  tests/test_series_store.py::test_unsafe_source_or_linked_audio_directory_aborts_without_deleting
```

The release suite used Windows 11 Pro x64, headless Chrome 158, Node 22.23.4, SQLite and FFmpeg 8.0. Provider behavior was simulated locally to exercise the production chat client and avoid paid requests. Human translation and pronunciation review, screen-reader speech, physical mobile devices, Figma parity and a real redirected OneDrive library were outside the observed cases. The automated Studio target is Vietnamese. The documented provider contract still requires the configured completion budget and capacity for the full-volume prescan.

[Installed browser journey](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-journey/report.json) · [Independent repeat](C:/Users/sondo/AppData/Local/Temp/story-ship-qa-ZDLYcLEC/journey/report.json) · [Downloaded MP3](<C:/Users/sondo/AppData/Local/Temp/story-ship-qa-ZDLYcLEC/journey/browser-downloads/Garden at Dawn-toan-bo.mp3>) · [Clean install matrix](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-matrix.log) · [Upgrade](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-installed.log) · [Legacy migration](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-old-book.log) · [Python 3.11 deletion and recovery](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-311-delete.json) · [Default startup](C:/Users/sondo/AppData/Local/Temp/story-ship-qa-ZDLYcLEC/bootstrap.stdout.json) · [Long audio measurements](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-long-waveform.json)

## Candidate and decision rule

The Windows x64 localhost Web Studio is the shipping application. Setuptools builds the Python distribution. `python -m story_audiobook`, `python -m story_audiobook.web` and `story-audiobook` launch the same HTTP server. SQLite stores the library, a configured OpenAI-compatible endpoint handles text, and separate local speech interpreters and FFmpeg produce MP3 files. The old Qt executable and the static component demo have no separate release target. There is no production deployment workflow in this candidate.

The audit started with staged Web Studio files on `c4e9325`. During evidence collection those files became commit `9fc1234` on `main`. The source, test and packaging inputs for the baseline were copied to an isolated directory before implementation. The release decision applies to the integrated working files described below.

Each criterion earns its full weight on PASS and zero on FAIL or UNVERIFIED. The denominator is 100. All six categories apply. READY requires 95 points, all gates, and independent verification of the integrated wheel. The following criteria and weights were fixed before implementation. A real browser, production code, isolated Windows library, deterministic OpenAI-compatible test server, real local speech model and real FFmpeg are valid evidence for the integrated production journey. Human translation or narration quality is a separate observation.

| ID | Weight | Journey and acceptance check |
|---|---:|---|
| F1 | 6 | On first use a reader can configure the app, import EPUB and text PDF locally, add/select a volume and reopen the imported project. Invalid input yields an actionable error. |
| F2 | 12 | An installed launcher serves a browser that can take a new synthetic book through production analysis, translation, cast assignment, synthesis and merge. An explicit first-send consent precedes requests. The exported MP3 decodes and contains speech. |
| F3 | 7 | Reader, chapter playback, seeking, cue/waveform, download and selected-volume or whole-book export use the current text, voice recipe and output scope, including after rerun. |
| F4 | 5 | Manual assignment, supported local catalogs and OmniVoice single/batch preset creation, edits, preview, in-use protection and returning character voice continuity work. |
| R1 | 7 | Library and run selection, volume edits, reset/delete and concurrent read/write operations preserve other user data. Older library data opens intact and a writer cannot corrupt a locked project. |
| R2 | 6 | Long work can be paused/cancelled and resumed or restarted after reopening. Partial failures release resources, retain completed work and cannot present stale results as current. |
| R3 | 7 | Interrupted AI work and completed receipts survive a restart. Uncertain sends require an explicit, scope-bound, one-use retry and never replay silently. |
| B1 | 6 | Clean Windows wheel install serves its assets and all three launchers work outside the checkout. Check the minimum supported Python and recommended versions. |
| B2 | 5 | A supported previous installation/library upgrades on Windows, retains settings and user content, and opens/continues in the integrated app. |
| B3 | 4 | Shipped instructions, prerequisites, installer states, package contents and notices describe the actual release. A user can select/install or detect the supported speech backends and diagnose failures. |
| S1 | 6 | Existing defensive regressions verify loopback-only binding, host/origin, CSRF and bounded input/file access. Static review finds no unresolved serious local trust failure. |
| S2 | 6 | AI consent matches current project, endpoint and action scope. A change or stale approval cannot send text to an unapproved destination. |
| S3 | 3 | Windows Credential Manager keys are scoped by endpoint. Defaults, library files, logs, browser responses and routine support output keep credentials private. |
| U1 | 5 | Library, Studio, settings and player remain operable at supported desktop, tablet and mobile widths with keyboard and accessible control names. |
| U2 | 5 | Language switching, notifications, reduced motion and the existing visual, CSP and browser-error gates pass on the supported browser. |
| P1 | 4 | Large-book handling, reader pagination, prompt and worker bounds are checked on a repeatable workload. The UI and server keep work and memory bounded on supported inputs. |
| P2 | 3 | Local speech/FFmpeg workers synthesize and merge playable output and clean up on completion or cancellation. Reusable caches avoid unnecessary work. |
| P3 | 3 | The full existing regression suite and documented lint/type checks pass. For apparent dead code, check imports, HTTP dispatch, static assets and interpreter entry points first. |

Mandatory gates established before fixes are installation/start on Windows, the installed browser-to-audible-MP3 journey, project and upgrade integrity, recovery without duplicate paid requests, local HTTP and AI authorization/credential isolation, and the repository browser and regression gates. A confirmed critical data-loss, authorization, start-up or journey failure blocks release regardless of the total.

## Shipping paths and maintenance audit

| Path | Components exercised | Evidence required |
|---|---|---|
| First use, import and reopen | Wheel launcher → local HTTP → EPUB/PDF importer → project/run SQLite → library and reader | Invalid upload gives guidance, valid book remains after refresh, no AI call before consent. |
| Generate a new audiobook | Studio → run planner → OpenAI-compatible chat client → segmentation, translation and casting → separate speech interpreter → FFmpeg → exporter | Five phases complete, translated cards and timed cues agree with the captured chapter, and a browser click downloads a playable merged MP3. |
| Playback, versions and previous desktop libraries | Project/run catalog → current audio resolver → stream and timeline → player, download and whole-book fallback | Preserve the selected run/volume, reject stale generation URLs, keep old recordings playable, and migrate on the first explicit write. |
| Recover after refusal, pause, process exit or retry | Browser consent and retry → persisted work receipts → job controller → workers → SQLite/file recovery | A cancelled or interrupted job leaves usable work intact. An uncertain send needs a matching approval and a consumed token cannot send again. |
| Configure voices and maintain the library | Settings, Credential Manager, local model installer, OmniVoice presets, scoped cleanup | Check offline previews, installation/repair, edit and delete protection, safe reset/rollback and independent library configuration. |

The baseline source graph contained 3,146 nodes and 11,183 relationships. The central areas were the SQLite `Project` class, the browser's `app.js`, and the web service. The audit traced static-file allowlists, HTTP dispatch, the console alias and the separately launched `tts_worker.py`. Historical run helpers still participate in data compatibility. The release work preserves them. Splitting the large UI/controller files into smaller modules remains maintenance work outside these fixes.

## Baseline before implementation

| ID | Baseline | Evidence available for `9fc1234` |
|---|---|---|
| F1 | PASS | Isolated import, invalid inputs, selection and F5 tests. The browser/HTTP release script passed 97 tests. |
| F2 | UNVERIFIED | The shipped E2E substitutes all five phase implementations. A separate installed-wheel run with real synthesis was in progress at the implementation cutoff. |
| F3 | FAIL | A translated chapter can scroll into blank spacer content. The reader checks distance to the end of the entire book window before fetching the next rendered page. |
| F4 | PASS | Core casting/continuity, preset CRUD, in-use protection, batch import, browser and audio preview regressions passed. |
| R1 | FAIL | A simulated disk replacement failure leaves an uncommitted settings value in memory. The next unrelated save persists the rejected change. |
| R2 | UNVERIFIED | Pause/cancel and failure regressions passed. Crash, restart and export-freshness audit was still open. |
| R3 | UNVERIFIED | Existing uncertain-request and receipt regressions passed. An independent reviewer was checking the actual restart and retry boundaries. |
| B1 | PASS | Clean x64 Windows installs using Python 3.11.18, 3.12.10, 3.13.5 and 3.14.9 passed pip checks, three CLI help checks and five live HTTP requests per interpreter. All 47 local assets were in the wheel. |
| B2 | PASS | Previous desktop code from `c4e9325` created a real schema 11 library. An installed wheel read it without altering the database, then migrated to 12 on a write. Translation, voice and SQLite integrity survived. |
| B3 | FAIL | The startup banner and advanced guide advertise retired modes. The product scope incorrectly lists project rename as unavailable. |
| S1 | PASS | Existing loopback, CSRF, host/origin, path, upload limit and junction regressions passed. |
| S2 | PASS | Endpoint consent, frozen scope, model change and zero-send negative tests in the web and chat suites passed. |
| S3 | PASS | Native Windows Credential Manager round trip on a disposable account and privacy/diagnostic regressions passed. |
| U1 | FAIL | The installed app's Chromium accessibility tree exposes the API-key field as an unnamed textbox. |
| U2 | PASS | The required PowerShell browser script passed all 97 tests with zero skips, including localization, reduced motion and visual comparisons. |
| P1 | FAIL | A repeatable 320,000-character, 10,000-span fixture returned 100 cards in 0.24–0.26 s using 15.3 MiB of traced Python allocations per page. The browser rendered a blank region before loading subsequent pages. |
| P2 | UNVERIFIED | Worker and FFmpeg tests passed. Real-engine, cancellation and installer checks were still running. |
| P3 | FAIL | Python suite excluding the separately exercised browser modules passed 1,136 tests, with two Windows symlink-privilege skips. Ruff and strict Pyright passed. Mypy reported 11 errors in five files. |

The 18 criteria in the first evidence cutoff earned **42/100 points (4.2/10)**. The initial progress update omitted six passing points in its arithmetic. The counts below use the recorded weights.

### Completed baseline audit

Two PASS results changed on additional pre-fix evidence. B2 failed when ordinary pip upgrade retained the desktop executable, although library migration itself passed. U2 failed when playback animated a 3,076 px scroll under reduced motion. F2 failed because the installed browser did not expose final export. R2 failed on restart after deletion on Python 3.11 and on ordinary repair of an empty indexed chapter. R3 failed when retry sent a second identical Analyze after a truncated HTTP response. P2 failed on a waveform read that exceeded a 0.2 s timeout by three seconds and on acceptance of silent synthesized speech. The other initial statuses stand. The completed pre-fix baseline earned **32/100 points (3.2/10)**.

| Category | Baseline passed / applicable | Baseline criteria |
|---|---:|---|
| Functional correctness | 11 / 30 | F1 PASS, F2 FAIL, F3 FAIL, F4 PASS |
| Reliability and data | 0 / 20 | R1 FAIL, R2 FAIL, R3 FAIL |
| Build and operations | 6 / 15 | B1 PASS, B2 FAIL, B3 FAIL |
| Security | 15 / 15 | S1 PASS, S2 PASS, S3 PASS. The vulnerable version admissible under the dependency range is a separate mandatory packaging finding (RC-06). |
| UI and accessibility | 0 / 10 | U1 FAIL, U2 FAIL |
| Performance and maintainability | 0 / 10 | P1 FAIL, P2 FAIL, P3 FAIL |

## Shared work queue

| ID | Priority and owner | Dependency and closure criterion |
|---|---|---|
| RC-01 | P1, settings persistence | Independent of UI. A failed JSON replacement preserves the last committed in-memory and on-disk state across all mutation paths and subsequent writes. |
| RC-02 | P1, reader UI | Keep the existing reader API and revisions. Users can scroll through long chapters in both directions, jump to cues, see the correct card and stay within the existing mounted-page limit. |
| RC-03 | P2, settings accessibility | The native key input receives its field name in both languages without duplicating the visible label. |
| RC-04 | P2, release operations | Current product documentation and startup text agree with implemented routes, and documented installation and upgrade commands target the current package. |
| RC-05 | P2, static checks | All documented type and lint commands pass with their original strictness. Coordinate ownership of files shared with runtime fixes. |
| RC-06 | P1, package operations | The wheel requires a PDF parser with all fixes listed for the tested version. A pre-existing older dependency upgrades through normal pip resolution. |
| RC-07 | P2, reader UI | With reduced motion enabled, seeking brings the active cue into view immediately. Turning auto-scroll off preserves position. |
| RC-08 | P0, export UI | The browser offers the current merged download and a labeled whole-book play/download for legacy libraries from either selected volume. Exercise actual controls and attachment bytes. Depends on RC-11 for pinned fallback URLs. |
| RC-09 | P2, drawer UI | At 390 and 960 px, drawer focus enters the visible panel, cycles there and returns to the opener on Escape. |
| RC-10 | P1, pipeline and audio | Normal Continue and single-phase runs render the current engine/emotion recipe, repair changed or empty chapter files, and retain valid unaffected chapters. Covers existing issue #2. |
| RC-11 | P1, media service | Opening an old run/revision URL serves its original generation or rejects it. Applies equally to ranged streams, attachments and timelines. |
| RC-12 | P0, volume storage | A scoped reset revokes stale playback and removes verified generated files. Manually replaced and unreceipted merged files survive reset and rollback. |
| RC-13 | P0, chat and receipts | Interrupted response bodies and legacy uncertain prescan receipts require explicit retry. Normal Continue after restart makes no second send. |
| RC-14 | P1, usage ledger | Simultaneous first-use accounting creates one schema and retains both successful call records. |
| RC-15 | P1, project storage | Interrupted volume publication can be retried, new versions validate their copied source, and shared glossary edits invalidate affected inactive results safely. |
| RC-16 | P0, web service | Python 3.11 delete/restart works. Append, settings, detail and recovered job state bind to the intended run and durable SQLite transaction. |
| RC-17 | P2, test infrastructure | The HTTP acceptance suite intercepts every real credential-store adapter call. The separate native Windows roundtrip uses a unique disposable target. |
| RC-18 | P0, legacy workflows | Restart preserves inactive edits and receipts. Legacy import preserves assets and versions or rejects the operation before the original can disappear from discovery. |
| RC-19 | P1, speech runtime | Fresh OmniVoice setup can load a compatible runtime. Incomplete settings avoid scanning the working directory. Unusable synthesized audio and timed-out waveform workers cannot become successful output. |
| RC-20 | P1, speech worker and player | An eight-line OmniVoice CPU batch completes within a bounded budget and remains cancellable. Sixteen-hour merged output exposes usable duration and seek information even if full waveform decoding exceeds its budget. |

The previous desktop package, dependency and launching behavior were reproduced from the saved `c4e9325` inputs. An initial `0.1.1` wheel subsequently passed all three CLI help checks, `pip check` and five HTTP resource checks on each of Windows Python 3.11.18, 3.12.10, 3.13.5 and 3.14.9. Final artifact certification requires the same checks after all integrations.

Two tests skipped on the unprivileged Windows account passed unchanged on a separate Linux filesystem under WSL using Python 3.12.16. The real Windows junction tests also ran. The exact Windows symlink cases require a capable Windows runner. [Windows verification request](https://github.com/genrang123/Noveloud/issues/6)

The first integrated checkpoint moved from **3.2 to 3.7/10**. B2 earned five points for an actual desktop-to-web pip upgrade and successful migration. RC-01, RC-04/06, the initial typing fixes and cross-run media pinning passed their focused checks. The combined regression run reported **1,227 passed, three failed and two skipped** while edits were being integrated. All three failing cases passed on targeted rerun. The primary installed result, ownership race protection and the complete suite on stable files remained open, so they earned no new points at this checkpoint. The next action was to verify generated-byte ownership before publication and rerun all gates on the same wheel.

The second checkpoint moved from **3.7 to 7.0/10**. The installed `0.1.1` browser journey completed twice using a local HTTP AI fixture, production VieNeu and real FFmpeg. The user clicked the merged download and Chrome played both files. F2, R3, U1, U2 and P1 earned 33 points. In the recovery replay the provider still had three requests after reuse of a consumed retry token. The enhanced web/HTTP suite passed 116 cases with zero skips. Reusing a cached 400-chapter merge fell from 2,004 to 10 SQL statements on the same fixture (0.599 s to 0.020 s on this host). The next actions were verifying restored per-chapter files with identical timestamps and exercising the exact final wheel.

The final checkpoint moved from **7.0 to 9.7/10**. Direct reruns and independent production probes closed the local acceptance criteria RC-01 through RC-20. F3, R1, R2, B3 and P2 added 27 points after chapter/archive generation isolation, recovery from interrupted writes, ordinary regeneration, cold OmniVoice CPU install and long-form rendering were verified. P3 is the only open weighted criterion. The exact Windows symlink rerun in #6 is the highest-impact remaining action. A subsequent startup probe on the earlier wheel (`636fc57d…`) found an unset model could be interpreted as the working directory in the default project-detail path. The replacement wheel (`5c2a2699…`) fixes that path. All 207 frozen source, test and packaging inputs matched at the end of verification. [Earlier-wheel probe](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/before-default-model.log) · [Input digests](C:/Users/sondo/AppData/Local/Temp/story-release-hrnuokb5/ship-tested-inputs.json)

Historical issues #1, #3 and #4 were exercised against the current application. Their original playback, lock-only and scoped-reset failures did not reproduce. Issue #2 reproduced before the fixes and passed its HTTP engine and emotion-change regressions in the local candidate. The public tracker remains open pending integration of the local source. [#1](https://github.com/genrang123/Noveloud/issues/1) · [#2](https://github.com/genrang123/Noveloud/issues/2) · [#3](https://github.com/genrang123/Noveloud/issues/3) · [#4](https://github.com/genrang123/Noveloud/issues/4)

Third-party notices ship with the new wheel. An owner decision on first-party redistribution terms is recorded separately for public publication. [Distribution decision](https://github.com/genrang123/Noveloud/issues/5)

Mandatory-gate additions from reproduced failures are visible current export and legacy merged-only listening (RC-08), generation-pinned media (RC-11), and preservation of unreceipted or user-replaced output on scoped reset (RC-12). RC-10 is part of the current-output gate. The supported PDF dependency minimum in RC-06 is part of the defensive packaging gate. None of these additions changes the weights. Additional baseline probes made ordinary pip upgrade, Python 3.11 post-delete restart, interrupted paid responses, and preservation of inactive work explicit mandatory gates. The previous desktop and incoming web package both identified as 0.1.0, and ordinary pip upgrade kept the GUI launcher. The candidate uses the next patch version, 0.1.1, to distinguish those releases.

