# M6 internal Windows packaging

These scripts package `target/release/story-audiobook-native.exe` as `Noveloud.exe` and `target/release/reader-mcp.exe`. For the Windows installer, they also compile the Rust and Slint setup launcher with the private Inno engine embedded. They do not rebuild Studio, modify Cargo manifests or lockfiles, run AI, fetch models, sign files or publish releases. Output stays in `native/target/packaging/`; the optional Inno compiler stays in `native/.tools/inno/`. Run after the shared workspace and release EXE have finished building. Packaging records the EXE and Cargo.lock hashes but cannot prove their build relationship.

The Native 37 smoke test covers the Studio, language picker and portable package. The first screen depends on the workspace. Existing users see Home, first launches show onboarding and an explicit library argument opens the reader. The workspace contains reading progress and optional AI pricing. Exclude user data from the package and use a dedicated test library for launch checks.

## Build

Windows PowerShell 5.1 or newer is sufficient. Start Git Bash in `native/` and activate the project-local Rust environment before invoking PowerShell:

```bash
source .tools/env.sh
cargo build --release --locked --workspace --bins
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/Get-InnoCompiler.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/Get-FFmpegTools.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/Build-Packages.ps1 -OutputName preview-001
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/Verify-Packages.ps1 -PackageDirectory target/packaging/preview-001 -RunToolCheck
```

Bootstrap is needed once for each external build input. `Get-InnoCompiler.ps1` downloads Inno Setup 7.1.1 from the official immutable GitHub release, requires the pinned SHA-256 and valid Authenticode certificate thumbprint, then uses upstream `/PORTABLE=1 /CURRENTUSER /NOICONS` mode to extract locally. No machine installation, PATH changes, file associations, shortcuts or uninstaller are requested for the compiler. Existing compiler directories are not overwritten. The reviewed signer is Pyrsys B.V., thumbprint `E0AB19C8D38CBF9C44709925122A7A02F8C70CB7`; the asset digest is pinned in the script. Certificate expiry/revocation or a future compiler release requires an explicit pin review. The compiler reports **Non-commercial use only**; commercial use needs the appropriate Inno license.

`Get-FFmpegTools.ps1` stages the pinned Windows x64 LGPLv3 static `ffmpeg.exe` and `ffprobe.exe` from `packaging/ffmpeg-pin.json` into `.tools/ffmpeg/<id>/` (excluded from Git; never fetched from host `PATH`). It verifies the HTTPS download/archive SHA-256 and byte length, allowlist-extracts only `bin/ffmpeg.exe`, `bin/ffprobe.exe` and `LICENSE.txt` (excluding `ffplay.exe` and docs), verifies AMD64 PE headers and binary SHA-256 digests, and checks build flags (`--enable-version3`, `--enable-libmp3lame`, `--enable-libvorbis`, and no `--enable-gpl`/`--enable-nonfree`) plus all required encoders, decoders, formats and filters. Pass `-ArchivePath <local-zip>` to stage offline from an independently verified archive. See `packaging/notices/ffmpeg/FFMPEG-NOTICE.txt` for source provenance and remaining external-release obligations (distributor-hosted corresponding source, full transitive third-party notice inventory and Authenticode signing).

Choose a fresh `-OutputName` on every run; existing output is never deleted or overwritten. `-SkipInstaller` creates and verifies only the portable ZIP. Cargo metadata is collected with `--locked --offline --filter-platform x86_64-pc-windows-gnu`, so unresolved or uncached workspace dependencies fail packaging instead of changing the build. The private metadata JSON contains local source/cache paths: it remains outside `payload/` and must not be shared.

The app version comes from Cargo metadata and currently accepts `major.minor.patch-alpha.N` or a final `major.minor.patch`. The corresponding four-part installer version is `major.minor.patch.N`, with final releases using revision 65535. Increment the workspace alpha revision for every new build distributed to users and update Cargo.lock offline. Alpha 38 maps to Windows 0.1.0.38. Each component must fit in 16 bits and revision 65535 is reserved for final releases. The packager rejects conflicting overrides and mismatched EXE versions. Only an identical release should reuse a version for repair. This is a preview numbering policy, not a general SemVer prerelease ordering implementation.

The build creates:

