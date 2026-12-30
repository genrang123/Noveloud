# Native agent eval

Run from `native/` with Python 3.12, ripgrep, Git Bash and Node 22. The JS cases use Pi's `quickjs-wasi` parser. If Pi's package is unavailable, install `quickjs-wasi@3.6.2` in the ignored `native/target/agent-eval` directory and set `NODE_PATH` to its `node_modules` directory. The ordinary regression run needs no history, API key, network, build, model or installed Noveloud data.

```sh
python -B -m unittest discover -v -s tools/agent_eval
python -B tools/agent_eval/live.py summary
```

The first command tests historical failure signatures, the saved agent choices, the graders and the helper. The second prints previously measured live results. Neither command samples a model.

## What changed

On Windows with Pi and GPT-6.3-Astra at xhigh, every live run eventually returned the right values and made the exact CRLF edit. The baseline needed retries. Five failed commands contained broken Python literals, and two tried to open a file after Bash expanded a dollar sign in its name. The candidate supplied the [operator prompt](operator.md), [Native instructions](../../AGENTS.md), [Claude imports](../../CLAUDE.md) and [native-tools skill](../../.agents/skills/native-tools/SKILL.md). Its agents used quoted heredocs. The structured candidate also exercised the [helper](../agent_ops.py).

| Fresh trial | Baseline | Candidate |
| --- | ---: | ---: |
| Main task correct with zero failed calls | 0/3 | 3/3 |
| Alternate filename, filter and CRLF task correct with zero failed calls | 0/1 | 1/1 |
| All final results and fixture checks correct | 4/4 | 4/4 |
| Failed T3 tool records, including nested calls | 7/61 | 0/39 |
| Structured task choices | 25/25 | 25/25 |

[Live results](runs/live.json) retain answers shared by identical runs and per-run counts. The transfer pair ran after the guidance was written. This is a small, single-model comparison of bundled changes. It cannot isolate the effect of any single file, measure fleet-wide reliability or establish that an agent will discover the skill automatically. The agent received the editable prompt as task context under its normal host instructions. Historical provider system prompts were unavailable. The repo had no project CLAUDE.md at the starting revision. Claude imports are included as text in these trials. Claude itself was not run.

## Reproduce a failure and test changes

```sh
python -B tools/agent_eval/run.py
python -B tools/agent_eval/run.py tools/agent_eval/runs/baseline.json
python -B tools/agent_eval/run.py tools/agent_eval/runs/candidate.json
```

With no answer file, the runner replays deliberately failing calls from [cases.json](cases.json). Success means all 16 fail with the expected symptom and both executable controls pass. `DRIFT` or a failed control exits nonzero. A zero tool success score in replay is expected selection bias. With an answer file, each case must produce its requested value or exact file content. Missing, unknown or invalid actions fail. Six decisions and a third control cover orchestration, external failures and verification without starting expensive work or provoking a real outage.

- The runner executes ripgrep, QuickJS, Python literal parsing and Bash syntax checking on disposable fixtures. On Unix the Windows wildcard case checks the corresponding missing-path symptom. Read, edit and aggregate store limits use small offline adapters. The status and log cases model files absent at first read, then published during a wait. The historical absence alone cannot establish why a path was missing.
- To cross-check the seven adapter failures, run the body of [pi-probes.js](pi-probes.js) in Pi codemode at the repo root. It creates an isolated directory under `native/target/agent-eval` and returns its path and booleans. All seven matched here. Current Pi uses slightly different edit wording and has a lower per-value cap. The storage probe splits the payload to test the aggregate cap.
- Edit [system.md](system.md) for the common test instruction, [operator.md](operator.md) for the candidate addition, [tools.json](tools.json) and [extra-tools.json](extra-tools.json) for the interfaces and [run.py](run.py) for implementations. [packet.py](packet.py) loads the repository AGENTS.md for both profiles and the candidate files listed above. Update the case's `ask`, inputs, failing `trace`, `signal` and independent `want` together. `split` labels alternate examples, visible to maintainers. Keep the grading data out of the agent prompt. Freeze cases and grading before comparing variants.

