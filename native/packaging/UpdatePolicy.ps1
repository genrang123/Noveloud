Set-StrictMode -Version Latest

# Pure policy for focused regression tests; Test-Update.ps1 obtains these facts
# from the actual file/OS and does not accept caller-supplied signature facts.
function Get-UpdateRejection {
    param(
        [string]$ActualSha256,
        [string]$ExpectedSha256,
        [string]$SignatureStatus,
        [string]$ActualSigner,
        [string]$ExpectedSigner,
        [version]$CurrentVersion,
        [version]$CandidateVersion,
        [version]$ActualVersion,
        [bool]$ApplicationIdle,
        [int]$RunningProcessCount
    )
    if (-not $ApplicationIdle -or $RunningProcessCount -ne 0) { return 'application or tasks are not confirmed idle' }
    if ($CandidateVersion -le $CurrentVersion) { return 'candidate is not newer than the installed version' }
    if (-not $ActualVersion -or $ActualVersion -ne $CandidateVersion) { return 'embedded file version does not match the trusted release version' }
    if ($ExpectedSha256 -notmatch '^[a-fA-F0-9]{64}$' -or $ActualSha256 -ine $ExpectedSha256) { return 'SHA-256 mismatch' }
    if ($SignatureStatus -ne 'Valid') { return 'Authenticode signature is not valid' }
    if ($ExpectedSigner -notmatch '^[a-fA-F0-9]{40}$' -or $ActualSigner -ine $ExpectedSigner) { return 'publisher certificate does not match the trusted pin' }
    return ''
}
