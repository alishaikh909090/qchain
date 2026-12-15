@echo off
rem Throwaway local 4-validator testnet (127.0.0.1 only, wiped on every start, plain test keys).
rem For the persistent testnet use testnet-up.bat.
setlocal
cd /d "%~dp0"
if not exist qchain.exe (echo Run update.bat first & pause & exit /b 1)
if not exist logs mkdir logs
taskkill /IM qchain.exe /F >nul 2>&1
if exist net rmdir /s /q net
qchain.exe init --dir net --validators 4 --wallets faucet,alice,bob --plaintext > logs\init.log 2>&1
start "qchain val0" /min cmd /c "qchain.exe node --dir net --key val0 --listen 127.0.0.1:9100 --http 127.0.0.1:8080 --faucet faucet > logs\val0.log 2>&1"
timeout /t 2 >nul
for %%i in (1 2 3) do start "qchain val%%i" /min cmd /c "qchain.exe node --dir net --key val%%i --listen 127.0.0.1:910%%i --seeds 127.0.0.1:9100 > logs\val%%i.log 2>&1"
timeout /t 10 >nul
(for %%i in (0 1 2 3) do qchain.exe status --dir net --node 127.0.0.1:910%%i) > logs\status.log 2>&1
start "" http://127.0.0.1:8080/
