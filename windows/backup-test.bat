@echo off
rem Backup, restore and repair tested on this PC, then a backup of the chains here. Nothing is changed or deleted.
rem Stop the testnet first (testnet-down.bat). Result: logs\backup-test.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0backup-test.ps1"
echo.
echo Result: logs\backup-test.log
pause
