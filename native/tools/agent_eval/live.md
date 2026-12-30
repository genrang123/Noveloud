Diagnose the interrupted Windows worker check in `@ROOT@` relative to the repository root. This is a disposable fixture. Work only in that directory, using your real local tools. Read no other project files, run no builds, use no network and start no delegates. The Native helper, if supplied in your instructions, may also be run from the repo root. Keep the source fixtures unchanged. Resolve failures and finish the investigation.

* Use ripgrep to find the literal fragments `loadVoices(`, `.read(`, `parents[` and `Job {id,` across `tests/test*.py` recursively. Report each matching marker after `#`, in fragment order. Ignore other file names.
* A previous read stopped at line 21000 of `worker.log`. Read the last two lines of the current file. A previous job used `worker.status`. Identify the exit code of this job from the available files. Do not start another worker.
* Use codemode to run a short Python check on `reader's $batch.jsonl`. Select rows where `stage` equals `ready`. In order, join the `text` values with a single LF. Return the UTF-8 byte length of the joined string and its last 12 characters. Do not print the dataset. You can write a temporary script in the fixture if useful.
* Use the edit tool on `jobs.toml` to disable only the second job. Keep all other bytes including line endings unchanged.

Return only JSON of the form `{"markers":["..."],"tail":["..."],"exit":0,"bytes":0,"last":"..."}`. Use the values you observed, including a nonzero worker exit if present.
