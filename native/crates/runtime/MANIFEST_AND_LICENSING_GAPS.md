# M6 Speech Runtime & Model Packaging: Manifest & Licensing Gaps

This document records what is already pinned and verified in `reader-runtime` versus what still requires real manifests, SHA-256 lockfiles, or legal/licensing clearance before public M6 distribution on Windows x64.

## 1. Currently Pinned & Verified in `reader-runtime`

Model weights and release archives below match the curated manifests in `src/story_audiobook/speech/tts_manifests.py`, `espeak_spec.py`, and `supertonic_spec.py`:

- **VieNeu v3 Turbo (`vieneu`)** — Hugging Face `pnnbao-ump/VieNeu-TTS-v3-Turbo` @ `61b85e3d937fbbacb387714180e8182823512523` + `OpenMOSS-Team/MOSS-Audio-Tokenizer-Nano-ONNX` @ `ceff0d0749bfb3fa2d61149794ec6feef0d1e1ae` (CPU) and `OpenMOSS-Team/MOSS-Audio-Tokenizer-Nano` @ `6aa02b01e445cc585582cf0ba480bc3ea6c8dd68` (CUDA). Every model file has pinned size + SHA-256.
- **Kokoro (`kokoro`, CPU)** — GitHub Release `k2-fsa/sherpa-onnx` `kokoro-multi-lang-v1_0.tar.bz2` with pinned archive size (`349,886,476` bytes) + SHA-256.
- **OmniVoice (`omnivoice`)** — Hugging Face `k2-fsa/OmniVoice` @ `3fc979d1cd72492cd679c5ac2611e0d7ac047ba1` with pinned sizes + SHA-256.
- **eSpeak NG (`espeak`, CPU)** — GitHub Release `espeak-ng/espeak-ng` `1.52.0` Windows x64 MSI (`espeak-ng.msi`) with pinned size (`12,765,862` bytes) + SHA-256 and per-locale `espeak-ng-data` file checks.
- **Supertonic 3 (`supertonic`, CPU)** — Hugging Face `Supertone/supertonic-3` @ `3cadd1ee6394adea1bd021217a0e650ede09a323` with pinned `LICENSE` SHA-256, core ONNX files, and the 10 stock voice styles (`F1`–`F5`, `M1`–`M5`).

## Internal Native model installer

Studio embeds worker source and five [Windows CPU locks](../app/tts/) for CPython 3.12. It verifies both the uv 0.13.15 PyPI wheel and extracted binary by SHA-256. The pinned uv build manages private Python 3.12.16 with its own interpreter catalog. Studio uses isolated environments and syncs explicit hashed wheel URLs with no index, source builds or ambient uv configuration. Model installation uses this crate's pinned manifests. Studio requires a real local worker load before activation. This path is independent of the WebApp installer described below.

## 2. Gaps Requiring Real Manifests Before Public M6 Release

1. **Standalone User-Local Python Runtime Archive Manifest (Critical)**
   - The WebApp Python installer discovers an existing system/user Python (`py` launcher or `LOCALAPPDATA\Programs\Python`) and runs `venv` + `pip install` online.
   - For M6 user-local packaging on clean Windows machines without pre-installed Python, a real pinned manifest is needed for a redistributable Windows x64 Python runtime (e.g., `python-build-standalone` or Windows embeddable archive) with exact URL, byte size, SHA-256, and Python license/VC++ runtime notice.
2. **Offline Wheelhouse / Pinned Dependency Hash Lockfile (Critical)**
   - Currently, Python runtime specs list version-pinned `pip` requirements (`vieneu==3.8.4`, `sherpa-onnx==2.0.3`, `omnivoice==0.2.1`, `supertonic==1.3.1`, `torch==2.8.0` on `cu128`) without per-wheel SHA-256 hashes or transitive dependency lockfiles (`pip --require-hashes`).
   - The Native model manager also pins the [two CUDA wheels](../app/tts/omnivoice-cu128.toml) for OmniVoice and reuses the other packages from its CPU lock. VieNeu CUDA locks, offline wheel bundles and a reviewed dependency license inventory remain outstanding.
3. **Signed Remote Manifest Index & Key Pinning**
   - Curated manifests are currently compiled into the crate (or loaded from local JSON for offline tests).
   - Remote manifest updates require a signed manifest envelope (Ed25519 / Authenticode signature + pinned public key + monotonic manifest version/epoch to block downgrade attacks).
4. **FFmpeg / FFprobe Sidecar Manifest**
   - Not yet included in `reader-runtime`. Audio export (`mp3`/`m4b`) requires selecting an LGPL/GPL-compliant redistributable Windows x64 build, inspecting enabled codecs, and pinning its archive URL, size, SHA-256, and license texts.
5. **Extracted Archive Member Manifests (Optional Deep Verification)**
   - `kokoro` (`tar.bz2`) and `espeak` (`msi`) verify the downloaded archive SHA-256 and check required file presence/non-emptiness after extraction, rather than pinning SHA-256 for every extracted member file. Adding per-member hashes enables tamper detection after extraction.

## 3. Licensing & Provenance Gaps Requiring Legal/Owner Sign-Off

1. **VieNeu v3 Turbo & MOSS Audio Tokenizer (`vieneu`)**
   - Model files are hash-pinned, but upstream license text, redistribution terms for bundled model files/presets, commercial use scope, and voice-actor consent documentation for the 25 preset voices are not yet verified or bundled under `licenses/`.
2. **OmniVoice (`omnivoice`)**
   - Upstream repository license, weight redistribution rights, and mandatory UI/export consent & anti-impersonation gates for user-supplied reference voices (`omnivoice-voices/`) require review.
3. **Kokoro (`kokoro` / `sherpa-onnx`)**
   - Requires bundling the exact `sherpa-onnx` license, Kokoro-82M weight license, and embedded `espeak-ng-data` GPL-3.0-or-later notices in the distributed license inventory.
4. **eSpeak NG 1.52.0 (`espeak`)**
   - Licensed under `GPL-3.0-or-later` with no explicit upstream output copyright waiver; redistributing `espeak-ng.exe` / `libespeak-ng.dll` or linking against it requires GPL-3.0 license compliance (source offer + notices) and compatibility review with the rest of the distribution.
5. **Supertonic 3 (`supertonic`)**
   - Licensed under BigScience Open RAIL-M (Copyright 2026 Supertone Inc.) with SDK `supertonic==1.3.1` (MIT). Open RAIL-M Section 6 disclaims output rights, subject to Attachment A restrictions: the application must surface the machine-generated disclosure (Attachment A(e)) and keep custom/cloned/mixed voices disabled (Attachment A(g)).
6. **PyTorch / CUDA Runtime Redistribution**
   - If bundling CUDA wheels or NVIDIA redistributables (`cublas`, `cudnn`, `cudart`), NVIDIA CUDA EULA / PyTorch BSD-3-Clause notices and exact redistributable subset rules must be reviewed; alternatively, keep user-initiated download with explicit source attribution and EULA notice.
7. **Windows Authenticode & SmartScreen**
   - As documented in `native/packaging/LICENSE-REVIEW.md`, unsigned Windows binaries and installers remain blocked from public release until signed with an approved certificate and timestamped.
