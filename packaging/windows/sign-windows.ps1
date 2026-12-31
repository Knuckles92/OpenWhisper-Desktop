<#
.SYNOPSIS
    Optional Authenticode signing and verification for RustyWhisper Windows artifacts.

.DESCRIPTION
    Supports three mutually exclusive signing configurations via environment variables:
      1. Certificate store thumbprint:
         OPENWHISPER_SIGN_CERT_SHA1  (40-hex SHA-1 thumbprint in CurrentUser\My or LocalMachine\My)
      2. PFX file (local builds):
         OPENWHISPER_SIGN_PFX        (path to .pfx file)
         OPENWHISPER_SIGN_PASS       (PFX password)
      3. Azure Trusted Signing:
         OPENWHISPER_SIGN_DLIB       (path to Azure.CodeSigning.Dlib.dll)
         OPENWHISPER_SIGN_METADATA   (path to metadata JSON; uses AZURE_TENANT_ID /
                                      AZURE_CLIENT_ID / AZURE_CLIENT_SECRET)

    Optional overrides:
      OPENWHISPER_SIGN_TIMESTAMP_URL  (default: http://timestamp.digicert.com, or
                                       http://timestamp.acs.microsoft.com for Trusted Signing)
      OPENWHISPER_SIGNTOOL            (explicit path to signtool.exe)

    When NO signing environment variables are set, signing cleanly skips with exit code 0
    and prints an informative message. Partial or conflicting configurations fail with a
    clear error so a release never ships unsigned unintentionally.

.PARAMETER Action
    Operation to perform:
      sign      - Sign the target files (cleanly skips when unsigned).
      verify    - Verify Authenticode signatures and optionally write windows-signing.json.
      inno-args - Print ISCC /DSignToolName and /S arguments (empty output when unsigned).
      status    - Print the active signing mode and exit 0.

.PARAMETER Files
    One or more file paths to sign or verify (required for sign and verify).

.PARAMETER ReportPath
    Output path for the JSON verification report (used by -Action verify).

.PARAMETER TimestampUrl
    Optional RFC 3161 timestamp server URL override.

.EXAMPLE
    .\packaging\windows\sign-windows.ps1 -Action sign -Files out\stage\win64\openwhisper.exe,out\stage\win64\openwhisper-cli.exe
.EXAMPLE
    .\packaging\windows\sign-windows.ps1 -Action verify -Files out\installer\RustyWhisper-Setup-0.1.0.exe -ReportPath out\installer\windows-signing.json
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('sign', 'verify', 'inno-args', 'status')]
    [string]$Action,

    [string[]]$Files = @(),

    [string]$ReportPath,

    [string]$TimestampUrl
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$DefaultTimestampUrl = 'http://timestamp.digicert.com'
$TrustedSigningTimestampUrl = 'http://timestamp.acs.microsoft.com'
$InnoSignToolName = 'openwhisper'

function Get-TrimmedEnv {
    param([Parameter(Mandatory)][string]$Name)
    $val = [Environment]::GetEnvironmentVariable($Name)
    if ($null -eq $val) { return '' }
    return $val.Trim()
}

function Get-SigningMode {
    $thumbprint = Get-TrimmedEnv 'OPENWHISPER_SIGN_CERT_SHA1'
    $pfx = Get-TrimmedEnv 'OPENWHISPER_SIGN_PFX'
    $pfxPass = Get-TrimmedEnv 'OPENWHISPER_SIGN_PASS'
    $dlib = Get-TrimmedEnv 'OPENWHISPER_SIGN_DLIB'
    $metadata = Get-TrimmedEnv 'OPENWHISPER_SIGN_METADATA'

    $modes = New-Object System.Collections.Generic.List[string]
    if ($thumbprint) {
        if ($thumbprint -notmatch '^[0-9A-Fa-f]{40}$') {
            throw "OPENWHISPER_SIGN_CERT_SHA1 must be a 40-digit hex SHA-1 thumbprint."
        }
        $modes.Add('certificate')
    }
    if ($pfx -or $pfxPass) {
        if (-not $pfx -or -not (Test-Path -LiteralPath $pfx -PathType Leaf)) {
            throw "OPENWHISPER_SIGN_PFX must name an existing PFX file."
        }
        $modes.Add('pfx')
    }
    if ($dlib -or $metadata) {
        if (-not $dlib -or -not (Test-Path -LiteralPath $dlib -PathType Leaf)) {
            throw "OPENWHISPER_SIGN_DLIB must name an existing Azure.CodeSigning.Dlib.dll file."
        }
        if (-not $metadata -or -not (Test-Path -LiteralPath $metadata -PathType Leaf)) {
            throw "OPENWHISPER_SIGN_METADATA must name an existing metadata JSON file."
        }
        $modes.Add('trusted-signing')
    }
    if ($modes.Count -gt 1) {
        throw "Configure exactly one Windows signing method, not: $($modes -join ', ')."
    }
    if ($modes.Count -eq 0) {
        return 'none'
    }
    return $modes[0]
}

