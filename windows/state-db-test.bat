@echo off
rem Tests --state-db (state on disk, Phase 2) on Windows, on a new test chain in its own folder and on its own
rem ports. pubnet, pubnet-protocol2 and the installed qchain.exe are not touched. Result: logs\state-db-test.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0state-db-test.ps1"
echo.
echo Done. Result is in logs\state-db-test.log
pause
