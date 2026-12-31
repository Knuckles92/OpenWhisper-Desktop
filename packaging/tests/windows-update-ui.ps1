# One native UI Automation action for windows-update.mjs. Only act on the
# installed OpenWhisper window on the disposable update-test runner.
param(
    [Parameter(Mandatory)][string]$Name,
    [ValidateSet('Wait', 'Press', 'Toggle')][string]$Action = 'Wait',
    [string]$Capture
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This test requires a disposable GitHub-hosted runner.'
}
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$exe = Join-Path $env:LOCALAPPDATA 'Programs\OpenWhisper-Rust\openwhisper.exe'
$condition = [Windows.Automation.PropertyCondition]::new(
    [Windows.Automation.AutomationElement]::NameProperty, $Name)
$deadline = [DateTime]::UtcNow.AddSeconds(90)
$lastWindow = $null
do {
    foreach ($process in Get-Process -Name openwhisper -ErrorAction SilentlyContinue) {
        if ($process.Path -ne $exe -or !$process.MainWindowHandle.ToInt64()) { continue }
        try {
            $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
            $lastWindow = $window
            $matchesByName = $window.FindAll([Windows.Automation.TreeScope]::Descendants, $condition)
            foreach ($element in $matchesByName) {
                # A label can occur both on a button and on its child text.
                $pattern = $null
                if ($Action -eq 'Press' -and !$element.TryGetCurrentPattern(
                    [Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) { continue }
                if ($Action -eq 'Toggle' -and !$element.TryGetCurrentPattern(
                    [Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) { continue }
                if ($Capture) {
                    Add-Type -AssemblyName System.Drawing
                    $rect = $window.Current.BoundingRectangle
                    $bitmap = [Drawing.Bitmap]::new([int]$rect.Width, [int]$rect.Height)
                    $graphics = [Drawing.Graphics]::FromImage($bitmap)
                    try {
                        $graphics.CopyFromScreen([int]$rect.X, [int]$rect.Y, 0, 0, $bitmap.Size)
                        $bitmap.Save($Capture, [Drawing.Imaging.ImageFormat]::Png)
                    } finally {
                        $graphics.Dispose()
                        $bitmap.Dispose()
                    }
                }
                if ($Action -eq 'Press') { $pattern.Invoke() }
                if ($Action -eq 'Toggle') { $pattern.Toggle() }
                Write-Output "PASS  $Action $Name on process $($process.Id)"
                exit 0
            }
        } catch [Windows.Automation.ElementNotAvailableException] {
            # Startup, modal transitions and restarts replace the accessibility tree.
        }
    }
    Start-Sleep -Milliseconds 300
} while ([DateTime]::UtcNow -lt $deadline)
if ($lastWindow) {
    $lastWindow.FindAll([Windows.Automation.TreeScope]::Descendants,
        [Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name }
}
throw "Timed out waiting for $Action on '$Name'."
