[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$PackageDirectory,
    [Parameter(Mandatory=$true)][string]$Demo,
    [ValidateRange(1,20)][int]$Runs = 5,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ExpectedZipSha256
)
. "$PSScriptRoot/Common.ps1"
function Get-LaunchChildren([Diagnostics.Process]$Parent) {
    $candidates = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($Parent.Id)")
    Select-ProcessChildren $Parent.StartTime $candidates
}
$root = (Resolve-Path -LiteralPath $PackageDirectory).Path
$library = (Resolve-Path -LiteralPath $Demo).Path
if (!(Test-Path -LiteralPath (Join-Path $library 'expected.json')) -or
    !(Test-Path -LiteralPath (Join-Path $library 'lighthouse/project.db'))) {
    throw 'Use a generated Lighthouse fixture.'
}
function Get-FixtureHashes {
    Get-ChildItem -LiteralPath $library -File -Force -Recurse | Sort-Object FullName | ForEach-Object {
        $_.FullName + ' ' + (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
    }
}
$before = @(Get-FixtureHashes)
$verification = @{ PackageDirectory = $root }
if ($ExpectedZipSha256) { $verification.ExpectedZipSha256 = $ExpectedZipSha256 }
& "$PSScriptRoot/Verify-Packages.ps1" @verification
$archive = @(Get-ChildItem -LiteralPath $root -Filter '*-internal-portable.zip')
if ($archive.Count -ne 1) {throw 'Expected a single portable artifact.'}
$target = Join-Path $root ('smoke-' + [guid]::NewGuid().ToString('N'))
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::ExtractToDirectory($archive[0].FullName,$target)
$manifest = Get-Content -Raw -LiteralPath (Join-Path $target 'package-manifest.json') | ConvertFrom-Json
$studio = Join-Path $target 'Noveloud.exe'
$adapter = Join-Path $target 'reader-mcp.exe'
foreach ($exe in @($studio,$adapter)) {
    $version = (Get-Item -LiteralPath $exe).VersionInfo.FileVersionRaw.ToString()
    if ($version -ne $manifest.packageVersion) {throw "Unexpected file version for $exe ($version)"}
    $cargoName = if ($exe -eq $studio) { 'story-audiobook-native.exe' } else { 'reader-mcp.exe' }
    $reference = if ($ExpectedZipSha256) {
        # On a clean machine the trusted ZIP hash replaces the local Cargo build.
        Join-Path $root ('payload/' + [IO.Path]::GetFileName($exe))
    } else { Join-Path "$PSScriptRoot/../target/release" $cargoName }
    if ((Get-FileHash -LiteralPath $exe).Hash -ne (Get-FileHash -LiteralPath $reference).Hash) {throw 'Extracted EXE differs from verified reference.'}
}
$ffmpegPin = Get-FFmpegPin
$extractedFfmpeg = Join-Path $target 'ffmpeg/ffmpeg.exe'
$extractedFfprobe = Join-Path $target 'ffmpeg/ffprobe.exe'
if ((Get-Sha256 $extractedFfmpeg) -cne ([string]$ffmpegPin.binaries.ffmpeg.sha256) -or
    (Get-Sha256 $extractedFfprobe) -cne ([string]$ffmpegPin.binaries.ffprobe.sha256)) {
    throw 'Extracted bundled FFmpeg/FFprobe differs from pinned manifest.'
}
Assert-FFmpegCapabilities -FfmpegExe $extractedFfmpeg -FfprobeExe $extractedFfprobe -Pin $ffmpegPin
Write-Output 'PASS: extracted bundled LGPL FFmpeg and FFprobe match pinned SHA-256 and codec capabilities.'
$help = Start-Process -FilePath $adapter -ArgumentList '--help' -NoNewWindow -Wait -PassThru
if ($help.ExitCode -ne 0) {throw 'MCP adapter did not start.'}
# tools/list is handled entirely by the extracted adapter without contacting Studio.
foreach ($flags in @('', '--allow-text', '--allow-controls', '--allow-text --allow-controls')) {
    $start = [Diagnostics.ProcessStartInfo]::new($adapter, $flags)
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $proc = [Diagnostics.Process]::Start($start)
    try {
        $proc.StandardInput.WriteLine('{"jsonrpc":"2.0","id":1,"method":"tools/list"}')
        $proc.StandardInput.Close()
        $result = $proc.StandardOutput.ReadToEndAsync()
        if (!$proc.WaitForExit(10000) -or $proc.ExitCode -ne 0) {throw 'MCP tool discovery failed.'}
        $tools = ($result.Result | ConvertFrom-Json).result.tools
        $expected = @('list_projects','get_project','get_job','list_productions','get_production')
        if ($flags.Contains('--allow-text')) { $expected += 'read_chapter' }
        if ($flags.Contains('--allow-controls')) {
            $expected += @('pause_job','resume_job','run_project')
            $run = $tools | Where-Object name -eq 'run_project'
            if (Compare-Object @('merge_export','synthesize_audio') @($run.inputSchema.properties.phase.enum)) {throw 'Unexpected MCP run phases.'}
        }
        if (Compare-Object $expected @($tools.name)) {throw 'Unexpected MCP permission scope.'}
    } finally {
        if (!$proc.HasExited) { Stop-Process -Id $proc.Id }
        $proc.Dispose()
    }
}
Write-Output 'PASS: extracted MCP adapter exposes the expected tools and local phases under all four permission combinations.'
# A candidate must stay closed until post-swap validation has finished.
$gate = [IO.File]::Open((Join-Path $root '.StoryAudiobookNative.updating'), 'OpenOrCreate', 'ReadWrite', 'None')
try {
    foreach ($exe in @($adapter, $studio)) {
        $arg = if ($exe -eq $adapter) {'--help'} else {'"' + $library + '"'}
        $info = [Diagnostics.ProcessStartInfo]::new($exe, $arg)
        $info.WorkingDirectory = $target
        $info.UseShellExecute = $false
        $attempt = [Diagnostics.Process]::Start($info)
        try {
            if (!$attempt.WaitForExit(5000)) {throw "Blocked process stayed alive for $exe"}
            if ($attempt.ExitCode -ne 1) {throw "Startup guard failed for $exe (exit $($attempt.ExitCode))"}
        } finally {
            if (!$attempt.HasExited) {Stop-Process -Id $attempt.Id}
            $attempt.Dispose()
        }
    }
} finally { $gate.Dispose() }
Write-Output 'PASS: both binaries rejected startup under the portable maintenance lock.'
$metrics = @()
for ($i=1; $i -le $Runs; $i++) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    # The generated demo disables reading-history writes in the user's workspace.
    $app = Start-Process -FilePath $studio -ArgumentList ('--edit-demo "' + $library + '"') -WorkingDirectory $target -PassThru
    try {
        do {
            $app.Refresh()
            if ($app.HasExited -or $watch.ElapsedMilliseconds -gt 15000) {throw 'Studio launch failed.'}
            if ($app.MainWindowHandle -eq 0) {Start-Sleep -Milliseconds 5}
        } while ($app.MainWindowHandle -eq 0)
        $elapsed = $watch.Elapsed.TotalMilliseconds
        if ($i -eq 1) {
            $renamed = $target + '-blocked'
            try { [IO.Directory]::Move($target, $renamed); throw 'Running Studio failed to pin its installation directory.' }
            catch [System.IO.IOException] { Write-Output 'PASS: running Studio prevented directory replacement.' }
        }
        Start-Sleep -Milliseconds 700
        $app.Refresh()
        $children = @(Get-LaunchChildren $app)
        $listeners = @(Get-NetTCPConnection -State Listen | Where-Object OwningProcess -eq $app.Id)
        if ($children.Count -or $listeners.Count) {
            $childNames = ($children | ForEach-Object { $_.Name }) -join ','
            throw "Browsing started a child process or listener. Children [$childNames], listeners $($listeners.Count)."
        }
        $metrics += [pscustomobject]@{run=$i;window_ms=[math]::Round($elapsed,2);working_set_mib=[math]::Round($app.WorkingSet64/1MB,2);children=$children.Count;listening_tcp=$listeners.Count}
        if (!$app.CloseMainWindow() -or !$app.WaitForExit(10000) -or $app.ExitCode -ne 0) {throw 'Studio did not shut down cleanly.'}
    } finally {
        if (!$app.HasExited) {Stop-Process -Id $app.Id}
        $app.Dispose()
    }
}
# Opening the model picker must work without the source tree or a preinstalled
# Python. No checkbox selection or network installation is performed here.
$modelArgsList = @('--tts-models', '--tts-models --en')
foreach ($code in 'en','vi','zh','ja','ko','fr','de','es','it','pt','ru','hi','th','id') {
    $modelArgsList += "--tts-models --lang=$code"
}
foreach ($modelArgs in $modelArgsList) {
    $info = [Diagnostics.ProcessStartInfo]::new($studio, $modelArgs)
    $info.WorkingDirectory = $target
    $info.UseShellExecute = $false
    [void]$info.EnvironmentVariables.Remove('STORY_AUDIOBOOK_ROOT')
    $picker = [Diagnostics.Process]::Start($info)
    try {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        do {
            Start-Sleep -Milliseconds 100
            $picker.Refresh()
            if ($picker.HasExited -or $watch.ElapsedMilliseconds -gt 15000) {throw "Model picker did not open ($modelArgs)."}
        } while ($picker.MainWindowTitle -notlike '*TTS*')
        $children = @(Get-LaunchChildren $picker)
        if ($children.Count) {throw "Model picker started a child process: $($children.Name -join ',')."}
        if (!$picker.CloseMainWindow()) {throw "Model picker did not accept Close ($modelArgs)."}
        # Close during the initial SHA-256 inspection cancels it and keeps the
        # window open. Close the idle picker once the cancellation has settled.
        if (!$picker.WaitForExit(1000)) {
            $picker.Refresh()
            if (@(Get-LaunchChildren $picker).Count) {throw "Model picker started a child during inspection ($modelArgs)."}
            if (!$picker.HasExited) { [void]$picker.CloseMainWindow() }
        }
        if (!$picker.WaitForExit(10000)) {throw "Model picker did not exit ($modelArgs)."}
        if ($picker.ExitCode -ne 0) {throw "Model picker exit code $($picker.ExitCode) ($modelArgs)."}
    } finally {
        if (!$picker.HasExited) {Stop-Process -Id $picker.Id}
        $picker.Dispose()
    }
}
Write-Output 'PASS: Model picker opened and closed without a worker for all 14 languages, default and legacy --en.'
if (Compare-Object $before @(Get-FixtureHashes)) {throw 'Fixture files changed.'}
$metrics | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $root 'launch-results.json') -Encoding UTF8
$metrics | Format-Table
Write-Output "PASS: $Runs portable launches. $($before.Count) fixture files unchanged."
