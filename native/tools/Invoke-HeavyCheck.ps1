# Run one foreground command from a configured Windows PowerShell session.
# Example from native/  .\tools\Invoke-HeavyCheck.ps1 { cargo test --workspace --locked }
param([Parameter(Mandatory)][scriptblock]$Check)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# One slot per Windows session, including other worktrees and Cargo profiles.
$slot = [Threading.Mutex]::new($false, 'Local\Noveloud.HeavyCheck')
$held = $false
try {
    try {
        $held = $slot.WaitOne(0)
        if (!$held) {
            Write-Host 'Waiting for another Noveloud build or model check to finish...'
            while (!$held) { $held = $slot.WaitOne(1000) }
        }
    } catch [Threading.AbandonedMutexException] {
        # Windows transfers ownership to this waiter when the previous shell exits.
        $held = $true
    }
    # A pure PowerShell check may not set an exit code.
    $global:LASTEXITCODE = 0
    & $Check
    $code = $LASTEXITCODE
} finally {
    if ($held) { $slot.ReleaseMutex() }
    $slot.Dispose()
}
exit $code
