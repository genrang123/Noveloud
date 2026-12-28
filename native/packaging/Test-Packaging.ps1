[CmdletBinding()]
param(
    [switch]$CompileInstaller,
    [string]$FFmpegDir
)
. "$PSScriptRoot/Common.ps1"
. "$PSScriptRoot/UpdatePolicy.ps1"
$nativeRoot = Split-Path -Parent $PSScriptRoot
$root = Join-Path $nativeRoot ('target/packaging/tests-' + [guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $root)
$script:checks = 0
$exe = Join-Path $nativeRoot 'target/release/story-audiobook-native.exe'
Assert-X64Executable $exe
$info = (Get-Item -LiteralPath $exe).VersionInfo
$releaseVersion = $info.FileVersionRaw.ToString()
$releaseName = $info.ProductVersion
function Check([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "FAIL: $Message" }
    $script:checks++
}
function Reject([scriptblock]$Action, [string]$Message) {
    $rejected = $false
    try { & $Action | Out-Null } catch { $rejected = $true }
    Check $rejected $Message
}

# A partial prefix can precede the real payload, including across a scan boundary.
$sample = [byte[]]::new(70000)
[Random]::new(42).NextBytes($sample)
$outer = [IO.MemoryStream]::new()
$inner = [IO.MemoryStream]::new($sample)
try {
    $outer.Write($sample, 0, 32765)
    $outer.Write($sample, 0, $sample.Length)
    Check (Test-EmbeddedBytes $outer $inner) 'Exact binary payload ending at EOF'
    $sample[-1] = $sample[-1] -bxor 1
    Check (!(Test-EmbeddedBytes $outer $inner)) 'Reject a difference in the final payload byte'
    $outer.SetLength(12)
    Check (!(Test-EmbeddedBytes $outer $inner)) 'Reject truncated launcher'
} finally { $outer.Dispose(); $inner.Dispose() }
$devFixture = Join-Path $root 'dev.bin'
[IO.File]::WriteAllBytes($devFixture, [byte[]]::new(32765))
[IO.File]::AppendAllText($devFixture, '.noveloud-dev')
Check (Test-DevelopmentBinary $devFixture) 'Detect split development marker'
Check (!(Test-DevelopmentBinary $exe)) 'Release binary has no development marker'

$started = [datetime]::Now
$candidates = @(
    [pscustomobject]@{Name='previous'; CreationDate=$started.AddSeconds(-1)}
    [pscustomobject]@{Name='simultaneous'; CreationDate=$started}
    [pscustomobject]@{Name='worker'; CreationDate=$started.AddSeconds(1)}
    [pscustomobject]@{Name='unknown'; CreationDate=$null}
)
$children = @(Select-ProcessChildren $started $candidates)
Check (($children.Name -join ',') -eq 'simultaneous,worker,unknown') 'Ignore only children older than the process using the parent PID'

# Inventory fixture: verifies traversal, dev exclusion, license copying and no
# private absolute source paths in the bundled inventory. It is not a real SBOM.
$crate = Join-Path $root 'fixture-crate'
[void](New-Item -ItemType Directory -Path $crate)
Write-Utf8 (Join-Path $crate 'LICENSE') "Fixture MIT license for packaging tests only.`n"
$texts = Join-Path $crate 'LICENSES'
[void](New-Item -ItemType Directory -Path $texts)
Write-Utf8 (Join-Path $texts 'MIT.txt') 'Nested fixture text'
Write-Utf8 (Join-Path $texts 'LicenseRef-Example.md') 'Additional terms fixture'
Write-Utf8 (Join-Path $texts 'unrelated.exe') 'Ignored fixture'
$metadata = @{
    packages = @(
        @{ id = 'app'; name = 'story-audiobook-native'; version = $releaseName; manifest_path = "$crate/Cargo.toml"; source = $null; license = $null; license_file = $null; repository = $null },
        @{ id = 'lib'; name = 'fixture-library'; version = '1.0.0'; manifest_path = "$crate/Cargo.toml"; source = 'registry+fixture'; license = 'MIT'; license_file = $null; repository = 'https://example.invalid/fixture' },
        @{ id = 'dev'; name = 'fixture-dev-only'; version = '1.0.0'; manifest_path = "$crate/Cargo.toml"; source = 'registry+fixture'; license = 'MIT'; license_file = $null; repository = $null }
    )
    resolve = @{ nodes = @(
        @{ id = 'app'; deps = @(@{ pkg = 'lib'; dep_kinds = @(@{ kind = $null }) }, @{ pkg = 'dev'; dep_kinds = @(@{ kind = 'dev' }) }) },
        @{ id = 'lib'; deps = @() }, @{ id = 'dev'; deps = @() }
    ) }
}
$metadataPath = Join-Path $root 'fixture-metadata.json'
Write-Utf8 $metadataPath ($metadata | ConvertTo-Json -Depth 20)
$payload = Join-Path $root 'payload'
[void](New-Item -ItemType Directory -Path $payload)
& "$PSScriptRoot/New-LicenseInventory.ps1" -MetadataPath $metadataPath -Destination (Join-Path $payload 'licenses')
$inventoryText = Get-Content -LiteralPath (Join-Path $payload 'licenses/inventory.json') -Raw
$inventory = $inventoryText | ConvertFrom-Json
Check ($inventory.packages.Count -eq 2) 'Inventory includes app and normal dependency only'
Check (-not $inventoryText.Contains($crate)) 'Inventory excludes private source paths'
Check (Test-Path -LiteralPath (Join-Path $payload 'licenses/fixture-library-1.0.0/LICENSE')) 'License copied'

$library = @($inventory.packages | Where-Object name -eq 'fixture-library')[0]
Check ($library.licenseFiles.Count -eq 3) 'Nested texts inventoried without unrelated binaries'
foreach ($text in @('MIT.txt','LicenseRef-Example.md')) {
    $rel = "fixture-library-1.0.0/LICENSES/$text"
    Check ($library.licenseFiles -ccontains $rel) 'Nested license path preserved'
    Check ((Get-Sha256 (Join-Path $payload "licenses/$rel")) -eq (Get-Sha256 (Join-Path $texts $text))) 'Nested text matches source bytes'
}

# Use a separate synthetic fixture to exercise the upstream notice fallback.
$fixture = Join-Path $root 'pinned'
[void](New-Item -ItemType Directory -Path $fixture)
$pin = (Get-Content -LiteralPath "$PSScriptRoot/notices/index.json" -Raw | ConvertFrom-Json).'taffy-0.15.1'
$metadata.packages[1].name = 'taffy'
$metadata.packages[1].version = '0.15.1'
$metadata.packages[1].manifest_path = "$fixture/Cargo.toml"
$pinMetadata = Join-Path $root 'pinned-metadata.json'
Write-Utf8 $pinMetadata ($metadata | ConvertTo-Json -Depth 20)
Write-Utf8 "$fixture/.cargo_vcs_info.json" '{"git":{"sha1":"wrong"}}'
Reject { & "$PSScriptRoot/New-LicenseInventory.ps1" -MetadataPath $pinMetadata -Destination "$root/wrong-revision" } 'Reject unrelated source revision'
Write-Utf8 "$fixture/.cargo_vcs_info.json" (@{git=@{sha1=$pin.revision}} | ConvertTo-Json)
& "$PSScriptRoot/New-LicenseInventory.ps1" -MetadataPath $pinMetadata -Destination "$root/pinned-licenses"
$pinned = (Get-Content -LiteralPath "$root/pinned-licenses/inventory.json" -Raw | ConvertFrom-Json).packages | Where-Object name -eq 'taffy'
Check ($pinned.upstreamRevision -ceq $pin.revision -and $pinned.reviewRequired) 'Retain review for repository-level terms'
Check ((Get-Sha256 "$root/pinned-licenses/taffy-0.15.1/upstream/LICENSE") -ieq $pin.files[0].sha256) 'Preserve upstream license bytes'

$ffmpegPin = Get-FFmpegPin
$verifiedNotices = @(Assert-FFmpegNotices -NativeRoot $nativeRoot -Pin $ffmpegPin)
Check ($verifiedNotices.Count -ge 4 -and $ffmpegPin.license -ceq 'LGPL-3.0-or-later') 'Pinned LGPL FFmpeg manifest and upstream notices verified'

Check ($info.ProductName -ceq 'Noveloud' -and $info.OriginalFilename -ceq 'Noveloud.exe') 'Studio resources match the packaged Noveloud executable'
Copy-Item -LiteralPath $exe -Destination (Join-Path $payload 'Noveloud.exe')
Copy-Item -LiteralPath (Join-Path $nativeRoot 'target/release/reader-mcp.exe') -Destination (Join-Path $payload 'reader-mcp.exe')
$fixtureFfmpegDir = Join-Path $payload 'ffmpeg'
[void](New-Item -ItemType Directory -Path $fixtureFfmpegDir)
Copy-Item -LiteralPath (Join-Path $nativeRoot 'target/release/reader-mcp.exe') -Destination (Join-Path $fixtureFfmpegDir 'ffmpeg.exe')
Copy-Item -LiteralPath (Join-Path $nativeRoot 'target/release/reader-mcp.exe') -Destination (Join-Path $fixtureFfmpegDir 'ffprobe.exe')
$fixtureFfmpegLic = Join-Path $payload 'licenses/ffmpeg'
[void](New-Item -ItemType Directory -Path $fixtureFfmpegLic -Force)
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'ffmpeg-pin.json') -Destination (Join-Path $fixtureFfmpegLic 'ffmpeg-pin.json')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'notices/ffmpeg/FFMPEG-NOTICE.txt') -Destination (Join-Path $fixtureFfmpegLic 'FFMPEG-NOTICE.txt')
foreach ($name in @('INTERNAL-PREVIEW.txt', 'LICENSE-REVIEW.md')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination (Join-Path $payload $name)
}
$manifest = [ordered]@{
    schema = 1; channel = 'internal-preview'; publicReleaseAllowed = $false
    appVersion = $releaseName; packageVersion = $releaseVersion
    testFixtureOnly = $true
    audioTools = [ordered]@{
        id = [string]$ffmpegPin.id; version = [string]$ffmpegPin.version; license = [string]$ffmpegPin.license
        ffmpegPath = 'ffmpeg/ffmpeg.exe'; ffmpegSha256 = Get-Sha256 (Join-Path $fixtureFfmpegDir 'ffmpeg.exe')
        ffprobePath = 'ffmpeg/ffprobe.exe'; ffprobeSha256 = Get-Sha256 (Join-Path $fixtureFfmpegDir 'ffprobe.exe')
        pinPath = 'licenses/ffmpeg/ffmpeg-pin.json'
    }
    files = @(foreach ($name in Get-RelativeNames $payload) {
        $path = Join-Path $payload $name
        [ordered]@{ path = $name; size = (Get-Item -LiteralPath $path).Length; sha256 = Get-Sha256 $path }
    })
}
Write-Utf8 (Join-Path $payload 'package-manifest.json') ($manifest | ConvertTo-Json -Depth 12)
$null = Assert-Payload $payload

