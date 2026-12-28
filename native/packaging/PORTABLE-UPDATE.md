# Offline Authenticated Portable ZIP Maintenance

`Update-Portable.ps1` implements offline, fail-closed portable ZIP updates for an existing Windows x64 `Noveloud` native portable folder. It reuses the existing manifest, path-safety, PE, and update-policy rules in `Common.ps1` and `UpdatePolicy.ps1` without modifying any existing packaging scripts, installers, Cargo manifests, system certificate stores, or registry entries.

## Trust Model and Fail-Closed Gates

The updater performs zero network I/O and never trusts unauthenticated sidecars (`.sha256` files) or candidate metadata alone. Every update requires independently trusted inputs from the caller:

1. **Idle and process gates** (checked before acquiring the lock, under the lock, and immediately before swap):
   - Caller must assert `-ApplicationIdle`.
   - Active `Noveloud`, `story-audiobook-native` and `reader-mcp` processes must have count `0`, and no `ffmpeg`/`ffprobe` process whose executable path resides inside `InstallRoot` may be running.
2. **Version and anti-downgrade gates**:
   - `CandidateVersion` must be strictly greater than `CurrentVersion` (four-part version).
   - Installed `InstallRoot` must pass `Assert-Payload`, match `packageVersion == CurrentVersion`, and have `Noveloud.exe` (or the previous `story-audiobook-native.exe` for legacy installations) `FileVersionRaw == CurrentVersion`.
   - Candidate `package-manifest.json` must declare `schema = 1`, `channel = "internal-preview"`, `publicReleaseAllowed = $false`, `target = "x86_64-pc-windows-gnu"`, and `packageVersion == CandidateVersion`.
   - Candidate `Noveloud.exe` embedded `FileVersionRaw` must equal `CandidateVersion`.
3. **Digest, path-safety, and reparse-point gates**:
   - Reparse points (symlinks/junctions) are rejected on `InstallRoot`, `MaintenanceRoot`, input files/parents, lock file, and all extracted payload entries.
   - Read-only `FileShare.Read` handles are held on `CandidateZip`, `ReleaseSignaturePath`, and `TrustedCertificatePath` throughout verification and staging to prevent TOCTOU swaps.
   - `CandidateZip` SHA-256 must match `-ExpectedZipSha256`.
   - ZIP entries are pre-scanned in memory before extraction for traversal (`Assert-SafeRelativePath`), duplicates, entry count cap (`4096`), uncompressed size cap (`768 MB`), and exact 1-to-1 match with `package-manifest.json` (including required `audioTools`, `ffmpeg/ffmpeg.exe`, `ffmpeg/ffprobe.exe`, `licenses/ffmpeg/ffmpeg-pin.json`, and `licenses/ffmpeg/FFMPEG-NOTICE.txt` for candidate bundles; pre-43 installations without bundled FFmpeg remain accepted as legacy `InstallRoot`/backup directories).
4. **Two-layer signature verification**:
   - **Detached release envelope** (`-ReleaseSignaturePath` + `-TrustedCertificatePath`): verifies an `RSA-SHA256` (RSA >= 2048-bit) or `ECDSA-SHA256` (ECDSA >= 256-bit) signature over a canonical UTF-8 payload reconstructed by the updater from verified values (`channel`, `appVersion`, `packageVersion`, `target`, `zipSha256`, `manifestSha256`, `signerThumbprint`). The certificate thumbprint must match `-ExpectedSignerThumbprint`, be within `[NotBefore, NotAfter]` UTC, and permit `DigitalSignature` key usage when `X509KeyUsageExtension` is present.
   - **PE Authenticode**: every `.exe`/`.dll` in the staged and swapped payload (`Noveloud.exe`, `reader-mcp.exe`, and any future PE) must have `Get-AuthenticodeSignature` status `Valid` with signer certificate thumbprint matching `-ExpectedSignerThumbprint`, and `Noveloud.exe` must pass `UpdatePolicy.ps1`'s `Get-UpdateRejection`.

## Canonical Release Signature Envelope (`.sig.json`)

```json
{
  "schema": 1,
  "algorithm": "RSA-SHA256",
  "signerThumbprint": "<40-hex-sha1>",
  "payload": {
    "schema": 1,
    "channel": "internal-preview",
    "appVersion": "0.1.0-alpha.2",
    "packageVersion": "0.1.0.2",
    "target": "x86_64-pc-windows-gnu",
    "zipSha256": "<64-hex-sha256>",
    "manifestSha256": "<64-hex-sha256>"
  },
  "signatureBase64": "<base64-signature>"
}
```

Signed canonical bytes (`\n`-terminated UTF-8):

```text
story-audiobook-portable-release-v1
channel=<channel>
appVersion=<appVersion>
packageVersion=<packageVersion>
target=<target>
zipSha256=<lowercase-zipSha256>
manifestSha256=<lowercase-manifestSha256>
signerThumbprint=<UPPERCASE-thumbprint>
```

## Exclusive Lock, Same-Volume Atomic Swap, and Rollback

