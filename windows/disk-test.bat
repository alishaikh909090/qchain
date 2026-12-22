@echo off
rem How fast this disk saves the state (Phase 2), then state-db-test. Own folders only.
rem Results: logs\disk-test.log and logs\state-db-test.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0disk-test.ps1"
if "%1"=="only" goto end
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0state-db-test.ps1"
:end
echo.
echo Done. Results are in logs\disk-test.log and logs\state-db-test.log
pause
