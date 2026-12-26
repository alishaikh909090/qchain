@echo off
rem The friend's side of the chain on two laptops (see README.txt).
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0duo-chain-friend.ps1"
echo.
pause