# Non-fixture payloads must reject unpinned/synthetic FFmpeg binaries against packaging/ffmpeg-pin.json.
$nonFixtureManifest = [ordered]@{}
foreach ($k in $manifest.Keys) {
    if ($k -ne 'testFixtureOnly') { $nonFixtureManifest[$k] = $manifest[$k] }
}
Write-Utf8 (Join-Path $payload 'package-manifest.json') ($nonFixtureManifest | ConvertTo-Json -Depth 12)
Reject { Assert-Payload $payload } 'Non-fixture payload rejects unpinned FFmpeg/FFprobe binaries'
Write-Utf8 (Join-Path $payload 'package-manifest.json') ($manifest | ConvertTo-Json -Depth 12)

# Tampered or missing bundled ffprobe.exe must fail payload verification.
$savedFfprobe = Join-Path $root 'saved-ffprobe.exe'
Copy-Item -LiteralPath (Join-Path $fixtureFfmpegDir 'ffprobe.exe') -Destination $savedFfprobe
[IO.File]::AppendAllText((Join-Path $fixtureFfmpegDir 'ffprobe.exe'), 'tamper')
Reject { Assert-Payload $payload } 'Tampered bundled ffprobe.exe rejected'
Remove-Item -LiteralPath (Join-Path $fixtureFfmpegDir 'ffprobe.exe')
Reject { Assert-Payload $payload } 'Missing bundled ffprobe.exe rejected'
Copy-Item -LiteralPath $savedFfprobe -Destination (Join-Path $fixtureFfmpegDir 'ffprobe.exe') -Force

