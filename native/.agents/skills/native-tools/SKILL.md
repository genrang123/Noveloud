---
name: native-tools
description: Use when passing scripts or paths through codemode and a shell, searching literal source fragments, checking background jobs or correcting failed reads and edits in Native.
---

# Native tool calls

## Multiline scripts and paths

Choose one layer to interpret escape sequences. For Python in Pi codemode, use a raw JavaScript template and a quoted Bash heredoc. Keep the filename inside Python. Shell double quotes still expand `$` and JavaScript templates still expand `${…}`.

```js
const result = await tools.bash({command: String.raw`python -I -S -B -X utf8 - <<'PY'
from pathlib import Path
p = Path("notes/reader's $draft.txt")
print(len(p.read_bytes().split(b"\n")))
PY`});
return [result.exit_code, result.output];
```

For backticks, `${…}` or generated source, write a disposable script with the write tool and run it by its simple path. Pass variable data via a file or stdin. Use `JSON.stringify` for JavaScript literals, `repr` for Python and `shlex.quote` for Bash. Keep large payloads local to one call. Store only small IDs or counts across calls. Check child exit codes even when the outer call succeeded.

## Search, read and edit

- For literal fragments use `rg -F -e 'foo(' -e 'items[' -g 'test*.py' tests`. For regex use `rg -e` with a valid expression. On Windows put globs in `-g`. For deliberately ignored fixture trees, search the explicit directory with `--no-ignore`.
- Use the skill path listed in the current catalog. For missing source files, confirm the checkout and locate the current path with `rg --files`. For shortened logs, read the tail. For edits, reread the current text, include unique surrounding lines, and verify the resulting diff and line endings.

## Jobs

Check for a running owner and an existing result before launching work. For an expected local marker, run `python -I -B tools/agent_ops.py watch target/check.exit --seconds 5` from `native/`. Exit 3 means pending. A returned nonzero job code still means that job failed. For logs add `--tail 20`. A timeout alone leaves the process state unknown. Check its PID and output before retrying.

From `native/`, `python -I -B tools/agent_ops.py find crates -e 'fn new(' -g '*.rs'` returns matching lines. `quote js`, `quote python` and `quote bash` encode UTF-8 stdin as one literal. Each command accepts `--help`.
