# Native Windows CPU dependencies

Studio embeds the five `pylock.*.toml` files and the speech worker sources. The `.in` files record the direct inputs for maintainers. End users never run a dependency resolver. Model setup installs from the locked wheel URLs with `--no-index --only-binary :all: --require-hashes` using the private interpreter.

To refresh a lock on Windows x64, use uv 0.13.15 with a local CPython 3.12 interpreter. The initial resolution used 3.12.10. The installed interpreter is 3.12.16. Run from this directory and change `$name` for each engine.

```powershell
$name = 'espeak'
uv --no-config pip compile --no-python-downloads --python 3.12 --only-binary :all: --default-index https://pypi.org/simple --no-header --no-annotate --format pylock.toml "$name.in" -o "pylock.$name.toml"
```

Review the diff for changed versions, package licenses, URLs under `https://files.pythonhosted.org/` and SHA-256 digests. Recalculate transfer estimates in [the shared Setup guide](../../setup_locale.rs) using the CPU model manifest and the matching wheels. Keep the engine order aligned with the Inno mask. The Studio test `model_guide_matches_cpu_manifest` checks the supported language tags. RAM, VRAM and disk values are planning estimates for one model. Allow separately for the OS and other applications. Setup installs CPU packages. GPU estimates refer to separately configured environments. Keep [upstream capabilities](../../../README.md#chọn-bộ-đọc-tts) distinct from Studio languages and voice creation. These estimates do not modify admission checks. Rebuild and run the [opt-in installation test](../../../README.md#chọn-bộ-đọc-tts) on a scratch directory before accepting an update. A different lock or worker source changes the activation digest. Reopen the model window to inspect and refresh affected environments. Existing CUDA environments remain separate.

## Windows Setup and private Python

The Inno installer passes RedirectionGuard to Studio and its children. With uv 0.13.15, creating the optional Python 3.12 junction can report Windows error 448 after the patch directory has already been installed. Pointing uv at the absolute interpreter alone still leaves a reference to the junction in `pyvenv.cfg`.

Use the verified 3.12.16 directory directly. The installer accepts only the specific minor-link creation diagnostic with exit code 2 and OS error 448. Both a fresh install and a retry must pass the SHA-256 checks for the interpreter and DLL. Virtual environment creation and wheel sync use an empty discovery directory, the explicit interpreter and disabled Python downloads. The worker still has to load before activation. Keep the setup protection enabled. When refreshing uv or Python, verify the exact Windows x64 build, update both hashes and run the [Inno regression](../../../packaging/README.md#guarded-tts-installation).

## Runtime inspection and repair

Opening the TTS model picker (`--tts-models`) or pressing **Inspect** runs a zero-network, read-only check of the Native-managed CPU runtime under `TTS/v1` in the selected Native data folder. With no saved selection, an existing legacy `StoryAudiobookNativeTTS/v1` is still recognized.

- **Environment (`env-<engine>`)**: verifies safe ancestors (no reparse points), absence of `.incomplete`, a valid `.ready.json` (`{"engine": "<id>", "device": "cpu"}`), matching `.native-ready` activation digest, intact embedded worker scripts, `Scripts/python.exe`, and expected `Lib/site-packages` modules (`pykakasi` for eSpeak NG and the manifest `required_packages_fs` for the other engines).
- **Active model assets (`models/`)**: runs `reader_runtime::verify_installation` (SHA-256, byte size, JSON config validity, VieNeu `hf_cache`, and eSpeak/Kokoro structural checks) without launching Python or downloading files.
- **Explicit repair only**: broken or outdated items are flagged for repair without auto-selecting or downloading anything implicitly. When the user explicitly selects models to repair or install, healthy installs, valid model files, healthy environments, and OmniVoice `voices` presets remain untouched; local-only worker/marker fixes skip `uv` and network downloads.

## Verify wheel notices

From the Native directory, run the following maintainer commands with Python 3.11 or later. The first command downloads missing wheels into the ignored target directory (about 511 MB for all current alternatives). The second repeats the scan entirely offline.

```powershell
python -I tools/audit_tts_wheels.py --download
python -I tools/audit_tts_wheels.py
python -I tools/audit_tts_wheels.py --binaries
python -m pytest -q tools/test_audit_tts_wheels.py
```

The tool verifies size, SHA-256, package name and version. It reads ZIP members as data without installing the wheels or running their code. The report in `target/tts-audit/<lock-set hash>/inventory.json` maps each candidate notice to `notices/<sha256>.txt`. It records license headers and missing declared files. Old reports are preserved. Use `--output` to choose a fresh audit directory. The optional `--binaries` run reuses the verified cache and writes a separate `<lock-set hash>-binaries-v1/inventory.json`. Each wheel has a `binaryMembers` list of DLL, PYD, EXE, LIB and A members with byte counts and SHA-256. The tool streams each archive member without loading it as code. This covers the model lockfiles only. See [release review](../../../packaging/LICENSE-REVIEW.md) for other obligations.
