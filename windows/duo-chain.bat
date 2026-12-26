@echo off
rem One chain of the new rules (protocol 5, a draft) on this laptop and a friend's for some days. Run it again to go on with the same
rem chain. It is in duo-chain\; pubnet and the installed qchain.exe are not touched, no port is opened on the router. Log: logs\duo-chain.log
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0duo-chain.ps1"
echo.
pause
