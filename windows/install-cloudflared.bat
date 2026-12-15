@echo off
rem Installs Cloudflare's cloudflared with winget (Windows' own package manager), from Cloudflare's
rem official package. winget shows its license terms; answer them yourself in this window.
winget install --id Cloudflare.cloudflared -e
echo.
echo Done. Now double-click share-web.bat
pause
