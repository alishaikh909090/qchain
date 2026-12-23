@echo off
rem A test chain between this laptop and a friend's, anywhere in the world: two validators here, two there.
rem New test chain in its own folder and ports; pubnet and the installed qchain.exe are not touched. No port is
rem opened on the router: the two sides meet through a Cloudflare quick tunnel, only while this window is open.
rem Result: logs\duo-test.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0duo-test.ps1"
echo.
echo Result: logs\duo-test.log
pause
