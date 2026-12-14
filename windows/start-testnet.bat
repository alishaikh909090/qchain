@echo off
rem Starts a local 4-validator qchain testnet (127.0.0.1 only) with explorer + wallet at http://127.0.0.1:8080
setlocal
cd /d "%~dp0"
if not exist qchain.exe (echo Run setup.bat first & pause & exit /b 1)
if not exist logs mkdir logs
taskkill /IM qchain.exe /F >nul 2>&1
if exist net rmdir /s /q net
qchain.exe init --dir net --validators 4 --wallets faucet,alice,bob > logs\init.log 2>&1
start "qchain val0" /min cmd /c "qchain.exe node --dir net --key val0 --listen 127.0.0.1:9100 --http 127.0.0.1:8080 --faucet faucet > logs\val0.log 2>&1"
timeout /t 2 >nul
for %%i in (1 2 3) do start "qchain val%%i" /min cmd /c "qchain.exe node --dir net --key val%%i --listen 127.0.0.1:910%%i --seeds 127.0.0.1:9100 > logs\val%%i.log 2>&1"
timeout /t 10 >nul
(for %%i in (0 1 2 3) do qchain.exe status --dir net --node 127.0.0.1:910%%i) > logs\status.log 2>&1
qchain.exe send --dir net --node 127.0.0.1:9100 --from alice --to bob --amount 1234 > logs\send.log 2>&1
qchain.exe balance --dir net --node 127.0.0.1:9102 --who bob >> logs\send.log 2>&1
start "" http://127.0.0.1:8080/
echo Testnet running: explorer http://127.0.0.1:8080/  wallet http://127.0.0.1:8080/wallet
echo Stop it with stop-testnet.bat
timeout /t 10
