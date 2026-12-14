@echo off
taskkill /IM qchain.exe /F
echo qchain testnet stopped.
timeout /t 5