- Both packaged processes keep a handle to the executable directory without delete sharing. The updater also holds an exclusive handle to a sibling file named `.StoryAudiobookNative.updating` throughout maintenance. Other Native installations sharing that parent wait for maintenance to finish before they can be started again. The empty file may remain after exit. Only the active handle blocks launch. This gate also applies with a custom maintenance directory. It does not cover Inno installation.
- **OS Maintenance Lock**: `Update-Portable.ps1` opens `<MaintenanceRoot>\portable-update-<installRootSha256Prefix16>.lock` with `[IO.FileMode]::OpenOrCreate`, `[IO.FileAccess]::ReadWrite`, `[IO.FileShare]::None`. Concurrent runs against the same installation fail closed immediately.
- **Same-volume requirement**: `MaintenanceRoot` defaults to `<parent-of-InstallRoot>\.portable-maintenance`, must be on the same volume root as `InstallRoot`, and must be disjoint from `InstallRoot`.
- **Atomic swap and backup preservation**:
  1. Extract and verify payload into `<MaintenanceRoot>\staging-<runTag>`.
  2. Move `InstallRoot` -> `<MaintenanceRoot>\backups\<name>-<CurrentVersion>-<runTag>` (`[IO.Directory]::Move`). If locked by an open OS handle, swap fails closed with `InstallRoot` untouched.
  3. Move staging -> `InstallRoot`. If this move fails, immediately move backup -> `InstallRoot`.
  4. Re-verify `InstallRoot` under the same lock (`Assert-Payload`, PE headers, `FileVersionRaw`, Authenticode, `Get-UpdateRejection`, and optional `-PostSwapVerify`).
  5. On any post-swap failure, move the failed `InstallRoot` to `failed-<runTag>`, restore backup -> `InstallRoot`, re-verify pre-update `CurrentVersion` integrity, clean up temporary directories, and throw with explicit rollback confirmation.
- **User data boundary**: User libraries, SQLite databases, audio files, settings, and credentials must remain outside `InstallRoot`. Binary rollback restores application files only and does not reverse database schema or library writes; keep verified library backups separately before upgrading.

## Integration API (`Update-Portable.ps1`)

Parameters:

- `-InstallRoot <dir>`: Existing portable installation directory.
- `-CandidateZip <file>`: Offline candidate portable ZIP.
- `-ReleaseSignaturePath <file>`: Signed `.sig.json` release envelope.
- `-TrustedCertificatePath <file>`: Pinned public `.cer` certificate file.
- `-ExpectedZipSha256 <64-hex>`: Trusted ZIP digest from release metadata.
- `-ExpectedSignerThumbprint <40-hex>`: Pinned signer SHA-1 thumbprint.
- `-CurrentVersion <4-part-version>`: Expected installed version (e.g. `0.1.0.1`).
- `-CandidateVersion <4-part-version>`: Expected candidate version (e.g. `0.1.0.2`).
- `-ApplicationIdle`: Switch asserting app and background tasks are idle.
- `-MaintenanceRoot <dir>` (optional): Same-volume disjoint staging/backup/lock root.
- `-PostSwapVerify <scriptblock>` (optional): Additional strict check receiving `$InstallRoot`; throwing or returning `$false` triggers atomic rollback.
- `-VerifyOnly` (optional): Runs all lock, signature, manifest, digest, PE, version, and idle gates without modifying `InstallRoot`.

Success output (`PSCustomObject`):

- `updated` (`$true` on swap, `$false` when `-VerifyOnly`)
- `verifiedOnly` (`bool`)
- `rolledBack` (`$false` on success; failures throw after rollback)
- `installRoot`, `previousVersion`, `installedVersion` (or `candidateVersion` for `-VerifyOnly`), `appVersion`
- `zipSha256`, `manifestSha256`, `signerThumbprint`
- `backupPath` (preserved previous-version directory on swap), `lockPath`

## Verification and Known Limitations

Run synthetic fixture tests (writes only under `native/target/packaging/tests-portable-<id>/`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native/packaging/Test-PortableUpdate.ps1
```

Also verify existing packaging tests remain green:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native/packaging/Test-Packaging.ps1
```

Limitations:

- **Unsigned current binaries**: Current `Noveloud.exe`, `reader-mcp.exe`, and bundled `ffmpeg/ffmpeg.exe` + `ffmpeg/ffprobe.exe` release builds are unsigned (`ffmpeg.exe`/`ffprobe.exe` also have `FileVersionRaw = 0.0.0.0`), so they are intentionally rejected by `Update-Portable.ps1` without real code-signing.
- **Synthetic test mocks**: `Test-PortableUpdate.ps1` uses ephemeral in-memory X.509 keys and synthetic C# x64 PEs without touching Windows certificate stores (`CurrentUser\Root` / `LocalMachine\Root`). Because `Get-AuthenticodeSignature` requires an OS-trusted root and `signtool.exe` is not used, the end-to-end swap and rollback fixture cases scope-mock `Get-AuthenticodeSignature` (after first verifying unmocked `Get-AuthenticodeSignature` rejects both unsigned synthetic PEs and the real unsigned `Noveloud.exe`) and `Get-Process` (for the active-process rejection test).
- **Production prerequisites**: Enabling live portable updates still requires approved code-signing/timestamping credentials, non-zero Windows file-version resources on all shipped PEs, signed release metadata distribution, and integration with the Rust app's own library/project maintenance lock and database backup workflow.
