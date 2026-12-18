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
