@echo off
rem Tests the v0.21 storage migration on COPIES of pubnet and pubnet-protocol2 (originals untouched,
rem installed qchain.exe not replaced). Stop the testnet first. Result: logs\migrate-test.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0migrate-test.ps1"
echo.
echo Done. Result is in logs\migrate-test.log
pause
