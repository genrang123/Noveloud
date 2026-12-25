# Run from Windows PowerShell. No Rust toolchain, model files or network needed.
$ErrorActionPreference = 'Stop'
$runner = Join-Path $PSScriptRoot 'Invoke-HeavyCheck.ps1'
$root = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($root)
$first = $null
$second = $null
try {
    $first = Start-Job -ArgumentList $runner, $root -ScriptBlock {
        param($runner, $root)
        & $runner {
            [IO.File]::WriteAllText("$root/held", 'ready')
            while (!(Test-Path "$root/release")) { Start-Sleep -Milliseconds 100 }
            cmd.exe /d /c exit 7
        }
        if ($LASTEXITCODE -ne 7) { throw 'Lost command failure' }
    }
    $deadline = [datetime]::UtcNow.AddSeconds(30)
    while (!(Test-Path "$root/held")) {
        if ([datetime]::UtcNow -gt $deadline) { throw 'First check never started' }
        Start-Sleep -Milliseconds 100
    }
    $second = Start-Job -ArgumentList $runner, $root -ScriptBlock {
        param($runner, $root)
        & $runner {
            if (!(Test-Path "$root/release")) { throw 'Heavy checks overlapped' }
            [IO.File]::WriteAllText("$root/done", 'ok')
        }
        if ($LASTEXITCODE -ne 0) { throw 'Expected success' }
    }
    # The waiting message proves the second process reached the occupied mutex.
    while (!$second.ChildJobs[0].Information.Count) {
        if ($second.State -ne 'Running' -or [datetime]::UtcNow -gt $deadline) { throw 'Second check did not wait' }
        Start-Sleep -Milliseconds 100
    }
    [IO.File]::WriteAllText("$root/release", 'ok')
    if (@(Wait-Job -Job $first, $second -Timeout 30).Count -ne 2) { throw 'Slot was not released' }
    Receive-Job -Job $first, $second
    if (!(Test-Path "$root/done")) { throw 'Second check did not run' }
    'PASS concurrent shells, release after failure and exit codes'
} finally {
    foreach ($job in @($first, $second)) {
        if ($job) { Remove-Job -Job $job -Force }
    }
    Remove-Item -LiteralPath $root -Recurse -Force
}