function Resolve-TimestampUrl {
    param([Parameter(Mandatory)][string]$Mode)
    if ($TimestampUrl) { return $TimestampUrl.Trim() }
    $override = Get-TrimmedEnv 'OPENWHISPER_SIGN_TIMESTAMP_URL'
    if ($override) { return $override }
    if ($Mode -eq 'trusted-signing') { return $TrustedSigningTimestampUrl }
    return $DefaultTimestampUrl
}

function Find-SignTool {
    $explicit = Get-TrimmedEnv 'OPENWHISPER_SIGNTOOL'
    if ($explicit) {
        if (-not (Test-Path -LiteralPath $explicit -PathType Leaf)) {
            throw "OPENWHISPER_SIGNTOOL does not point to an existing signtool.exe: $explicit"
        }
        return $explicit
    }
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }

    $roots = @()
    if (${env:ProgramFiles(x86)}) { $roots += ${env:ProgramFiles(x86)} }
    if ($env:ProgramFiles) { $roots += $env:ProgramFiles }

    $candidates = @()
    foreach ($root in $roots) {
        $kitsBin = Join-Path $root 'Windows Kits\10\bin'
        if (Test-Path -LiteralPath $kitsBin -PathType Container) {
            $candidates += Get-ChildItem -LiteralPath $kitsBin -Recurse -File -Filter 'signtool.exe' -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' }
        }
    }
    if ($candidates.Count -eq 0) {
        throw 'signtool.exe not found. Install the Windows 10/11 SDK or set OPENWHISPER_SIGNTOOL.'
    }
    $best = $candidates | Sort-Object {
        $verDir = Split-Path (Split-Path $_.DirectoryName -Parent) -Leaf
        try { [version]$verDir } catch { [version]'0.0.0.0' }
    } -Descending | Select-Object -First 1
    return $best.FullName
}

function Get-SignArguments {
    param([Parameter(Mandatory)][string]$Mode)
    $tsUrl = Resolve-TimestampUrl -Mode $Mode
    $args = @('sign', '/fd', 'SHA256', '/tr', $tsUrl, '/td', 'SHA256')
    switch ($Mode) {
        'certificate' {
            $args += @('/sha1', (Get-TrimmedEnv 'OPENWHISPER_SIGN_CERT_SHA1'))
        }
        'pfx' {
            $args += @('/f', (Get-TrimmedEnv 'OPENWHISPER_SIGN_PFX'), '/p', [Environment]::GetEnvironmentVariable('OPENWHISPER_SIGN_PASS'))
        }
        'trusted-signing' {
            $args += @('/dlib', (Get-TrimmedEnv 'OPENWHISPER_SIGN_DLIB'), '/dmdf', (Get-TrimmedEnv 'OPENWHISPER_SIGN_METADATA'))
        }
        default {
            throw "Cannot build sign arguments for mode '$Mode'"
        }
    }
    return $args
}

function ConvertTo-InnoLiteral {
    param([Parameter(Mandatory)][string]$Value)
    return $Value.Replace('$', '$$')
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Content
    )
    $parent = Split-Path -Path $Path -Parent
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    $normalized = $Content -replace "`r`n", "`n"
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($Path, $normalized, $encoding)
}

$Mode = Get-SigningMode

