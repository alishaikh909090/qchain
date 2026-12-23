@echo off
rem Backup of the chains on this laptop into backups\, each executed again from genesis. Nothing is changed or deleted.
rem Stop the testnet first (testnet-down.bat). Result: logs\backup.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0backup.ps1"
echo.
echo Result: logs\backup.log
pause
