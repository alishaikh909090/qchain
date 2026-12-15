@echo off
rem Public https link to this laptop's qchain explorer + wallet (port 8080), through a Cloudflare
rem quick tunnel. Only that web page is reachable from the internet; no port is opened on the router.
rem The link changes every time this starts. If Cloudflare refuses for now (429, too many requests),
rem it tries again every 5 minutes, up to 12 times. Stop it with stop-share.bat.
setlocal
cd /d "%~dp0"
if not exist logs mkdir logs
set CF=cloudflared
where cloudflared >nul 2>&1 && goto found
set CF="%ProgramFiles%\cloudflared\cloudflared.exe"
if exist %CF% goto found
set CF="%ProgramFiles(x86)%\cloudflared\cloudflared.exe"
if exist %CF% goto found
echo cloudflared is not installed. Double-click install-cloudflared.bat first. > logs\public-url.txt
type logs\public-url.txt
timeout /t 15
exit /b 1
:found
set TRY=0
:again
set /a TRY+=1
taskkill /IM cloudflared.exe /F >nul 2>&1
start "qchain public link" /min cmd /c "%CF% tunnel --no-autoupdate --url http://127.0.0.1:8080 > logs\tunnel.log 2>&1"
timeout /t 20 >nul
powershell -NoProfile -Command "$m = Select-String -Path 'logs\tunnel.log' -Pattern 'https://[a-z0-9-]+\.trycloudflare\.com' | Select-Object -First 1; if ($m) { $m.Matches[0].Value } else { 'no link yet (try %TRY% of 12): see logs\tunnel.log' }" > logs\public-url.txt
type logs\public-url.txt
findstr /C:"trycloudflare.com" logs\public-url.txt >nul && goto done
if %TRY% GEQ 12 goto done
echo Cloudflare did not give a link yet; trying again in 5 minutes...
timeout /t 300 /nobreak >nul
goto again
:done
echo Explorer: the link above.  Wallet: the link above + /wallet
timeout /t 30
