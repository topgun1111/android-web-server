@echo off
setlocal
if "%~1"=="" (
    echo Usage: start-server.cmd ^<site directory^> [port]
    exit /b 2
)
set "port=%~2"
if not defined port set "port=8080"
"%~dp0web-server-windows.exe" "%~dp0php\php.exe" "%~f1" "%~dp0router.php" "%port%"
exit /b %errorlevel%
