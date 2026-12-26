@echo off
rem duo-chain.bat and the friend's START.bat against each other on this laptop, about 10 minutes, in a new folder duo-chain-test-...\. Result: logs\duo-chain-test.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0duo-chain-test.ps1"
echo.
echo Result: logs\duo-chain-test.log
pause
