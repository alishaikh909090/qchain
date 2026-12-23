@echo off
rem The friend's side of the two-laptop test (see README.txt).
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0duo-friend.ps1"
echo.
pause
