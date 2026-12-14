param([Parameter(Mandatory)][string]$PackageDirectory)

$ErrorActionPreference = 'Stop'
$app = Join-Path $PackageDirectory 'Rust Web Server.exe'
$process = Start-Process -FilePath $app -PassThru
try {
    if (-not $process.WaitForInputIdle(15000)) {
        throw 'The desktop application did not finish opening.'
    }

    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        $process.Refresh()
        if ($process.HasExited) { throw 'The desktop application exited during startup.' }
        if ($process.MainWindowTitle -eq 'Rust Web Server') { break }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    if ($process.MainWindowTitle -ne 'Rust Web Server') {
        throw 'The main server window was not found.'
    }


    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
    function Find-Control([string]$name, $type = [Windows.Automation.ControlType]::Button) {
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::NameProperty, $name)
        $controlType = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::ControlTypeProperty, $type)
        $item = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,
            [Windows.Automation.AndCondition]::new($condition, $controlType))
        if ($null -eq $item) { throw "Desktop control not found: $name" }
        return $item
    }
    function Invoke-Button([string]$name) {
        $button = Find-Control $name
        $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
    $site = Join-Path $env:RUNNER_TEMP ([Guid]::NewGuid().ToString())
    New-Item -ItemType Directory -Path $site | Out-Null
    Set-Content -LiteralPath (Join-Path $site 'index.php') -Value '<?php echo "desktop-fixture";' -Encoding ascii
    $editCondition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Edit)
    $emptyEdits = @(
        foreach ($edit in $window.FindAll([Windows.Automation.TreeScope]::Descendants, $editCondition)) {
            $value = $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
            if ($value.Current.Value -eq '') { $value }
        }
    )
    if ($emptyEdits.Count -ne 1) { throw "Expected one empty site folder field, found $($emptyEdits.Count)." }
    $emptyEdits[0].SetValue($site)
    Invoke-Button 'Sunucuyu başlat'
    $online = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        try {
            $response = Invoke-WebRequest -Uri 'http://127.0.0.1:8080/' -TimeoutSec 1
            $online = $response.Content -eq 'desktop-fixture'
        } catch {
            Start-Sleep -Milliseconds 200
        }
    } until ($online -or [DateTime]::UtcNow -gt $deadline)
    if (-not $online) { throw 'The desktop Start button did not serve the PHP fixture.' }
    Invoke-Button 'Sunucuyu durdur'
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 200
        try {
            $null = Invoke-WebRequest -Uri 'http://127.0.0.1:8080/' -TimeoutSec 1
            $online = $true
        } catch {
            $online = $false
        }
    } until (-not $online -or [DateTime]::UtcNow -gt $deadline)
    if ($online) { throw 'The desktop Stop button left PHP running.' }
    Remove-Item -LiteralPath $site -Recurse -Force

    if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(10000)) {
        throw 'The server window did not close normally.'
    }
    if ($process.ExitCode -ne 0) { throw "Unexpected desktop exit code: $($process.ExitCode)" }
} finally {
    if (-not $process.HasExited) { $process.Kill() }
    $process.Dispose()
}