# Staged FFmpeg directory verification rejects wrong hashes, extra binaries and junctions.
$badStage = Join-Path $root 'bad-ffmpeg-stage'
[void](New-Item -ItemType Directory -Path $badStage)
Copy-Item -LiteralPath $savedFfprobe -Destination (Join-Path $badStage 'ffmpeg.exe')
Copy-Item -LiteralPath $savedFfprobe -Destination (Join-Path $badStage 'ffprobe.exe')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'notices/ffmpeg/b19b76de5528db185d0887a931957afbb16d3194-COPYING.LGPLv3.txt') -Destination (Join-Path $badStage 'LICENSE.txt')
Reject { Assert-FFmpegDirectory -Directory $badStage -Pin $ffmpegPin -SkipCapabilityCheck } 'Unpinned FFmpeg stage rejected'
$juncStage = Join-Path $root 'junction-ffmpeg-stage'
New-Item -ItemType Junction -Path $juncStage -Target $badStage | Out-Null
try {
    Reject { Assert-FFmpegDirectory -Directory $juncStage -Pin $ffmpegPin -SkipCapabilityCheck } 'Reparse-point FFmpeg stage rejected'
} finally {
    if (Test-Path -LiteralPath $juncStage) { [IO.Directory]::Delete($juncStage) }
}
$zip1 = Join-Path $root "Noveloud-$releaseName-internal-portable.zip"
$zip2 = Join-Path $root 'second.zip'
New-ReproducibleZip $payload $zip1
# Timestamp changes do not alter the ZIP, nor do payload folder absolute paths.
foreach ($file in Get-PayloadFiles $payload) { $file.LastWriteTimeUtc = [datetime]::new(2020, 5, 3) }
New-ReproducibleZip $payload $zip2
Check ((Get-Sha256 $zip1) -ceq (Get-Sha256 $zip2)) 'Portable ZIP bytes are reproducible across timestamps'
Assert-Zip $zip1 $payload
Write-Utf8 "$zip1.sha256" ((Get-Sha256 $zip1) + '  ' + [IO.Path]::GetFileName($zip1) + "`n")
& "$PSScriptRoot/Verify-Packages.ps1" -PackageDirectory $root -ExpectedZipSha256 (Get-Sha256 $zip1)
Check $true 'Public package verification command passes fixture ZIP'
Reject { & "$PSScriptRoot/Verify-Packages.ps1" -PackageDirectory $root -RunToolCheck } 'Fixture metadata cannot authorize execution of unpinned binaries'
$unpacked = Join-Path $root 'unpacked'
[IO.Compression.ZipFile]::ExtractToDirectory($zip1, $unpacked)
$null = Assert-Payload $unpacked
Check $true 'ZIP round-trip and manifest verified'

