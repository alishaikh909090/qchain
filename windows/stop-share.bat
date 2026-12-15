@echo off
rem Close the public link (the testnet keeps running on this laptop).
taskkill /IM cloudflared.exe /F
timeout /t 5
