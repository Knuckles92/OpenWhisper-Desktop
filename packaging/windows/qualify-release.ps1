<#
.SYNOPSIS
    Generate and verify BUILD-METADATA.json, SHA256SUMS, and staged Windows archive layout.

.DESCRIPTION
    Operates in two modes:
      Default (generate + verify):
        1. Validates the staged directory layout (if -StageDir is supplied or exists) and
           verifies .openwhisper-update.json digests against staged files.
        2. Validates OpenWhisper-<ver>-win64.zip layout and embedded .openwhisper-update.json
           manifest when present in -OutputDir.
        3. Writes BUILD-METADATA.json (schema v1) and SHA256SUMS into -OutputDir.
        4. Re-runs verification over the written candidate directory before returning.

      Verify-only (-VerifyOnly):
        Validates an existing release candidate directory's SHA256SUMS, BUILD-METADATA.json,
        signing record, archive layout, and optional commit/run/signing requirements without
        modifying any files.

.PARAMETER OutputDir
    Release candidate directory holding installers/archives (default: out\installer).

.PARAMETER StageDir
    Optional staged Windows directory to verify (default: out\stage\win64 when present).

.PARAMETER Version
    Product version X.Y.Z. Defaults to [workspace.package].version in root Cargo.toml.

.PARAMETER Commit
    40-character lowercase Git commit SHA. Auto-detected via git rev-parse HEAD when omitted.

.PARAMETER SigningReport
    Optional path to windows-signing.json written by sign-windows.ps1 -Action verify.

.PARAMETER SourceQualification
    Whether full CI passed on this commit ('passed' or 'not-run'; default: 'not-run').

.PARAMETER VerifyOnly
    Verify an existing candidate directory without rewriting BUILD-METADATA.json or SHA256SUMS.

.PARAMETER RequireWindowsSigned
    Fail verification if BUILD-METADATA.json reports windows_signed = false.

.PARAMETER RequireSourceQualification
    Fail verification if BUILD-METADATA.json does not report source_qualification = 'passed'.

.PARAMETER ExpectedCommit
    When verifying, fail unless BUILD-METADATA.json commit_sha matches this value.

.PARAMETER ExpectedRunId
    When verifying, fail unless BUILD-METADATA.json workflow_run_id matches this value.

.EXAMPLE
    .\packaging\windows\qualify-release.ps1 -OutputDir out\installer -StageDir out\stage\win64 -Version 0.1.0
.EXAMPLE
    .\packaging\windows\qualify-release.ps1 -VerifyOnly -OutputDir release -RequireSourceQualification
#>
[CmdletBinding()]
param(
    [string]$OutputDir,
    [string]$StageDir,
    [string]$Version,
    [ValidateSet('full', 'client')][string]$Edition,
    [string]$Commit,
    [string]$SigningReport,
    [ValidateSet('passed', 'not-run')]
    [string]$SourceQualification = 'not-run',
    [switch]$VerifyOnly,
    [switch]$RequireWindowsSigned,
    [switch]$RequireSourceQualification,
    [string]$ExpectedCommit,
    [string]$ExpectedRunId
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$MetadataSchemaVersion = 1
$MetadataFileName = 'BUILD-METADATA.json'
$ChecksumsFileName = 'SHA256SUMS'

function Write-Step {
    param([Parameter(Mandatory)][string]$Message)
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Content
    )
    $normalized = $Content -replace "`r`n", "`n"
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($Path, $normalized, $encoding)
}

