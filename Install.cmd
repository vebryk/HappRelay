@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Install.ps1" %*
set "pulseInstallExit=%errorlevel%"
if "%pulseInstallExit%"=="10" exit /b 0
pause
exit /b %pulseInstallExit%