$readme = Join-Path $payload 'INTERNAL-PREVIEW.txt'
[IO.File]::AppendAllText($readme, 'tampered')
Reject { Assert-Payload $payload } 'Tampered payload rejected'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'INTERNAL-PREVIEW.txt') -Destination $readme -Force
Write-Utf8 (Join-Path $payload 'unexpected.exe') 'extra'
Reject { Assert-Payload $payload } 'Extra executable rejected'
Remove-Item -LiteralPath (Join-Path $payload 'unexpected.exe')
foreach ($unsafe in @('../escape', '/absolute', 'C:/drive', 'file:stream', 'a\b', 'a//b', 'a/./b')) {
    Reject { Assert-SafeRelativePath $unsafe } "Unsafe path rejected: $unsafe"
}
$archive = [IO.Compression.ZipFile]::Open($zip2, [IO.Compression.ZipArchiveMode]::Update)
try { $null = $archive.CreateEntry('../escape') } finally { $archive.Dispose() }
Reject { Assert-Zip $zip2 $payload } 'Traversal ZIP entry rejected without extraction'
$badExe = Join-Path $root 'not-pe.exe'
Write-Utf8 $badExe ('x' * 200)
Reject { Assert-X64Executable $badExe } 'Invalid executable rejected'

$good = @{
    ActualSha256 = ('a' * 64); ExpectedSha256 = ('a' * 64)
    SignatureStatus = 'Valid'; ActualSigner = ('b' * 40); ExpectedSigner = ('b' * 40)
    CurrentVersion = [version]'0.1.0.1'; CandidateVersion = [version]'0.1.0.2'
    ActualVersion = [version]'0.1.0.2'; ApplicationIdle = $true; RunningProcessCount = 0
}
Check ([string]::IsNullOrEmpty((Get-UpdateRejection @good))) 'Valid update policy fixture accepted'
foreach ($case in @(
    @{ key = 'ActualSha256'; value = ('c' * 64) },
    @{ key = 'SignatureStatus'; value = 'NotSigned' },
    @{ key = 'SignatureStatus'; value = 'HashMismatch' },
    @{ key = 'ActualSigner'; value = ('c' * 40) },
    @{ key = 'ApplicationIdle'; value = $false },
    @{ key = 'RunningProcessCount'; value = 1 },
    @{ key = 'CandidateVersion'; value = [version]'0.1.0.1' },
    @{ key = 'CandidateVersion'; value = [version]'0.0.9.0' },
    @{ key = 'ActualVersion'; value = [version]'9.0.0.0' }
)) {
    $facts = $good.Clone()
    $facts[$case.key] = $case.value
    Check (-not [string]::IsNullOrEmpty((Get-UpdateRejection @facts))) "Unsafe update rejected: $($case.key)=$($case.value)"
}
Reject {
    & "$PSScriptRoot/Test-Update.ps1" -Candidate $exe -ExpectedSha256 (Get-Sha256 $exe) `
        -ExpectedSignerThumbprint ('b' * 40) -CurrentVersion '0.0.0.0' -CandidateVersion '0.1.0.2' -ApplicationIdle
} 'Real unsigned EXE cannot pass update verification'

if ($CompileInstaller) {
    $compiler = Join-Path $nativeRoot '.tools/inno/7.1.1/ISCC.exe'
    # Exercise the Inno selection decoder and argument builder in a code-only
    # fixture. No application files, registration, shortcuts or download hooks.
    $scriptText = Get-Content -Raw -Encoding UTF8 -LiteralPath "$PSScriptRoot/StoryAudiobook.iss"
    $page = $scriptText.Substring($scriptText.IndexOf('[Code]'))
    $page = $page.Substring(0, $page.IndexOf('{ End of standalone TTS selection fixture }'))
    Check ($page -notmatch 'Exec\(') 'Selection fixture cannot launch the downloader'
    Check ($scriptText.Contains('SW_HIDE, ewWaitUntilTerminated') -and $scriptText.Contains('RedirectionGuard=yes') -and !$scriptText.Contains('--install-tts')) 'Run only the hidden guarded TTS worker'
    $ui = Get-Content -Raw -Encoding UTF8 -LiteralPath "$nativeRoot/ui/setup.slint"
    $translations = Get-Content -Raw -Encoding UTF8 -LiteralPath "$nativeRoot/ui/setup-locales.json" | ConvertFrom-Json
    $codes = @($translations.PSObject.Properties.Name)
    Check ($scriptText.Contains('AppName=Noveloud') -and $scriptText.Contains('Name: "{autodesktop}\Noveloud"; Filename: "{app}\Noveloud.exe"') -and $scriptText.Contains("''story-audiobook-native.exe'' OR Name = ''Noveloud.exe''")) 'Noveloud shortcuts and both generations of Studio process guards'
    Check ($scriptText.Contains('Source: "{#PayloadDir}\ffmpeg\ffmpeg.exe"; DestDir: "{app}\ffmpeg"') -and $scriptText.Contains('Source: "{#PayloadDir}\ffmpeg\ffprobe.exe"; DestDir: "{app}\ffmpeg"') -and -not $scriptText.Contains('{#PayloadDir}\ffmpeg\*')) 'Inno explicitly allowlists only ffmpeg.exe and ffprobe.exe'
    Check ($scriptText.Contains("Name = ''ffmpeg.exe'' OR Name = ''ffprobe.exe''") -and $scriptText.Contains('BundledFfmpeg')) 'Inno AppStopped checks bundled FFmpeg/FFprobe under {app}'
    Check ($codes.Count -eq 14 -and $codes[0] -eq 'en' -and $scriptText.Contains(',' + ($codes -join ',') + ',')) 'Inno accepts the same 14 languages as Setup'
    Check ($scriptText -notmatch 'InfoBeforeFile=' -and $ui.Contains('"optional_models"') -and $translations.en.optional_models.Contains('optional')) 'Brief localized model notice without the full manual'
    Check ($scriptText -match '(?m)^UsePreviousLanguage=no' -and $scriptText -match '(?m)^ShowLanguageDialog=no') 'Disable Inno language preselection and previous-language reuse'
    Check ($ui.Contains('current-index <=> root.language') -and $ui.Contains('property <int> language: 0') -and !$ui.Contains('root.count > 0') -and $ui.Contains('root.t("no_models")') -and $scriptText.Contains('Result := WizardSilent and')) 'The Slint launcher owns language selection and displays app-only progress'
    $engine = Get-Content -Raw -Encoding UTF8 -LiteralPath "$nativeRoot/crates/setup/src/engine.rs"
    Check ($engine.Contains('"/STORYTTS=0"') -and !$engine.Contains('/STORYTTS={') -and !$ui.Contains('ModelRow') -and $engine.Contains('cmd.arg("--tts-models")')) 'Interactive installation and maintenance use app-only mode, with a separate model manager'
    Check ($scriptText.Contains('Name: "{code:ShortcutFolder}\Uninstall"; Filename: "{uninstallexe}"') -and $scriptText.Contains('Name: "{group}\Uninstall Noveloud"; Filename: "{uninstallexe}"')) 'Both uninstall shortcuts use the registered Inno uninstaller'
    $location = Get-Content -Raw -Encoding UTF8 -LiteralPath "$PSScriptRoot/DataRoot.iss"
    Check ($scriptText.Contains('#include "Uninstall.iss"') -and $scriptText.Contains('#include "DataRoot.iss"') -and $location.Contains("PinnedRuntime := Root + '\TTS\v1'") -and $location.Contains('DataMarker(Root)') -and $location.Contains("SafeParents(ExpandConstant('{app}\ffmpeg'))") -and $scriptText -notmatch '(?i)\[UninstallDelete\]') 'TTS uninstall scope uses only the validated managed subtree and guards {app}\ffmpeg'
    Check ($ui.Contains('text <=> root.folder') -and -not $ui.Contains('data-folder') -and ([regex]::Matches($ui, 'root\.browse\(')).Count -eq 1) 'Setup has exactly one folder picker'
    Check ($scriptText.Contains('ValueName: "InstallRoot"') -and $scriptText.Contains('ValueName: "DataRoot"') -and $location.Contains('DataRootDigest') -and $location.Contains('''\Data''')) 'App and Data share one root'
    foreach ($asset in @('art/studio.ico', 'art/studio.png', 'art/lighthouse.png', 'Vietnamese.isl', 'Uninstall.iss', 'DataRoot.iss', 'LegacyBrand.iss')) {
        Check (Test-Path -LiteralPath (Join-Path $PSScriptRoot $asset) -PathType Leaf) "Setup resource $asset"
    }
    $removalUi = Get-Content -Raw -Encoding UTF8 -LiteralPath "$nativeRoot/ui/removal-locales.json" | ConvertFrom-Json
    $removalScript = Get-Content -Raw -Encoding UTF8 -LiteralPath "$PSScriptRoot/Uninstall.iss"
    Check (($removalUi.PSObject.Properties.Name -join ',') -ceq ($codes -join ',') -and $scriptText.Contains('Result := SetupLocale') -and $removalScript.Contains("+ RemovalLanguage;")) 'Removal uses the exact selected language and all 14 locales'
    Check ($scriptText.Contains('UninstallFilesDir={code:LogDirectory}') -and $removalScript.Contains('HideLegacyFile(Engine)') -and $removalScript.Contains('ValidWizard(Exe)') -and !$removalScript.Contains('CreateCustomForm')) 'Single visible uninstall entry and verified Slint companion'
    $wizardTest = @"
[Setup]
AppName=Model selection fixture
AppVersion=1
OutputDir=.
OutputBaseFilename=check-choices
CreateAppDir=no
Uninstallable=no
PrivilegesRequired=lowest
UsePreviousAppDir=no
DisableStartupPrompt=yes
$page
procedure InitializeWizard;
begin
  SetupLocale := 'vi';
  if ModelParameters(0) <> '' then RaiseException('Unexpected default choice');
  if ModelParameters(32) <> '' then RaiseException('Invalid selection');
  if ModelParameters(-1) <> '' then RaiseException('Negative mask');
  if ModelParameters(8) <> '--setup-tts espeak' then RaiseException('Single selection');
  if ModelParameters(25) <> '--setup-tts vieneu,espeak,supertonic' then RaiseException('Multiple selection');
  SetupLocale := 'ja';
  if ModelParameters(31) <> '--setup-tts vieneu,kokoro,omnivoice,espeak,supertonic' then RaiseException('All models');
  if ModelParameters(0) <> '' then RaiseException('Silent download');
  if not SaveStringToFile(ExpandConstant('{src}\checked.txt'), 'OK', False) then RaiseException('Test result');
end;
"@
    $fixtureScript = Join-Path $root 'choices.iss'
    Write-Utf8 $fixtureScript $wizardTest
    & $compiler $fixtureScript
    Check ($LASTEXITCODE -eq 0) 'Inno model selection fixture compiles'
    $choiceTest = Start-Process -FilePath (Join-Path $root 'check-choices.exe') -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -PassThru
    Check ($choiceTest.WaitForExit(30000) -and $choiceTest.ExitCode -eq 0 -and (Test-Path -LiteralPath (Join-Path $root 'checked.txt'))) 'Inno model choices and silent mode'
    $removal = Join-Path $root 'wizard.exe'
    & "$PSScriptRoot/New-RemovalWizard.ps1" -Destination $removal
    & $compiler "/DRemovalWizard=$removal" "/DPayloadDir=$payload" "/DOutputDir=$root" "/DAppVersion=$releaseName" "/DPackageVersion=$releaseVersion" "$PSScriptRoot/StoryAudiobook.iss"
    Check ($LASTEXITCODE -eq 0) 'Inno installer compiles'
    $setup = Join-Path $root "Noveloud-$releaseName-internal-setup.exe"
    & "$PSScriptRoot/New-Setup.ps1" -Engine (Join-Path $root 'install.exe') -Studio $exe -Destination $setup
    Assert-X64Executable $setup
    Check ((Get-AuthenticodeSignature -LiteralPath $setup).Status -eq 'NotSigned') 'Test installer is unsigned as documented'
    Write-Utf8 "$setup.sha256" ((Get-Sha256 $setup) + '  ' + [IO.Path]::GetFileName($setup) + "`n")
    & "$PSScriptRoot/Verify-Packages.ps1" -PackageDirectory $root
    Check $true 'Package verification includes compiled setup checksum'
    $signatureRejection = ''
    try {
        & "$PSScriptRoot/Test-Update.ps1" -Candidate $setup -ExpectedSha256 (Get-Sha256 $setup) `
            -ExpectedSignerThumbprint ('b' * 40) -CurrentVersion '0.1.0.0' -CandidateVersion $releaseVersion -ApplicationIdle
    } catch { $signatureRejection = $_.Exception.Message }
    Check ($signatureRejection -like '*Authenticode signature is not valid*') 'Real generated setup rejected specifically by signature gate'
    Write-Output 'Compiled test installer uses a fixture license inventory. Do not distribute it.'
}
# Exercise the complete portable build command without touching a concurrently
# changing Cargo workspace. Mock only its read-only metadata subprocess.
$resolvedFfmpegDir = if ($FFmpegDir) { $FFmpegDir } else { Join-Path $nativeRoot ".tools/ffmpeg/$($ffmpegPin.id)" }
$fixtureMetadataJson = Get-Content -LiteralPath $metadataPath -Raw
$fixtureBuildName = 'tests-build-' + [guid]::NewGuid().ToString('N')
function cargo { $global:LASTEXITCODE = 0; $fixtureMetadataJson }
try {
    Reject { & "$PSScriptRoot/Build-Packages.ps1" -OutputName ($fixtureBuildName + '-badffmpeg') -FFmpegDir $badStage -SkipInstaller } 'Reject unpinned FFmpeg directory in Build-Packages'
    if (Test-Path -LiteralPath $resolvedFfmpegDir -PathType Container) {
        Reject { & "$PSScriptRoot/Build-Packages.ps1" -OutputName ('m6-internal-0-test-' + [guid]::NewGuid().ToString('N')) -FFmpegDir $resolvedFfmpegDir -SkipInstaller } 'Reject numbered release without matching alpha revision'
        Reject { & "$PSScriptRoot/Build-Packages.ps1" -OutputName ($fixtureBuildName + '-invalid') -PackageVersion '0.0.0.0' -FFmpegDir $resolvedFfmpegDir -SkipInstaller } 'Reject different package and executable revisions'
        & "$PSScriptRoot/Build-Packages.ps1" -OutputName $fixtureBuildName -FFmpegDir $resolvedFfmpegDir -SkipInstaller
    }
} finally { Remove-Item Function:cargo }
if (Test-Path -LiteralPath $resolvedFfmpegDir -PathType Container) {
    $fixtureBuildRoot = Join-Path $nativeRoot "target/packaging/$fixtureBuildName"
    Write-Utf8 (Join-Path $fixtureBuildRoot 'FIXTURE-ONLY.txt') "Synthetic license inventory. Packaging test only. Do not distribute.`n"
    & "$PSScriptRoot/Verify-Packages.ps1" -PackageDirectory $fixtureBuildRoot -RunToolCheck
    Check $true 'Complete portable builder and verifier pass with fixture Cargo metadata and pinned LGPL FFmpeg'
    foreach ($fontNotice in @('nunito.OFL.txt', 'ibm-plex-mono.OFL.txt')) {
        $source = Join-Path $nativeRoot "ui/fonts/$fontNotice"
        $copy = Join-Path $fixtureBuildRoot "payload/licenses/$fontNotice"
        Check ((Get-Sha256 $source) -ceq (Get-Sha256 $copy)) "Font notice preserved: $fontNotice"
    }
    foreach ($ffNotice in @($ffmpegPin.notices)) {
        $copy = Join-Path $fixtureBuildRoot ("payload/" + $ffNotice.payloadPath)
        Check ((Get-Sha256 $copy) -ceq ([string]$ffNotice.sha256)) "FFmpeg notice preserved: $($ffNotice.name)"
    }
} else {
    Write-Output "SKIP: Full Build-Packages.ps1 run skipped because pinned FFmpeg was not staged at $resolvedFfmpegDir (run packaging/Get-FFmpegTools.ps1 or pass -FFmpegDir)."
}
Write-Output "PASS: $script:checks packaging checks. Artifacts: $root"
Write-Output 'Installer install/upgrade/uninstall GUI and clean-machine behavior were not exercised.'