- The `payload/` directory contains both executables (`Noveloud.exe`, `reader-mcp.exe`), pinned Windows x64 LGPL `ffmpeg/ffmpeg.exe` and `ffmpeg/ffprobe.exe`, preview instructions, license-review guidance, manifest, generated license inventory, available crate notices, `licenses/ffmpeg/` (LGPLv3, GPLv3, `LICENSE.md`, `libvorbis`/`libogg`/`zlib` notices, `FFMPEG-NOTICE.txt`, and `ffmpeg-pin.json`), and the SIL OFL 1.1 notices for Nunito and IBM Plex Mono. The three font files are embedded in the Studio executable. The inventory includes plain text and Markdown notices directly under each crate’s `LICENSES/` directory. See [Cargo review](LICENSE-REVIEW.md#cargo-review-for-the-windows-gnu-build) for the locked revisions and remaining obligations.
- `Noveloud-<version>-internal-portable.zip` plus SHA-256 sidecar.
- `Noveloud-<version>-internal-setup.exe` plus SHA-256 sidecar, unless skipped.
- `cargo-metadata.private.json`: local audit input; excluded from both deliverables.

The app embeds two short original example texts and eSpeak NG recordings. Only Studio and the MCP adapter are copied from the release directory, together with the allowlisted, SHA-256-verified `ffmpeg/ffmpeg.exe` and `ffmpeg/ffprobe.exe` from `.tools/ffmpeg/<id>/` (or `-FFmpegDir`). Studio embeds the Python worker source and three helpers from [worker](../worker/), plus five CPU wheel lockfiles. Python compatibility tests use a separate reference directory. Neither its modules nor the sample recording under `test-support/` are shipped. The package excludes the development runtime CLI, models, presets, Python interpreter, `ffplay.exe`, credentials, adjacent DLLs and project libraries. Both the GNU Rust binaries and the pinned static LGPL FFmpeg/FFprobe binaries import Windows system / UCRT DLLs only. A different build needing additional DLLs requires an explicit dependency/license review and packaging change. The scripts target the current Windows GNU x64 build; MSVC runtime packaging has not been verified.

## Reproducibility and verification

The ZIP uses ordinal path order, UTF-8 names, fixed 2000-01-01 timestamps, zeroed external attributes and no compression. The same staged bytes produce the same ZIP bytes on the same .NET implementation regardless of source timestamps or output-directory names. No claim is made that separate Cargo builds, different .NET implementations or Inno installers are bit-reproducible.

`Verify-Packages.ps1` compares every payload file with the size/SHA-256 manifest, refuses unlisted files and reparse points, validates both AMD64 PE headers, and streams ZIP entries for hash/size comparisons. It rejects missing, duplicate or unsafe ZIP entries without extracting them. Setup and ZIP sidecars are checked when present. An optional `-ExpectedZipSha256 <trusted-hash>` compares against an independently obtained digest. Sidecars alone do not authenticate unsigned packages. The manifest is an integrity inventory, not signed release metadata.

## Installer and user data

Setup runs as the current Windows user. It installs the application only and passes `/STORYTTS=0` to the private engine. A fresh install starts with a choice of 14 languages, a folder and a desktop shortcut. Update preserves the registered paths, language and shortcuts. The same revision opens maintenance. A newer or unverifiable installed revision blocks installation.

The default root is %LOCALAPPDATA%\Programs\Noveloud. A new install uses App and Data under the selected root. Setup records InstallRoot and DataRoot in HKCU\Software\StoryAudiobook\NativePreview. The portable build shares this per-user selection. Retained data can be reused. Changing the location leaves the previous files in place. DataRoot.iss checks the marker, path digest and managed TTS subtree before combined removal. Silent removal keeps data.

Open Settings → Audio in Noveloud or use the TTS Models shortcut to install models. The managed CPU environments live under TTS\v1. The model picker checks available files, supported languages and download estimates. The wizard never starts an automatic download during setup, update or repair.

[New-Setup.ps1](New-Setup.ps1) builds the Slint wizard with the staged Inno engine and application SHA-256. The launcher verifies the engine before execution and checks the application before launch. Only distribute the outer setup EXE within the approved internal scope. Keep engine.private and Cargo metadata out of distribution.

For unattended deployment use `/VERYSILENT /NORESTART`. The launcher accepts common deployment switches listed in [engine.rs](../crates/setup/src/engine.rs) and rejects the internal model switch. An active installation rejects a different root even for silent runs.

The wide Slint wizard places the Noveloud mark and a Nunito Bold wordmark over `art/lighthouse.png`, cropped from `docs/landing/tram-den.webp`. Studio, Setup and removal share the transparent `art/studio.png`. Windows executables and the tray use the multi-size `art/studio.ico` derived from the same supplied mark.

The packaging test runs a code-only Inno parameter decoder. Run `cargo test --release --locked -p story-setup` for the actual Slint controls, totals, routing and silent-mode checks. Run `python packaging/check_setup.py` from the same Git Bash session with Pillow and local GCC on a Windows desktop for a packaged fixture. It uses a temporary recorder in place of Studio and registers no application. The default fixture records desktop task and model arguments, simulates progress, cancellation, retry and failure, and checks the same visible Setup window throughout. No models are downloaded by default. To exercise a real eSpeak download through this wizard, pass `--espeak-test-binary <trusted-cargo-test-exe>`. The opt-in fixture embeds a local test executable, runs only the ignored network smoke in an isolated root, and never registers an application.

### Guarded TTS installation

On Windows with RedirectionGuard support, build the Studio test binary with `cargo test --release --locked -p story-audiobook-native --no-run`. From the Native root pass the resulting trusted local test executable to the fixture. Select one engine per invocation. This test downloads the selected CPU runtime into a temporary folder. OmniVoice needs about 3.7 GB of downloads plus shared tools.

```powershell
.\packaging\Test-SetupTts.ps1 -TestBinary $TestBinary -Engine espeak
.\packaging\Test-SetupTts.ps1 -TestBinary $TestBinary -Engine omnivoice
```

The fixture starts only the opt-in Rust installation test, checks the worker load, tests a second install and checks that Inno enforced RedirectionGuard. It exits before installing any application files. A direct Cargo test outside the fixture does not exercise this Windows policy.

### Application lifecycle

The registered AppId, package version key, data-root marker and maintenance lock retain their original identifiers. [LegacyBrand.iss](LegacyBrand.iss) checks the previously registered directory and the Studio hashes from builds 20–23. After successful installation in the same directory, it retires that executable and original shortcuts with matching targets and arguments. Other builds, redirected paths and shortcuts with changed targets are left alone. The old data directories remain supported.

Setup checks the stored four-part preview version and blocks downgrades. It allows same-version repair. It queries Windows WMI immediately before installation and refuses if `Noveloud.exe`, `story-audiobook-native.exe` or `reader-mcp.exe` is running or the process check fails. It does not stop applications or tasks automatically. Uninstall performs the same process check and removes installed files, its version value and shortcuts. There is no wildcard user-content deletion. Libraries, audio, settings, voice caches and credentials must live outside the installation directory and are not selected for cleanup.

The WMI guard does not prevent a simultaneous process launch. The separate [portable updater](PORTABLE-UPDATE.md) serializes maintenance, validates signed metadata and checks rollback on synthetic packages. Both processes pin the application directory without delete sharing. A separate sibling file blocks startup during the portable swap, post-swap checks and rollback, even with a custom staging root. Binary rollback cannot reverse changes to a database.

### Uninstall scope

The installation directory exposes one Uninstall shortcut. The Start menu shortcut and the matching Windows Settings registration use the same command. The Inno engine runs silently with an explicit UI switch. It launches a SHA-256 verified copy of the [Slint companion](../crates/setup/src/removal.rs) in its own temporary directory. The companion handles selection, review, progress and completion in one window. The engine waits for a decision from that live session. Closing before confirmation leaves the installation intact. Direct interactive launches of the private engine reopen in this mode after releasing its journal. Ordinary silent removal skips the companion and always keeps TTS.

[New-RemovalWizard.ps1](New-RemovalWizard.ps1) stages the same Slint shell without an embedded installer. The installed companion and new Inno journals live under `App\Maintenance`. For upgrades, preserve existing root journals so that Inno can append to them. Mark only the current legacy engine and matching journal hidden. They remain visible if Explorer shows hidden items. The portable ZIP contains neither the wizard nor the engine.

The installer saves the exact validated selection in HKCU SetupLanguage. A silent repair keeps the saved code. On missing or invalid data the wizard uses the Inno language, then English. [Removal translations](../ui/removal-locales.json) share the Setup navigation strings and font selection. Older installations saved only English or Vietnamese. Run interactive Setup again to save another language.

[Uninstall.iss](Uninstall.iss) requires separate consent to remove the five managed CPU models, private environments, Python, uv and runtime caches shared with portable Studio. It requires the existing setup lock, checks each target and its ancestors, and only starts cleanup after Slint confirms the scope and Inno removes the app. Inno unlinks nested junctions without traversing them. The runtime root, lock files, user voices, unrelated model folders and library data stay in place. A busy or unsafe store blocks the combined option. Files locked during deletion can leave a partially removed runtime and trigger a warning.

Run `python packaging/check_uninstall.py` from Native with Pillow on an interactive Windows desktop. The script builds the Slint companion and an unregistered Inno fixture with disposable data folders. It exercises actual uninstall events, hidden legacy journals, repairs, all 14 languages and cancellation. The fixture tests DataRoot and its digest in a unique temporary HKCU key, then deletes that key. It redirects both shortcuts and simulates the installation language and Windows Settings registration with local files. Pass --wizard with a trusted staged wizard.exe under target to reuse that build. Screenshots and logs stay in a fresh directory under `target`. The fixture uses no live application files, Start menu entries or user runtime.

## Safe update verification API

`Test-Update.ps1` is verification only. It accepts a local EXE/setup path, expected SHA-256, exact signer-certificate thumbprint, current and candidate four-part versions, and the caller's `-ApplicationIdle` assertion. All release facts must come from independently authenticated release metadata. The candidate version must also match its embedded Windows file version. The script holds a read-only handle that denies writes/deletes while hashing and checking Authenticode, rejects a non-newer version, wrong hash, invalid signature, wrong signer, missing idle assertion or a running app, and returns a result object only on success. It never downloads, launches or replaces files. The handle is closed when verification returns; callers cannot treat that result as authorization for a later unchecked replacement.

```powershell
# Placeholder values are deliberately unusable; supply authenticated release data.
.\packaging\Test-Update.ps1 -Candidate C:\TrustedStaging\setup.exe `
  -ExpectedSha256 <authenticated-sha256> -ExpectedSignerThumbprint <pinned-cert-thumbprint> `
  -CurrentVersion 0.1.0.1 -CandidateVersion 0.1.0.2 -ApplicationIdle
```

Studio and the MCP adapter embed Windows file version 0.1.0.1 for alpha.1. Both binaries and the installer are unsigned. The update gate rejects them. An authenticated release needs a signer and rotation plan, timestamped binaries and installer, authenticated release metadata, and lifecycle testing on clean machines.

## Tests and remaining M6 acceptance

```powershell
.\packaging\Test-Packaging.ps1 -CompileInstaller
.\packaging\Test-PortableUpdate.ps1
.\packaging\Test-PortableLaunch.ps1 -PackageDirectory target\packaging\preview-001 -Demo target\m2-demo
```

The suite writes only under `target/packaging/tests-<id>/`. It uses the existing release EXE and a small synthetic Cargo metadata fixture to test dependency traversal/dev exclusion and license copying independently from concurrent workspace edits. The fixture installer is **not distributable**, and its manifest says `testFixtureOnly=true`. The complete portable builder is also exercised with a mocked Cargo metadata subprocess; its separate `tests-build-<id>/` output is marked `FIXTURE-ONLY.txt` and must not be distributed.

Verified locally with Inno 7.1.1, including offline Cargo metadata, real release binaries, checksums, ZIP byte equality after timestamp changes, tampering, unsafe paths, idle/version policy and unsigned-update rejection. The portable launch test extracts a fresh local build, compares both executables against the release directory, checks MCP tool discovery, both startup guards and directory replacement, measures five launches on a synthetic library, checks for child processes and listening TCP ports, asks each window to close, and compares all fixture files. Only run it on a trusted local build.

For an isolated Windows account without Cargo, use the same portable test with `-ExpectedZipSha256` from an independently trusted build record. Copy only the ZIP, its checksum file and the matching `payload/` into a new test directory. Bring `Common.ps1`, `Verify-Packages.ps1` and `Test-PortableLaunch.ps1` together in another directory and a generated Lighthouse fixture as the demo. Keep the fixture separate from any real library. The script verifies the archive against the supplied digest and compares the extracted executables to the verified payload. It also checks all four MCP permission combinations without calling Studio. Save the transcript and `launch-results.json` with the hardware and Windows version. A sidecar copied together with the archive is insufficient to establish trust.

Clean install, repair, upgrade, downgrade, uninstall, shortcut behavior, concurrent startup during Inno installation, hardware coverage and real signed updates require independent acceptance. See [LICENSE-REVIEW.md](LICENSE-REVIEW.md) for redistribution blockers.