function Get-FileSha256 {
    param([Parameter(Mandatory)][string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Get-WorkspaceVersion {
    param([Parameter(Mandatory)][string]$CargoTomlPath)
    $inWorkspacePackage = $false
    foreach ($line in Get-Content -LiteralPath $CargoTomlPath -Encoding UTF8) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(.+)\]$') {
            $inWorkspacePackage = ($Matches[1].Trim() -eq 'workspace.package')
            continue
        }
        if ($inWorkspacePackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not read [workspace.package] version from $CargoTomlPath"
}

function Test-SafeRelativeEntry {
    param([Parameter(Mandatory)][string]$EntryPath)
    if ([string]::IsNullOrWhiteSpace($EntryPath)) { return $false }
    if ($EntryPath.StartsWith('/') -or $EntryPath.StartsWith('\')) { return $false }
    if ($EntryPath -match '^[A-Za-z]:') { return $false }
    if ($EntryPath.Contains('\')) { return $false }
    $parts = $EntryPath.Split('/')
    foreach ($part in $parts) {
        if ($part -eq '' -or $part -eq '.' -or $part -eq '..') {
            return $false
        }
    }
    return $true
}

function Test-Edition($manifest, $marker) {
    if ($manifest.schema_version -ne 1 -or $manifest.edition -cne $Edition -or
        $marker.schema_version -ne 1 -or $marker.edition -cne $Edition -or
        -not $manifest.files.PSObject.Properties['edition.json']) {
        throw "Package manifest and edition.json must both identify the $Edition edition"
    }
}

function Test-StageLayout {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$ExpectedVersion
    )
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "Staging directory does not exist: $Path"
    }
    foreach ($required in @('openwhisper.exe', 'openwhisper-cli.exe', 'openwhisper-updater.exe', 'edition.json', '.openwhisper-update.json')) {
        if (-not (Test-Path -LiteralPath (Join-Path $Path $required) -PathType Leaf)) {
            throw "Staged layout missing required file '$required' in $Path"
        }
    }
    $debugDlls = @(Get-ChildItem -LiteralPath $Path -Recurse -File -Filter '*.dll' -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^(vcruntime\d+.*d|msvcp\d+.*d|ucrtbased|concrt\d+d)\.dll$' })
    if ($debugDlls.Count -gt 0) {
        throw "Staged layout contains debug CRT DLLs: $(($debugDlls | ForEach-Object Name) -join ', ')"
    }

    $manifestPath = Join-Path $Path '.openwhisper-update.json'
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $marker = Get-Content -LiteralPath (Join-Path $Path 'edition.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    Test-Edition $manifest $marker
    if ($manifest.schema_version -ne 1) {
        throw "Unsupported .openwhisper-update.json schema_version: $($manifest.schema_version)"
    }
    if ($manifest.product -ne 'OpenWhisper') {
        throw "Unexpected manifest product '$($manifest.product)' (expected 'OpenWhisper')"
    }
    if ($manifest.app_id -ne '{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}') {
        throw "Unexpected manifest app_id '$($manifest.app_id)'"
    }
    if ($manifest.architecture -ne 'win64') {
        throw "Unexpected manifest architecture '$($manifest.architecture)' (expected 'win64')"
    }
    if ($ExpectedVersion -and $manifest.version -ne $ExpectedVersion) {
        throw "Manifest version '$($manifest.version)' does not match expected version '$ExpectedVersion'"
    }

    $stagePrefix = $Path.TrimEnd('\') + '\'
    $actualFiles = @{}
    foreach ($file in (Get-ChildItem -LiteralPath $Path -Recurse -File)) {
        $rel = $file.FullName.Substring($stagePrefix.Length).Replace('\', '/')
        if ($rel -eq '.openwhisper-update.json') { continue }
        $actualFiles[$rel] = $file.FullName
    }

    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
    foreach ($prop in $manifest.files.PSObject.Properties) {
        $entryPath = [string]$prop.Name
        $entry = $prop.Value
        if (-not (Test-SafeRelativeEntry -EntryPath $entryPath)) {
            throw "Manifest contains unsafe relative path: '$entryPath'"
        }
        if (-not $seen.Add($entryPath)) {
            throw "Manifest contains duplicate entry: '$entryPath'"
        }
        if (-not $actualFiles.ContainsKey($entryPath)) {
            throw "Manifest lists missing staged file: '$entryPath'"
        }
        $actualSize = (Get-Item -LiteralPath $actualFiles[$entryPath]).Length
        if ($actualSize -ne [int64]$entry.size) {
            throw "Manifest size mismatch for '$entryPath' (expected $($entry.size), got $actualSize)"
        }
        $actualHash = Get-FileSha256 -Path $actualFiles[$entryPath]
        if ($actualHash -ne $entry.sha256) {
            throw "Manifest SHA-256 mismatch for '$entryPath'"
        }
    }
    foreach ($rel in $actualFiles.Keys) {
        if (-not $seen.Contains($rel)) {
            throw "Staged file not listed in .openwhisper-update.json: '$rel'"
        }
    }
    Write-Host "    stage layout verified ($($seen.Count) manifest files)"
}

function Test-Win64ArchiveLayout {
    param(
        [Parameter(Mandatory)][string]$ArchivePath,
        [string]$ExpectedVersion
    )
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
    try {
        $entries = @{}
        foreach ($entry in $zip.Entries) {
            if ($entry.FullName.EndsWith('/')) { continue }
            if (-not (Test-SafeRelativeEntry -EntryPath $entry.FullName)) {
                throw "Archive $(Split-Path $ArchivePath -Leaf) contains unsafe member path: '$($entry.FullName)'"
            }
            if ($entries.ContainsKey($entry.FullName)) {
                throw "Archive $(Split-Path $ArchivePath -Leaf) contains duplicate member: '$($entry.FullName)'"
            }
            $entries[$entry.FullName] = $entry
        }
        foreach ($required in @('openwhisper.exe', 'openwhisper-cli.exe', 'openwhisper-updater.exe', 'edition.json', '.openwhisper-update.json')) {
            if (-not $entries.ContainsKey($required)) {
                throw "Archive $(Split-Path $ArchivePath -Leaf) is missing required member '$required'"
            }
        }
        $reader = New-Object System.IO.StreamReader($entries['.openwhisper-update.json'].Open(), [Text.Encoding]::UTF8)
        try {
            $manifest = $reader.ReadToEnd() | ConvertFrom-Json
        } finally {
            $reader.Dispose()
        }
        $reader = New-Object System.IO.StreamReader($entries['edition.json'].Open(), [Text.Encoding]::UTF8)
        try {
            $marker = $reader.ReadToEnd() | ConvertFrom-Json
        } finally {
            $reader.Dispose()
        }
        Test-Edition $manifest $marker
        if ($manifest.app_id -ne '{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}') {
            throw "Archive manifest has unexpected app_id '$($manifest.app_id)'"
        }
        if ($manifest.architecture -ne 'win64') {
            throw "Archive manifest has unexpected architecture '$($manifest.architecture)'"
        }
        if ($ExpectedVersion -and $manifest.version -ne $ExpectedVersion) {
            throw "Archive manifest version '$($manifest.version)' does not match expected '$ExpectedVersion'"
        }
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            $listed = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
            foreach ($prop in $manifest.files.PSObject.Properties) {
                $itemPath = [string]$prop.Name
                $item = $prop.Value
                if (-not $listed.Add($itemPath)) {
                    throw "Archive manifest has duplicate file entry '$itemPath'"
                }
                if (-not $entries.ContainsKey($itemPath)) {
                    throw "Archive manifest references missing member '$itemPath'"
                }
                if ([int64]$entries[$itemPath].Length -ne [int64]$item.size) {
                    throw "Archive size mismatch for member '$itemPath' (expected $($item.size), got $($entries[$itemPath].Length))"
                }
                $stream = $entries[$itemPath].Open()
                try {
                    $digestBytes = $sha.ComputeHash($stream)
                    $digest = ([BitConverter]::ToString($digestBytes)).Replace('-', '').ToLowerInvariant()
                } finally {
                    $stream.Dispose()
                }
                if ($digest -ne $item.sha256) {
                    throw "Archive SHA-256 mismatch for member '$itemPath'"
                }
            }
            foreach ($name in $entries.Keys) {
                if ($name -eq '.openwhisper-update.json') { continue }
                if (-not $listed.Contains($name)) {
                    throw "Archive contains member not listed in .openwhisper-update.json: '$name'"
                }
            }
        } finally {
            $sha.Dispose()
        }
        Write-Host "    archive layout verified ($(Split-Path $ArchivePath -Leaf), $($entries.Count) members)"
    } finally {
        $zip.Dispose()
    }
}

function Test-ReleaseCandidate {
    param(
        [Parameter(Mandatory)][string]$Directory,
        [switch]$CheckSigned,
        [switch]$CheckSourceQual,
        [string]$CommitExpected,
        [string]$RunExpected
    )
    $checksumsPath = Join-Path $Directory $ChecksumsFileName
    $metadataPath = Join-Path $Directory $MetadataFileName
    if (-not (Test-Path -LiteralPath $checksumsPath -PathType Leaf)) {
        throw "Missing $ChecksumsFileName in $Directory"
    }
    if (-not (Test-Path -LiteralPath $metadataPath -PathType Leaf)) {
        throw "Missing $MetadataFileName in $Directory"
    }

    $hashes = @{}
    foreach ($line in (Get-Content -LiteralPath $checksumsPath -Encoding UTF8)) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') {
            throw "Malformed line in ${ChecksumsFileName}: '$line'"
        }
        $digest = $Matches[1]
        $name = $Matches[2]
        if ($name.Contains('/') -or $name.Contains('\') -or $name -eq '..') {
            throw "Unsafe filename in ${ChecksumsFileName}: '$name'"
        }
        if ($hashes.ContainsKey($name)) {
            throw "Duplicate entry in ${ChecksumsFileName}: '$name'"
        }
        $target = Join-Path $Directory $name
        if (-not (Test-Path -LiteralPath $target -PathType Leaf)) {
            throw "Checksummed file missing from candidate directory: '$name'"
        }
        $actual = Get-FileSha256 -Path $target
        if ($actual -ne $digest) {
            throw "SHA-256 mismatch for '$name' (expected $digest, got $actual)"
        }
        $hashes[$name] = $digest
    }

    if (-not $hashes.ContainsKey($MetadataFileName)) {
        throw "$MetadataFileName is not listed in $ChecksumsFileName"
    }

    # Ensure every file in the candidate folder (besides SHA256SUMS itself) is checksummed.
    foreach ($file in (Get-ChildItem -LiteralPath $Directory -File)) {
        if ($file.Name -eq $ChecksumsFileName) { continue }
        if (-not $hashes.ContainsKey($file.Name)) {
            throw "Unverified file present in candidate directory: '$($file.Name)'"
        }
    }

    $meta = Get-Content -LiteralPath $metadataPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($meta.schema_version -ne $MetadataSchemaVersion) {
        throw "Unsupported BUILD-METADATA.json schema_version: $($meta.schema_version)"
    }
    if ($meta.edition -cne $Edition) {
        throw "Expected $Edition edition, found '$($meta.edition)'"
    }
    if ($meta.product -ne 'OpenWhisper') {
        throw "Unexpected BUILD-METADATA.json product: '$($meta.product)'"
    }
    if (-not ($meta.version -match '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$')) {
        throw "Invalid BUILD-METADATA.json version: '$($meta.version)'"
    }
    if ($meta.commit_sha -and ($meta.commit_sha -notmatch '^[0-9a-f]{40}$')) {
        throw "Invalid BUILD-METADATA.json commit_sha: '$($meta.commit_sha)'"
    }
    if ($meta.source_qualification -notin @('passed', 'not-run')) {
        throw "Invalid BUILD-METADATA.json source_qualification: '$($meta.source_qualification)'"
    }
    if ($CommitExpected -and $meta.commit_sha -ne $CommitExpected) {
        throw "Candidate commit '$($meta.commit_sha)' does not match expected '$CommitExpected'"
    }
    if ($RunExpected) {
        $runProp = $meta.PSObject.Properties['workflow_run_id']
        if (-not $runProp -or "$($runProp.Value)" -ne $RunExpected) {
            throw "Candidate workflow_run_id does not match expected '$RunExpected'"
        }
    }
    if ($CheckSourceQual -and $meta.source_qualification -ne 'passed') {
        throw "Candidate source_qualification is '$($meta.source_qualification)', expected 'passed'"
    }
    if ($CheckSigned -and -not $meta.windows_signed) {
        throw 'Windows build is unsigned, but -RequireWindowsSigned was specified.'
    }

    $winZip = Join-Path $Directory "$ArtifactPrefix-$($meta.version)-win64.zip"
    foreach ($archive in Get-ChildItem -LiteralPath $Directory -File -Filter 'OpenWhisper-*-win64.zip') {
        if ($archive.Name -cne (Split-Path $winZip -Leaf)) {
            throw "Unexpected archive for $Edition edition and version $($meta.version): $($archive.Name)"
        }
    }
    if (Test-Path -LiteralPath $winZip -PathType Leaf) {
        Test-Win64ArchiveLayout -ArchivePath $winZip -ExpectedVersion $meta.version
    }

    Write-Host "    verified $($hashes.Count) checksummed file(s) and $MetadataFileName (v$($meta.version))" -ForegroundColor Green
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$OutRoot = Join-Path $RepoRoot 'out'
if (-not $OutputDir) { $OutputDir = Join-Path $OutRoot 'installer' }
$OutputDir = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $OutputDir))

if (-not $Edition) {
    if ($VerifyOnly) {
        $candidate = Get-Content -LiteralPath (Join-Path $OutputDir $MetadataFileName) -Raw -Encoding UTF8 | ConvertFrom-Json
        $Edition = $candidate.edition
    } else {
        $Edition = 'full'
    }
}
$Edition = $Edition.ToLowerInvariant()
$ArtifactPrefix = if ($Edition -eq 'client') { 'OpenWhisper-Client' } else { 'OpenWhisper' }

if ($VerifyOnly) {
    Write-Step "Verifying release candidate in $OutputDir"
    if ($StageDir) {
        $resolvedStage = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $StageDir))
        Test-StageLayout -Path $resolvedStage -ExpectedVersion $Version
    }
    Test-ReleaseCandidate `
        -Directory $OutputDir `
        -CheckSigned:$RequireWindowsSigned `
        -CheckSourceQual:$RequireSourceQualification `
        -CommitExpected $ExpectedCommit `
        -RunExpected $ExpectedRunId
    exit 0
}

if (-not $Version) {
    $Version = Get-WorkspaceVersion -CargoTomlPath (Join-Path $RepoRoot 'Cargo.toml')
}
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
    throw "Invalid version '$Version'"
}

if (-not $Commit -and (Get-Command git -ErrorAction SilentlyContinue)) {
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $gitSha = (& git -C $RepoRoot rev-parse HEAD 2>$null | Out-String).Trim()
        if ($LASTEXITCODE -eq 0 -and $gitSha -match '^[0-9a-f]{40}$') {
            $Commit = $gitSha
        }
    } finally {
        $ErrorActionPreference = $prevPref
    }
}
if ($Commit -and ($Commit -notmatch '^[0-9a-f]{40}$')) {
    throw "Commit must be a 40-digit lowercase hex SHA-1, got '$Commit'"
}

if (-not (Test-Path -LiteralPath $OutputDir -PathType Container)) {
    throw "Release candidate output directory does not exist: $OutputDir"
}

if (-not $StageDir) {
    $defaultStage = Join-Path $OutRoot 'stage\win64'
    if (Test-Path -LiteralPath $defaultStage -PathType Container) {
        $StageDir = $defaultStage
    }
}

Write-Step "Qualifying OpenWhisper $Version release candidate"
if ($StageDir) {
    $resolvedStage = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $StageDir))
    Test-StageLayout -Path $resolvedStage -ExpectedVersion $Version
}

$WinZipPath = Join-Path $OutputDir "$ArtifactPrefix-$Version-win64.zip"
if (Test-Path -LiteralPath $WinZipPath -PathType Leaf) {
    Test-Win64ArchiveLayout -ArchivePath $WinZipPath -ExpectedVersion $Version
}

$WindowsSigned = $false
$WindowsSigningInfo = $null
if (-not $SigningReport) {
    $candidateSigning = Join-Path $OutputDir 'windows-signing.json'
    if (Test-Path -LiteralPath $candidateSigning -PathType Leaf) {
        $SigningReport = $candidateSigning
    }
}
if ($SigningReport) {
    $resolvedSigning = [IO.Path]::GetFullPath([IO.Path]::Combine($RepoRoot, $SigningReport))
    if (-not (Test-Path -LiteralPath $resolvedSigning -PathType Leaf)) {
        throw "Signing report not found: $resolvedSigning"
    }
    $sigData = Get-Content -LiteralPath $resolvedSigning -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($sigData.schema_version -ne 1) {
        throw "Unsupported signing report schema_version: $($sigData.schema_version)"
    }
    $WindowsSigned = [bool]$sigData.signed
    if ($WindowsSigned) {
        $WindowsSigningInfo = [ordered]@{
            method            = $sigData.method
            signer_subject    = $sigData.signer_subject
            signer_thumbprint = $sigData.signer_thumbprint
        }
    }
}

$BuiltAtUtc = if ($env:SOURCE_DATE_EPOCH -and $env:SOURCE_DATE_EPOCH -match '^\d+$') {
    [DateTimeOffset]::FromUnixTimeSeconds([int64]$env:SOURCE_DATE_EPOCH).UtcDateTime.ToString('yyyy-MM-ddTHH:mm:ssZ')
} else {
    [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
}

$ArtifactFiles = @(Get-ChildItem -LiteralPath $OutputDir -File |
    Where-Object { $_.Name -notin @($MetadataFileName, $ChecksumsFileName) } |
    Sort-Object Name)
if ($ArtifactFiles.Count -eq 0) {
    throw "No release artifacts found in $OutputDir"
}

$ArtifactList = @($ArtifactFiles | ForEach-Object {
    [ordered]@{
        name   = $_.Name
        size   = [int64]$_.Length
        sha256 = (Get-FileSha256 -Path $_.FullName)
    }
})

$Metadata = [ordered]@{
    schema_version       = $MetadataSchemaVersion
    edition              = $Edition
    product              = 'OpenWhisper'
    version              = $Version
    commit_sha           = $Commit
    built_at_utc         = $BuiltAtUtc
    source_qualification = $SourceQualification
    windows_signed       = $WindowsSigned
    artifacts            = $ArtifactList
}
if ($WindowsSigningInfo) {
    $Metadata['windows_signing'] = $WindowsSigningInfo
}
if ($env:GITHUB_ACTIONS -eq 'true') {
    if ($env:GITHUB_REF) { $Metadata['source_ref'] = $env:GITHUB_REF }
    if ($env:GITHUB_REPOSITORY) { $Metadata['repository'] = $env:GITHUB_REPOSITORY }
    if ($env:GITHUB_RUN_ID -match '^\d+$') { $Metadata['workflow_run_id'] = [int64]$env:GITHUB_RUN_ID }
    if ($env:GITHUB_RUN_ATTEMPT -match '^\d+$') { $Metadata['workflow_run_attempt'] = [int64]$env:GITHUB_RUN_ATTEMPT }
    if ($env:GITHUB_SERVER_URL -and $env:GITHUB_REPOSITORY -and $env:GITHUB_RUN_ID) {
        $Metadata['workflow_run_url'] = "$($env:GITHUB_SERVER_URL)/$($env:GITHUB_REPOSITORY)/actions/runs/$($env:GITHUB_RUN_ID)"
    }
}

$MetadataPath = Join-Path $OutputDir $MetadataFileName
Write-Utf8NoBom -Path $MetadataPath -Content (($Metadata | ConvertTo-Json -Depth 6) + "`n")
Write-Host "    wrote $MetadataPath"

$ChecksumsPath = Join-Path $OutputDir $ChecksumsFileName
$ChecksumTargets = @(Get-ChildItem -LiteralPath $OutputDir -File |
    Where-Object { $_.Name -ne $ChecksumsFileName } |
    Sort-Object Name)
$Lines = foreach ($file in $ChecksumTargets) {
    "$(Get-FileSha256 -Path $file.FullName)  $($file.Name)"
}
Write-Utf8NoBom -Path $ChecksumsPath -Content (($Lines -join "`n") + "`n")
Write-Host "    wrote $ChecksumsPath ($($ChecksumTargets.Count) entries)"

Test-ReleaseCandidate `
    -Directory $OutputDir `
    -CheckSigned:$RequireWindowsSigned `
    -CheckSourceQual:$RequireSourceQualification `
    -CommitExpected $ExpectedCommit `
    -RunExpected $ExpectedRunId
