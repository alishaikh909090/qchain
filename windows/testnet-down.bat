@echo off
rem Stop every qchain node on this laptop (the chain in pubnet\ is kept; testnet-up.bat restarts it).
taskkill /IM qchain.exe /F
