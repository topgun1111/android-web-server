param([Parameter(Mandatory)][string]$PackageDirectory)

$ErrorActionPreference = 'Stop'
$app = Join-Path $PackageDirectory 'Rust Web Server Advanced.exe'
$registry = 'HKCU:\Software\Rust Web Server Advanced'
$settings = Get-ItemProperty -LiteralPath $registry -ErrorAction SilentlyContinue
$registryExisted = Test-Path -LiteralPath $registry
$process = $null
$duplicate = $null
$site = $null
$blockedDefault = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 8090)

function Get-RunnerProcess([int]$ParentId) {
    Get-CimInstance Win32_Process -Filter "ParentProcessId=$ParentId AND Name='web-server-advanced-windows.exe'"
}
try {
    # Force default-port fallback; separate per-edition defaults keep 8080 free for stable.
    $blockedDefault.ExclusiveAddressUse = $true
    $blockedDefault.Start()
    if (-not $registryExisted) { New-Item -Path $registry -Force | Out-Null }
    Set-ItemProperty -LiteralPath $registry -Name Port -Value 8090
    Set-ItemProperty -LiteralPath $registry -Name Tray -Value 0
    Set-ItemProperty -LiteralPath $registry -Name Lan -Value 0
    $process = Start-Process -FilePath $app -PassThru
    if (-not $process.WaitForInputIdle(15000)) {
        throw 'The desktop application did not finish opening.'
    }

    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        $process.Refresh()
        if ($process.HasExited) { throw 'The desktop application exited during startup.' }
        if ($process.MainWindowTitle -eq 'Rust Web Server Advanced') { break }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    if ($process.MainWindowTitle -ne 'Rust Web Server Advanced') {
        throw 'The main server window was not found.'
    }


    # A second Advanced launcher must not affect the running instance.
    $duplicate = Start-Process -FilePath $app -PassThru
    if (-not $duplicate.WaitForExit(5000) -or $duplicate.ExitCode -ne 0) {
        throw 'The Advanced single-instance check did not reject a duplicate launch.'
    }

    Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class DesktopSmoke {
    private delegate bool Visitor(IntPtr window, IntPtr parameter);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr parent, Visitor visit, IntPtr parameter);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder result, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr SendMessage(IntPtr window, int message, IntPtr size, StringBuilder text);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr SendMessage(IntPtr window, int message, IntPtr unused, string text);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr window, int message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] private static extern bool ShowWindowAsync(IntPtr window, int command);

    public static void ClickWindowClose(IntPtr window) {
        // Title-bar X sends WM_SYSCOMMAND / SC_CLOSE (UserClosing).
        // A bare WM_CLOSE is classified by WinForms as an external shutdown.
        if (!PostMessage(window, 0x0112, (IntPtr)0xF060, IntPtr.Zero))
            throw new InvalidOperationException("Window close command could not be queued.");
    }

    public static void RestoreForTest(IntPtr window) {
        // Restore the HWND for the remaining existing smoke checks without
        // depending on the shell tray layout on the hosted Windows runner.
        ShowWindowAsync(window, 5); // SW_SHOW produces WM_SHOWWINDOW for the hidden form.
    }

    private static IntPtr Find(IntPtr parent, string classPart, string label) {
        IntPtr result = IntPtr.Zero;
        EnumChildWindows(parent, delegate(IntPtr child, IntPtr unused) {
            var kind = new StringBuilder(256);
            GetClassName(child, kind, kind.Capacity);
            if (kind.ToString().IndexOf(classPart, StringComparison.OrdinalIgnoreCase) < 0) return true;
            var text = new StringBuilder(512);
            SendMessage(child, 0x000D, (IntPtr)text.Capacity, text);
            if (text.ToString() != label) return true;
            result = child;
            return false;
        }, IntPtr.Zero);
        if (result == IntPtr.Zero) throw new InvalidOperationException("Desktop control not found: " + classPart + " " + label);
        return result;
    }

    public static void SetSite(IntPtr parent, string previous, string path) {
        if (SendMessage(Find(parent, ".EDIT.", previous), 0x000C, IntPtr.Zero, path) == IntPtr.Zero)
            throw new InvalidOperationException("The desktop site path could not be set.");
    }

    public static void Click(IntPtr parent, string caption) {
        var button = Find(parent, ".BUTTON.", caption);
        SetForegroundWindow(parent);
        if (!PostMessage(button, 0x00F5, IntPtr.Zero, IntPtr.Zero))
            throw new InvalidOperationException("Button click could not be queued: " + caption);
    }
}
'@
    $site = Join-Path $env:RUNNER_TEMP ([Guid]::NewGuid().ToString())
    New-Item -ItemType Directory -Path $site | Out-Null
    Set-Content -LiteralPath (Join-Path $site 'index.php') -Value '<?php echo "desktop-fixture";' -Encoding ascii
    $previous = (Get-ItemProperty -LiteralPath 'HKCU:\Software\Rust Web Server Advanced' -Name Site -ErrorAction SilentlyContinue).Site
    [DesktopSmoke]::SetSite($process.MainWindowHandle, [string]$previous, $site)
    [DesktopSmoke]::Click($process.MainWindowHandle, 'Sunucuyu başlat')
    $online = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        try {
            $response = Invoke-WebRequest -Uri 'http://127.0.0.1:8091/' -TimeoutSec 1
            $online = $response.Content -eq 'desktop-fixture'
        } catch {
            Start-Sleep -Milliseconds 200
        }
    } until ($online -or [DateTime]::UtcNow -gt $deadline)
    if (-not $online) { throw 'The desktop Start button did not serve the PHP fixture.' }

    # Tray=0 above models an existing installation. Closing X while active
    # must still hide the window and leave the exact same server running.
    $window = $process.MainWindowHandle
    $beforeClose = @(Get-RunnerProcess $process.Id)
    if ($beforeClose.Count -ne 1) { throw 'Expected one runner before closing to the tray.' }
    [DesktopSmoke]::ClickWindowClose($window)
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    do {
        if ($process.HasExited) { throw 'Closing the active window exited the desktop application.' }
        if (-not [DesktopSmoke]::IsWindowVisible($window)) { break }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    if ([DesktopSmoke]::IsWindowVisible($window)) { throw 'Closing the active window did not hide it.' }
    $response = Invoke-WebRequest -Uri 'http://127.0.0.1:8091/' -TimeoutSec 2
    $afterClose = @(Get-RunnerProcess $process.Id)
    if ($response.Content -ne 'desktop-fixture' -or $afterClose.Count -ne 1 -or
        $afterClose[0].ProcessId -ne $beforeClose[0].ProcessId) {
        throw 'Closing to the tray interrupted or restarted the PHP server.'
    }
    Write-Host 'Closing the active desktop window hid it without stopping PHP.'
    [DesktopSmoke]::RestoreForTest($window)
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while (-not [DesktopSmoke]::IsWindowVisible($window) -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 100
    }
    if (-not [DesktopSmoke]::IsWindowVisible($window)) { throw 'Could not restore the desktop smoke-test window.' }
    $process.Refresh()

    # P2.4 bekçi: çalıştırıcı beklenmedik şekilde ölürse uygulama ~5 sn sonra yeniden başlatır.
    $runner = @(Get-RunnerProcess $process.Id)
    if ($runner.Count -ne 1) { throw "Expected one runner child, found $($runner.Count)." }
    Stop-Process -Id $runner[0].ProcessId -Force
    $online = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(25)
    do {
        Start-Sleep -Milliseconds 300
        $restarted = @(Get-RunnerProcess $process.Id | Where-Object { $_.ProcessId -ne $runner[0].ProcessId })
        if ($restarted.Count -eq 0) { continue }
        try {
            $response = Invoke-WebRequest -Uri 'http://127.0.0.1:8091/' -TimeoutSec 1
            $online = $response.Content -eq 'desktop-fixture'
        } catch { }
    } until ($online -or [DateTime]::UtcNow -gt $deadline)
    if (-not $online) { throw 'The desktop watchdog did not restart the killed runner.' }
    Write-Host 'Desktop watchdog restarted the killed runner.'
    [DesktopSmoke]::Click($process.MainWindowHandle, 'Sunucuyu durdur')
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 200
        try {
            $null = Invoke-WebRequest -Uri 'http://127.0.0.1:8091/' -TimeoutSec 1
            $online = $true
        } catch {
            $online = $false
        }
    } until (-not $online -or [DateTime]::UtcNow -gt $deadline)
    if ($online) { throw 'The desktop Stop button left PHP running.' }
    # Elle durdurulan sunucu bekçi tarafından yeniden başlatılmamalı (yeniden deneme 5 sn sonradır).
    Start-Sleep -Seconds 8
    if (@(Get-RunnerProcess $process.Id).Count -ne 0) { throw 'The watchdog restarted a manually stopped server.' }
    $answered = $true
    try { $null = Invoke-WebRequest -Uri 'http://127.0.0.1:8091/' -TimeoutSec 1 } catch { $answered = $false }
    if ($answered) { throw 'The watchdog restarted a manually stopped server (page answers).' }
    # Durdurunca paketteki PHP işçileri (php-cgi.exe / php.exe) kalmamalı.
    $phpDirectory = [IO.Path]::GetFullPath((Join-Path $PackageDirectory 'php')) + '\'
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        $left = @(Get-Process -Name 'php-cgi', 'php' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -and $_.Path.StartsWith($phpDirectory, [StringComparison]::OrdinalIgnoreCase) })
        if ($left.Count -gt 0) { Start-Sleep -Milliseconds 200 }
    } until ($left.Count -eq 0 -or [DateTime]::UtcNow -gt $deadline)
    if ($left.Count -gt 0) { throw "The desktop Stop button left PHP processes: $($left.Id -join ', ')" }
    if (-not $process.CloseMainWindow() -or -not $process.WaitForExit(10000)) {
        throw 'The server window did not close normally.'
    }
    if ($process.ExitCode -ne 0) { throw "Unexpected desktop exit code: $($process.ExitCode)" }
} finally {
    foreach ($child in @($duplicate, $process)) {
        if ($null -eq $child) { continue }
        if (-not $child.HasExited) { $child.Kill(); $child.WaitForExit() }
        $child.Dispose()
    }
    $blockedDefault.Stop()
    if ($site -and (Test-Path -LiteralPath $site)) { Remove-Item -LiteralPath $site -Recurse -Force }
    if ($registryExisted) {
        foreach ($name in @('Site', 'Port', 'Tray', 'Lan')) {
            if ($settings.PSObject.Properties.Name -contains $name) {
                Set-ItemProperty -LiteralPath $registry -Name $name -Value $settings.$name
            } else {
                Remove-ItemProperty -LiteralPath $registry -Name $name -ErrorAction SilentlyContinue
            }
        }
    } elseif (Test-Path -LiteralPath $registry) {
        Remove-Item -LiteralPath $registry -Force
    }
}
