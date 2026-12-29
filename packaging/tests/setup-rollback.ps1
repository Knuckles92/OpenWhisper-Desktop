# Inspect only. Never run Setup, change a registry value or launch the payload.
[CmdletBinding()]
param([string]$StageDir)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$windows = Join-Path $PSScriptRoot '..\windows'
$installer = Get-Content -LiteralPath (Join-Path $windows 'OpenWhisper.iss') -Encoding UTF8 -Raw
$rollback = Get-Content -LiteralPath (Join-Path $windows 'SetupRollback.iss') -Encoding UTF8 -Raw
$allowed = @('openwhisper.exe', 'openwhisper-cli.exe', 'openwhisper-updater.exe', 'edition.json',
    'WebView2Loader.dll', 'THIRD-PARTY-NOTICES.txt', '.openwhisper-update.json')
$names = @{}
foreach ($definition in [regex]::Matches($installer, '(?m)^#define (\w+) "([^"]+)"')) {
    $names[$definition.Groups[1].Value] = $definition.Groups[2].Value
}
function Expand-SetupFilename([string]$Name) {
    if ($Name -match '^\{#(\w+)\}$') { return $names[$Matches[1]] }
    return $Name
}

$listed = [regex]::Matches($installer, '(?m)^Source: "\{#SourceDir\}\\([^"]+)"') |
    ForEach-Object { Expand-SetupFilename $_.Groups[1].Value }
$saved = [regex]::Matches($rollback, "(?m)^\s*\d+: Result := '([^']+)';") |
    Where-Object { $_.Groups[1].Value -notlike '*GetSHA256OfFile*' } |
    ForEach-Object { Expand-SetupFilename $_.Groups[1].Value }
if (Compare-Object -ReferenceObject $allowed -DifferenceObject $listed -SyncWindow 0) {
    throw 'The installer file list has diverged from the managed Windows runtime.'
}
if (Compare-Object -ReferenceObject ($allowed + '.openwhisper-update-complete') -DifferenceObject $saved -SyncWindow 0) {
    throw 'The rollback inventory must match the installer and include the native completion marker.'
}
if ($installer -match '(?m)^Type: files.*\*' -or $rollback -match '(?i)\bDelTree\(') {
    throw 'The runtime must never be removed by wildcard or recursive cleanup.'
}
if ($installer -notmatch '(?m)^Source: ".+\\\.openwhisper-update\.json".+AfterInstall: VerifyInstalledRuntime' -or
    $installer -match '(?m)^Root: (?![^\r\n]*BeforeInstall: RequireVerifiedRuntime)' -or
    $installer.IndexOf('CommitRuntime();') -gt $installer.IndexOf("if WizardIsTaskSelected('addtopath')")) {
    throw 'Installed runtime verification must precede registration and PATH changes.'
}
foreach ($required in @(
    'CheckSetupPath(RuntimeTarget)', 'CheckBackupContents()', 'RuntimeHash(BackupFile(RuntimeName(I))) <> OldHash',
    'PublishFile(Temporary, Target, 9)', 'SetSetupEnv(DataVariable, Profile)', "GetEnv(DataVariable) <> Profile",
    "'--verify-bundled-ui'", "'--update-health '", ' --update-health-file "', 'String(Response) <> Token',
    'ClearSetupEnv(DataVariable, 0)', 'SetSetupEnv(DataVariable, PreviousData)', 'procedure DeinitializeSetup()',
    "PublishFile(BackupFile('prepared'), BackupFile('installed'), 8)"
)) {
    if (-not $rollback.Contains($required)) { throw "Missing Setup protection $required" }
}
if ($StageDir) {
    $manifest = Get-Content -LiteralPath (Join-Path $StageDir '.openwhisper-update.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $actual = @(Get-ChildItem -LiteralPath $StageDir -Force)
    foreach ($file in $actual) {
        if ($file.PSIsContainer -or $file.Name -notin $allowed) { throw "Unexpected stage entry $($file.Name)" }
    }
    foreach ($name in $allowed) {
        if ($name -eq '.openwhisper-update.json') { continue }
        $path = Join-Path $StageDir $name
        if ($name -in @('WebView2Loader.dll', 'THIRD-PARTY-NOTICES.txt') -and
            -not (Test-Path -LiteralPath $path) -and $name -notin $manifest.files.PSObject.Properties.Name) { continue }
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $manifest.files.$name.sha256) {
            throw "The staged manifest does not describe $name"
        }
    }
}
Write-Output 'Setup runtime inventory, rollback and health checks passed source inspection.'