switch ($Action) {
    'status' {
        if ($Mode -eq 'none') {
            Write-Host 'Windows code signing: unsigned (no OPENWHISPER_SIGN_* environment variables configured).'
        } else {
            Write-Host "Windows code signing: enabled ($Mode, timestamp $(Resolve-TimestampUrl -Mode $Mode))."
        }
        exit 0
    }

    'inno-args' {
        if ($Mode -eq 'none') {
            exit 0
        }
        $signTool = Find-SignTool
        $parts = New-Object System.Collections.Generic.List[string]
        $parts.Add("`$q$(ConvertTo-InnoLiteral $signTool)`$q")
        foreach ($arg in (Get-SignArguments -Mode $Mode)) {
            $lit = ConvertTo-InnoLiteral $arg
            if ($arg.Contains(' ')) {
                $parts.Add("`$q$lit`$q")
            } else {
                $parts.Add($lit)
            }
        }
        $parts.Add('$f')
        Write-Output "/DSignToolName=$InnoSignToolName"
        Write-Output "/S$InnoSignToolName=$($parts -join ' ')"
        exit 0
    }

    'sign' {
        if ($Files.Count -eq 0) {
            throw 'Provide one or more file paths via -Files for -Action sign.'
        }
        foreach ($file in $Files) {
            if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
                throw "File to sign does not exist: $file"
            }
        }
        if ($Mode -eq 'none') {
            Write-Host 'Skipping Windows Authenticode signing: no OPENWHISPER_SIGN_* certificate variables are set.' -ForegroundColor Yellow
            exit 0
        }
        $signTool = Find-SignTool
        $signArgs = @(Get-SignArguments -Mode $Mode) + $Files
        Write-Host "Signing $($Files.Count) file(s) with $Mode..." -ForegroundColor Cyan
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & $signTool @signArgs
            if ($LASTEXITCODE -ne 0) {
                throw "signtool sign failed with exit code $LASTEXITCODE"
            }
        } finally {
            $ErrorActionPreference = $prevPref
        }
        Write-Host 'Authenticode signing succeeded.' -ForegroundColor Green
        exit 0
    }

    'verify' {
        if ($Files.Count -eq 0) {
            throw 'Provide one or more file paths via -Files for -Action verify.'
        }
        $signTool = if ($Mode -ne 'none') { Find-SignTool } else { $null }
        $inspections = New-Object System.Collections.Generic.List[object]
        $thumbprints = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)

        foreach ($file in $Files) {
            if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
                throw "File to verify does not exist: $file"
            }
            $item = Get-Item -LiteralPath $file
            $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName).Hash.ToLowerInvariant()
            $sig = Get-AuthenticodeSignature -LiteralPath $item.FullName
            $status = $sig.Status.ToString()
            $subject = if ($sig.SignerCertificate) { $sig.SignerCertificate.Subject } else { $null }
            $thumb = if ($sig.SignerCertificate) { $sig.SignerCertificate.Thumbprint } else { $null }
            $timestamped = ($null -ne $sig.TimeStamperCertificate)

            $signToolOk = $false
            if ($Mode -ne 'none') {
                $prevPref = $ErrorActionPreference
                $ErrorActionPreference = 'Continue'
                try {
                    & $signTool verify /pa /tw $item.FullName | Out-Null
                    $signToolOk = ($LASTEXITCODE -eq 0)
                } finally {
                    $ErrorActionPreference = $prevPref
                }
            }

            if ($Mode -eq 'none') {
                if ($status -ne 'NotSigned') {
                    throw "Signing is not configured, but $($item.Name) carries a signature ($status)."
                }
            } else {
                if ($status -ne 'Valid' -or -not $signToolOk) {
                    throw "$($item.Name) does not have a valid Authenticode signature (status: $status)."
                }
                if (-not $timestamped) {
                    throw "$($item.Name) is signed without an RFC 3161 timestamp."
                }
                if ($thumb) { [void]$thumbprints.Add($thumb) }
            }

            $inspections.Add([ordered]@{
                name              = $item.Name
                sha256            = $hash
                status            = $status
                signer_subject    = $subject
                signer_thumbprint = $thumb
                timestamped       = $timestamped
            })
        }

        if ($Mode -ne 'none') {
            if ($thumbprints.Count -ne 1) {
                throw 'Signed files do not all share the same signing certificate thumbprint.'
            }
            if ($Mode -eq 'certificate') {
                $expectedThumb = (Get-TrimmedEnv 'OPENWHISPER_SIGN_CERT_SHA1').ToUpperInvariant()
                $actualThumb = ($thumbprints | Select-Object -First 1).ToUpperInvariant()
                if ($actualThumb -ne $expectedThumb) {
                    throw "Signed files use certificate $actualThumb, expected $expectedThumb."
                }
            }
        }

        $methodLabel = if ($Mode -eq 'none') { $null } elseif ($Mode -eq 'trusted-signing') { 'trusted-signing' } else { 'certificate' }
        $report = [ordered]@{
            schema_version    = 1
            signed            = ($Mode -ne 'none')
            method            = $methodLabel
            signer_subject    = if ($Mode -ne 'none') { $inspections[0].signer_subject } else { $null }
            signer_thumbprint = if ($Mode -ne 'none') { $inspections[0].signer_thumbprint } else { $null }
            files             = @($inspections.ToArray())
        }

        if ($ReportPath) {
            $json = ($report | ConvertTo-Json -Depth 6) + "`n"
            Write-Utf8NoBom -Path $ReportPath -Content $json
            Write-Host "Wrote signing report: $ReportPath"
        }

        if ($report.signed) {
            Write-Host "Windows executables and installer: signed ($($report.method), $($report.signer_subject))." -ForegroundColor Green
        } else {
            Write-Host 'Windows executables and installer: unsigned (signing skipped; SmartScreen will warn on first run).' -ForegroundColor Yellow
        }
        exit 0
    }
}
