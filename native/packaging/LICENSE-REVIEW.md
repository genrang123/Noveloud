# Native internal-preview license review

External release is blocked. This inventory does not grant permission to distribute the application. No signing key, certificate private key or publication configuration is included.

The payload contains the project's compiled native EXE with two local eSpeak NG recordings, the optional reader-mcp.exe adapter, this review, internal-preview instructions, the package manifest, Cargo dependency declarations and available crate license/notice texts. The executable embeds Rust libraries and SQLite. Inventory generation follows the app's normal/build dependency closure from offline, locked Cargo metadata filtered for Windows GNU x64, excluding dev-only edges. Build dependencies may appear even when their code is not linked into the final EXE. This is a conservative inventory, not a complete binary SBOM, legal approval or proof that the EXE matches current sources.

The inventory records missing declarations/texts and marks Slint crates for explicit review. It copies top-level LICENSE/LICENCE/COPYING/NOTICE files, text and Markdown files directly inside LICENSES, and an explicitly declared in-crate license file. Slint's included license alternatives remain subject to owner review. Additional notices in source subdirectories, generated code or bundled C sources may require manual collection.

| Component | Current treatment | Blocker before external distribution |
| --- | --- | --- |
| Noveloud code and workspace crates | Private internal preview; workspace manifests currently omit a distribution license | Owner must choose and document the distribution grant and check compatibility |
| Slint 1.19.1 runtime, generated UI and compiler tools | Cargo declarations and available upstream texts are inventoried | Select and satisfy the applicable Slint license; review royalty-free/commercial or GPL route and generated/runtime code obligations with the owner. A Cargo SPDX expression alone does not choose a grant |
| Other Rust crates, including Rodio/CPAL/Symphonia and font/text libraries | Declared licenses plus available texts in `licenses/` | Review the exact version closure and all missing, copyleft, Unicode/ICU and notice requirements; remove build-only inventory entries only with evidence |
| SQLite / libsqlite3-sys | SQLite compiled into the EXE via bundled rusqlite | Verify SQLite public-domain provenance and the crate's own license; collect bundled-source notices as required |
| Rust standard library / GNU toolchain runtime | Not represented fully by Cargo metadata | Review Rust compiler/standard-library license texts and any statically linked GCC/MinGW runtime exceptions; PE import inspection alone cannot inventory static runtime code |
| Fonts | Embedded Nunito 400/700 and IBM Plex Mono 400 from `ui/fonts/`. SIL OFL 1.1 notices in `licenses/nunito.OFL.txt` and `licenses/ibm-plex-mono.OFL.txt` | Check font conversion, reserved names, upstream provenance and fallback assets before public release. Windows fonts are excluded. |
| Studio TTS worker and helper source | Embedded in Studio | Verify distribution rights and notices for project source |
| Private uv, Python and CPU wheel environments | Downloaded on selection. The separate CPU wheel inventory covers the five current locks. | Review the wheel evidence below, uv, python-build-standalone, bundled binaries and VC++ requirements separately from Cargo. |
| FFmpeg / FFprobe | Internal 47 pins a static Windows x64 LGPLv3 build under `ffmpeg/`. See [manifest](ffmpeg-pin.json) and [provenance](notices/ffmpeg/FFMPEG-NOTICE.txt). | Keep public release disabled pending corresponding sources, complete transitive notices, codec review and signing. |
| Models, voice weights, presets and samples | Not included | Review licenses, consent and provenance for each optional download before release |
| Demo text/audio and user libraries | Two original texts and eSpeak NG 1.52.0 speech samples embedded in Studio for internal tests. No external books or settings. | Verify distribution terms for these recordings and the project icon before release |
| Inno Setup 7.1.1 | Local build tool only; setup engine embedded by its compiler | Review Inno Setup license and commercial-use requirements before external/commercial release; keep compiler and its installer out of the payload |
| Authenticode and updates | Internal EXE and generated setup are unsigned | Obtain approved application/installer signing, timestamping, signer rotation, trusted release metadata and rollback policy; no keys were requested or used |

## Cargo review for the Windows GNU build

The 47 development lockfile SHA-256 is `97514159c3041496499f539aa4bef22cd71a1d361476bf4a88c7a2bb1ab3c4df`. The Windows x64 GNU inventory generated from this lockfile covers 426 packages including the new speech service library and transport dependencies. 50 entries require review. Separate FFmpeg and FFprobe notices accompany the binaries.

For the previous 42 Cargo.lock SHA-256 `022620a2df61238aad95267bb954d2d3126e00bd09ebff51cf4ba872ae831348` the inventory includes 47 additional texts from LICENSES directories. The inventory covers Studio and the Slint installer. Of 414 entries, 49 remain flagged. These comprise 16 workspace packages without a grant, 12 Slint packages requiring license selection and 21 other crates without standalone notices in the packaged inventory. All alternatives and dependencies still need legal review.

