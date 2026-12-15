# Run only the isolated CUDA tests from a trusted local release test build.
[CmdletBinding()]
param([Parameter(Mandatory=$true)][string]$TestBinary)
$ErrorActionPreference = 'Stop'
$testExe = (Resolve-Path -LiteralPath $TestBinary).Path
if ([IO.Path]::GetFileName($testExe) -notmatch '^story_audiobook_native-[a-f0-9]+\.exe$') {
    throw 'Pass the Studio test executable printed by cargo test --release --no-run.'
}
function Get-BoardUsageMiB {
    $value = & nvidia-smi --id=0 --query-gpu=memory.used --format=csv,noheader,nounits
    if ($LASTEXITCODE -ne 0) { throw 'GPU measurement failed.' }
    return [int]$value
}
function Get-WorkerBytes([int]$Parent, [int]$Depth=0) {
    # Windows venv python.exe can launch a second interpreter process.
    [long]$total = 0
    if ($Depth -lt 4) {
        foreach ($child in (Get-CimInstance -ClassName Win32_Process -Filter "ParentProcessId=$Parent AND Name='python.exe'" -Property ProcessId,WorkingSetSize)) {
            $total += [long]$child.WorkingSetSize
            $total += Get-WorkerBytes $child.ProcessId ($Depth+1)
        }
    }
    return $total
}
foreach ($case in 'offline_cuda_worker','offline_omni_design_and_synthesis') {
    $before = Get-BoardUsageMiB
    $maxBoard = $before
    $maxHost = 0
    $maxWorker = 0
    $samples = 0
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $info = [Diagnostics.ProcessStartInfo]::new($testExe, "render_tests::$case --exact --ignored --nocapture")
    $info.UseShellExecute = $false
    $app = [Diagnostics.Process]::Start($info)
    try {
        while (!$app.HasExited) {
            $app.Refresh()
            $maxHost = [Math]::Max([long]$maxHost, [long]$app.WorkingSet64)
            $maxWorker = [Math]::Max([long]$maxWorker, [long](Get-WorkerBytes $app.Id))
            $maxBoard = [Math]::Max($maxBoard,(Get-BoardUsageMiB))
            $samples++
            Start-Sleep -Milliseconds 150
        }
        $app.WaitForExit()
        if ($app.ExitCode -ne 0 -or $maxWorker -le 0) {
            throw "Worker test or measurement failed for $case (exit=$($app.ExitCode), samples=$samples, bytes=$maxWorker)"
        }
        [pscustomobject]@{
            test = $case
            samples = $samples
            elapsed_s = [math]::Round($watch.Elapsed.TotalSeconds,2)
            host_peak_mib = [math]::Round($maxHost/1MB,2)
            python_tree_peak_mib = [math]::Round($maxWorker/1MB,2)
            gpu_board_before_mib = $before
            gpu_board_peak_mib = $maxBoard
        } | ConvertTo-Json -Compress
    } finally {
        $app.Dispose()
    }
}
