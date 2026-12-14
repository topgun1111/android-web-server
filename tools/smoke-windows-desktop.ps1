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

    if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(10000)) {
        throw 'The server window did not close normally.'
    }
    if ($process.ExitCode -ne 0) { throw "Unexpected desktop exit code: $($process.ExitCode)" }
} finally {
    if (-not $process.HasExited) { $process.Kill() }
    $process.Dispose()
}