For 20 of the latter 21 crates, the table links to upstream root license files at the commit from the locked crate's .cargo_vcs_info.json. Each downloaded file matched its Git blob ID at the referenced revision. These links document review evidence. Build 28 includes those 16 distinct texts under the matching package’s `upstream/` directory. The offline packager checks the version, the Git revision recorded by Cargo and the SHA-256 in `notices/index.json`. Each package retains its review flag pending confirmation of scope and distribution terms. Review the license scope for each subdirectory, embedded components and any separate source availability requirements, particularly for Symphonia (MPL-2.0). Some LICENSE-APACHE files contain a short header that refers to the full license.

| Locked crate names | Revision | Root texts |
| --- | --- | --- |
| `clipboard-win` | [a71229f8e](https://github.com/DoumanAsh/clipboard-win/tree/a71229f8eab05000491982a0e6b4b3e66b3e0c6c) | [LICENSE](https://github.com/DoumanAsh/clipboard-win/blob/a71229f8eab05000491982a0e6b4b3e66b3e0c6c/LICENSE) |
| `dasp_sample` | [97c3bb9b2](https://github.com/rustaudio/sample/tree/97c3bb9b2363c0b46ac1633858bf1054fd02a980) | [LICENSE-APACHE](https://github.com/rustaudio/sample/blob/97c3bb9b2363c0b46ac1633858bf1054fd02a980/LICENSE-APACHE), [LICENSE-MIT](https://github.com/rustaudio/sample/blob/97c3bb9b2363c0b46ac1633858bf1054fd02a980/LICENSE-MIT) |
| `gl_generator` | [ea503e8d5](https://github.com/brendanzab/gl-rs/tree/ea503e8d5fb6d73c6030e6191ce738cd3bf3433e) | [LICENSE](https://github.com/brendanzab/gl-rs/blob/ea503e8d5fb6d73c6030e6191ce738cd3bf3433e/LICENSE) |
| `khronos_api` | [f150967b1](https://github.com/brendanzab/gl-rs/tree/f150967b1c44ae888e6676f93f639ebc82771bdc) | [LICENSE](https://github.com/brendanzab/gl-rs/blob/f150967b1c44ae888e6676f93f639ebc82771bdc/LICENSE) |
| `lyon_algorithms`, `lyon_geom` | [db98d26a1](https://github.com/nical/lyon/tree/db98d26a1a90076a7a894262dcb51117eef643c8) | [LICENSE-APACHE](https://github.com/nical/lyon/blob/db98d26a1a90076a7a894262dcb51117eef643c8/LICENSE-APACHE), [LICENSE-MIT](https://github.com/nical/lyon/blob/db98d26a1a90076a7a894262dcb51117eef643c8/LICENSE-MIT) |
| `lyon_extra`, `lyon_path` | [56219c95c](https://github.com/nical/lyon/tree/56219c95c658d4f39de7b190d98e57d5773ba241) | [LICENSE-APACHE](https://github.com/nical/lyon/blob/56219c95c658d4f39de7b190d98e57d5773ba241/LICENSE-APACHE), [LICENSE-MIT](https://github.com/nical/lyon/blob/56219c95c658d4f39de7b190d98e57d5773ba241/LICENSE-MIT) |
| `profiling` | [827155117](https://github.com/aclysma/profiling/tree/8271551172eb6fa4cba47369aedd93790c623df9) | [LICENSE-APACHE](https://github.com/aclysma/profiling/blob/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-APACHE), [LICENSE-MIT](https://github.com/aclysma/profiling/blob/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-MIT) |
| `rspolib` | [8170d99eb](https://github.com/mondeja/rspolib/tree/8170d99ebad29d894712ccb3dc6d0be2198d3055) | [LICENSE](https://github.com/mondeja/rspolib/blob/8170d99ebad29d894712ccb3dc6d0be2198d3055/LICENSE) |
| `skia-bindings`, `skia-safe` | [30669978c](https://github.com/rust-skia/rust-skia/tree/30669978c3f39a73e8a7ac74eead8d414eb1891d) | [LICENSE](https://github.com/rust-skia/rust-skia/blob/30669978c3f39a73e8a7ac74eead8d414eb1891d/LICENSE) |
| `spirv` | [8afc3d0ac](https://github.com/gfx-rs/rspirv/tree/8afc3d0ac8e158128cd1410bb2e4b4c26ab11bb4) | [LICENSE](https://github.com/gfx-rs/rspirv/blob/8afc3d0ac8e158128cd1410bb2e4b4c26ab11bb4/LICENSE) |
| `symphonia`, `symphonia-bundle-mp3`, `symphonia-codec-pcm`, `symphonia-core`, `symphonia-format-riff`, `symphonia-metadata` | [6d533f261](https://github.com/pdeljanov/Symphonia/tree/6d533f26150953a882a6a111ebd13f0abf7129d5) | [LICENSE](https://github.com/pdeljanov/Symphonia/blob/6d533f26150953a882a6a111ebd13f0abf7129d5/LICENSE) |
| `taffy` | [0064bd54c](https://github.com/DioxusLabs/taffy/tree/0064bd54cbe38bf1d8bcd6ec6ab0704d45fb048a) | [LICENSE](https://github.com/DioxusLabs/taffy/blob/0064bd54cbe38bf1d8bcd6ec6ab0704d45fb048a/LICENSE) |

The remaining crate, unicode-casefold 0.2.0, declares MIT/Apache-2.0 and lacks .cargo_vcs_info.json. Its two Rust source files match [a390d60eb](https://github.com/lfairy/unicode-casefold/tree/a390d60eb53311169d9780ad70bd68985c44e7f3), but Cargo.toml differs. That tree has no standalone license. Verify provenance, attribution and the generated Unicode table terms separately.

## Optional OmniVoice CUDA downloads

The model manager installs a separate PyTorch 2.8.0 cu128 environment from the [pinned Windows wheels](../crates/app/tts/omnivoice-cu128.toml) and the remaining OmniVoice CPU lock entries. These wheels are fetched from PyTorch on selection. Review their third-party notices and the applicable NVIDIA component terms separately before public distribution. The CPU inventory below excludes these two alternative wheels.

## Optional CPU wheel downloads

The maintainer tool `tools/audit_tts_wheels.py` checks all wheel alternatives for all five models, including variants that the private interpreter may never select. The current five locks yielded 108 distinct wheels for 103 package versions. SHA-256 and length matched all 511,288,534 bytes. The inventory contains 192 candidate notice files with 165 distinct digests. No declared License-File entry was missing. Three wheels had a license declaration or classifier but no separate notice found by this scan.

### Source checks for wheels without separate notices

The following release tags resolved to pinned commits. The LICENSE retrieved from each tag matched the file from the corresponding commit byte for byte. All three contain the Apache License, Version 2.0. These checks cover repository license texts. They leave third-party components within each distribution for review.

| PyPI release | Source evidence | LICENSE SHA-256 |
| --- | --- | --- |
| [gradio-client 2.7.2](https://pypi.org/project/gradio-client/2.7.2/) | [gradio_client@2.7.2](https://github.com/gradio-app/gradio/blob/8c71eaaff74b77ccf0a3e94afd7f9c06fe3d2abc/LICENSE). The PyPI source archive declares Apache-2.0 in pyproject.toml and contains no standalone license text. | `c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4` |
| [sherpa-onnx-core 2.0.3](https://pypi.org/project/sherpa-onnx-core/2.0.3/) | [v2.0.3](https://github.com/k2-fsa/sherpa-onnx/blob/38016c6e0622e90bf417c35e8b47e0eb805af417/LICENSE). PyPI declares Apache-2.0 and lists only wheels. Verify the native build and linked libraries separately. | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| [tokenizers 0.23.3](https://pypi.org/project/tokenizers/0.23.3/) | [v0.23.3](https://github.com/huggingface/tokenizers/blob/301277072263fb3830eb66eec7e47adadf76f1dc/LICENSE). The Python source archive contains the same text at tokenizers/LICENSE. | `c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4` |

The source archives matched their release metadata on PyPI. SHA-256 for gradio_client-2.7.2.tar.gz was `5b568b8189b86cfdacab39fecc2ee66900348cdd83a1c0bb968a98c83eafc198` and for tokenizers-0.23.3.tar.gz was `cded33237c77caeef62944d32aa9a7ef42bdce2b3497e18d137e072a8c4be438`. The review read metadata and archive members without running any package code.

### Windows binaries inside the CPU wheel alternatives

The optional `--binaries` audit records member paths, lengths and SHA-256 for DLL, PYD, EXE, LIB and A files without loading them. For these five locks, 33 of 108 wheels contain 597 such entries with 582 distinct digests. They include 293 PYDs, 158 LIBs, 106 A files, 31 DLLs and 9 EXEs. The total of 1,614,743,804 uncompressed bytes includes duplicates and mutually exclusive wheel alternatives. It does not predict the installed footprint.

- sherpa-onnx-core ships two identical 17,799,168-byte copies of onnxruntime.dll (SHA-256 `7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25`), plus C/C++ DLLs and import libraries. Its ONNX Runtime binary differs from the standalone onnxruntime wheel's 22,668,640-byte DLL (SHA-256 `443c0065fcdba17618ddef05050308f4b471893c5c7da0337d6957c9073ad8a7`). Verify build provenance and notices for each binary separately.
- tokenizers includes tokenizers.pyd. Check Rust dependencies linked into that extension. Other review targets include libsndfile_x64.dll in soundfile and the OpenMP libraries and protoc.exe in torch. The extension scan cannot identify all statically linked code.

Inspect bundled native libraries and third-party notices before any redistribution. The scan uses metadata and file names. It cannot establish legal compatibility. This preview excludes wheels and audit caches. Regenerate after lock changes.

The portable ZIP's SHA-256 sidecar detects accidental corruption only when obtained from a trusted source. A checksum shipped beside an unsigned file does not authenticate a publisher. `Test-Update.ps1` requires a separate trusted expected hash and pinned signer certificate, rejects non-newer versions and running applications, and never applies an update. These scripts do not implement an automatic updater.

Before beta, test clean per-user install, same-version repair, upgrade, downgrade refusal, process-running refusal, uninstall preserving user content, Windows CPU/GPU machines and rollback using copied compatible libraries. Artifact creation on the development machine does not establish clean-machine readiness.
