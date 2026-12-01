@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Install.ps1" %*
set "relayInstallExit=%errorlevel%"
pause
exit /b %relayInstallExit%