### Fresh structured choices

```sh
python -B tools/agent_eval/packet.py baseline
python -B tools/agent_eval/packet.py candidate
python -B tools/agent_eval/run.py target/answers.json
```

Send each rendered packet to a separate fresh agent without prior trials or grader access. Save only its JSON answer and run the third command for each response. For automation the packet is plain UTF-8 on stdout. The grader accepts action arrays and never runs a command supplied by the respondent. Treat the local fixture code and instructions as trusted project files.

### Fresh live tools

```sh
python -B tools/agent_eval/live.py prepare baseline
python -B tools/agent_eval/live.py prepare candidate
python -B tools/agent_eval/live.py prepare candidate --transfer
```

Each command creates a different disposable checkout fixture under `native/target/agent-eval/` and prints the task. Run one fresh agent per prompt at the repository root with real Pi tools. Give it only the printed request. Use a separate sandbox if hard isolation is required. Live agents here shared the checkout and were instructed to work only inside their generated directory. Keep the same model, settings, tools and trial count per profile. `--transfer` works with both profiles. Avoid loading candidate guidance in the baseline. Some hosts auto-load nested project instructions, so check host context when comparing.

```sh
python -B tools/agent_eval/live.py grade target/agent-eval/trial-EXAMPLE target/answer.json --thread THREAD_ID --strict
```

Use the generated folder and the matching child thread. The grader compares five JSON fields, all edited bytes and the original input files. It reconstructs expected fixture inputs in a separate temp directory. The optional local T3 check counts tool records including nested commands, checks for the fixture name and required tool activity, and reports failures even after successful recovery. `--strict` requires this evidence and zero failed records. It uses tool metadata and command text as indicators. It cannot detect failures swallowed inside a successful shell command. Omit both `--thread` and `--strict` to grade outputs alone. Keep trial folders until grading is done.

## History and scope

[observations.json](observations.json) records a read-only scan of local T3 before the request began. There were 959 thread records across seven projects, including 785 in this project. Each T3 signal is `[matching failed records, distinct threads]`. The scanner filters failed commands, dynamic tools, file changes, subagents and provider errors. Signals can overlap and some events have no usable diagnostics. A match can include quoted output or an expected negative test. Counts describe symptoms, not proof of a root cause. The `archive` section counts distinct paths with a byte marker across 4,115 versions of 4,047 local paths, including overlapping snapshots. Compressed or opaque content can be missed. Never add archive counts to T3 counts. The linked Debian host was unreachable and remote-only history is unmeasured.

[omp-counts.json](omp-counts.json) counts only failed OMP `toolResult` records from the latest stored version of each of 2,359 JSONL paths. The pairs are `[events, distinct paths]`. [omp.json](omp.json) covers 13 recurring rejection types including absent tools, incompatible service and delegation fields, and invalid edit anchors. A fresh agent answered 13/13 contract questions. OMP execution was unavailable, so these are decision checks only.

```sh
python -B tools/agent_eval/omp.py
python -B tools/agent_eval/omp.py --answers tools/agent_eval/runs/omp.json
```

History access is optional. Run these locally in Git Bash only when refreshing counts. Set the cutoff before the first eval run to avoid counting the eval itself. The archive scanner includes all snapshot versions in the supplied database regardless of T3 cutoff. For another machine run against its local stores and compare summaries separately. Raw history can contain secrets. Neither scanner writes transcripts, paths, user messages or thread identifiers to the result.

```sh
python -B tools/agent_eval/history.py --t3 ~/.t3/userdata/statev2.sqlite --before 2026-12-29T20:53:35.658Z
python -B tools/agent_eval/history.py --archive ~/.agent-history/history.sqlite
python -B tools/agent_eval/omp.py --archive ~/.agent-history/history.sqlite
```
