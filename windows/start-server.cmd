@echo off
setlocal
if "%~1"=="" (
    echo Usage: start-server.cmd ^<site directory^> [port]
    exit /b 2
)
set "port=%~2"
if not defined port set "port=8090"
set "TEMP=%LOCALAPPDATA%\Rust Web Server Advanced\runtime-temp"
set "TMP=%TEMP%"
if not exist "%TEMP%" mkdir "%TEMP%"
"%~dp0web-server-advanced-windows.exe" "%~dp0php\php.exe" "%~f1" "%~dp0router.php" "%port%"
exit /b %errorlevel%
