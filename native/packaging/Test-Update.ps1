[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ExpectedSha256,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{40}$')][string]$ExpectedSignerThumbprint,
    [Parameter(Mandatory)][version]$CurrentVersion,
    [Parameter(Mandatory)][version]$CandidateVersion,
    [switch]$ApplicationIdle
)
. "$PSScriptRoot/Common.ps1"
. "$PSScriptRoot/UpdatePolicy.ps1"

# The caller must obtain versions, hash and signer pin from an authenticated,
# independently trusted release record; never from the candidate's sidecar alone.
$path = (Resolve-Path -LiteralPath $Candidate).Path
$item = Get-Item -LiteralPath $path -Force
if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Update candidate is a reparse point.' }
# Hold a read-only, no-write/no-delete handle through verification to prevent a
# concurrent replacement from passing the checks. No update is executed here.
$guard = [IO.File]::Open($path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
try {
    Assert-X64Executable $path
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    $signer = if ($signature.SignerCertificate) { $signature.SignerCertificate.Thumbprint } else { '' }
    $actualVersion = (Get-Item -LiteralPath $path).VersionInfo.FileVersionRaw
    $processes = @(Get-Process -ErrorAction Stop | Where-Object { $_.ProcessName -in @('Noveloud', 'story-audiobook-native', 'reader-mcp') })
    $rejection = Get-UpdateRejection -ActualSha256 (Get-Sha256 $path) -ExpectedSha256 $ExpectedSha256 `
        -SignatureStatus ([string]$signature.Status) -ActualSigner $signer -ExpectedSigner $ExpectedSignerThumbprint `
        -CurrentVersion $CurrentVersion -CandidateVersion $CandidateVersion -ActualVersion $actualVersion `
        -ApplicationIdle ([bool]$ApplicationIdle) -RunningProcessCount $processes.Count
    if ($rejection) { throw "Update rejected: $rejection" }
    [pscustomobject]@{
        eligibleAtCheckTime = $true
        candidateVersion = $CandidateVersion.ToString()
        sha256 = Get-Sha256 $path
        signer = $signer
        action = 'verification only; no update applied'
    }
} finally { $guard.Dispose() }
