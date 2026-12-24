@echo off
rem qchain public testnet on this laptop (protocol 3: smart contracts; chain id 20261216).
rem First run: creates the network in pubnet\ with ENCRYPTED keys (passphrase in secrets\pass.txt).
rem Later runs: restart the same chain (nothing is deleted).
rem 4 validators listen on all network interfaces (ports 9100-9103); explorer, wallet and faucet
rem at http://<this laptop>:8080. Windows may ask to allow qchain.exe through the firewall.
setlocal
cd /d "%~dp0"
if not exist qchain.exe (echo Run update.bat first & exit /b 1)
if not exist logs mkdir logs
if not exist secrets mkdir secrets
set QCHAIN_PASSPHRASE_FILE=%~dp0secrets\pass.txt
if exist "%QCHAIN_PASSPHRASE_FILE%" goto havepass
powershell -NoProfile -Command "$b=New-Object byte[] 24; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b); [Convert]::ToBase64String($b) | Set-Content -NoNewline -Encoding ascii '%QCHAIN_PASSPHRASE_FILE%'"
:havepass
if not exist pubnet\genesis.bin (
  qchain.exe init --dir pubnet --validators 4 --wallets faucet --chain-id 20261216 --protocol 3 > logs\pubnet-init.log 2>&1
  if errorlevel 1 (echo INIT FAILED, see logs\pubnet-init.log & exit /b 1)
)
taskkill /IM qchain.exe /F >nul 2>&1
start "qchain val0" /min cmd /c "qchain.exe node --dir pubnet --key val0 --listen 0.0.0.0:9100 --http 0.0.0.0:8080 --faucet faucet >> logs\pubnet-val0.log 2>&1"
timeout /t 3 >nul
for %%i in (1 2 3) do start "qchain val%%i" /min cmd /c "qchain.exe node --dir pubnet --key val%%i --listen 0.0.0.0:910%%i --seeds 127.0.0.1:9100 >> logs\pubnet-val%%i.log 2>&1"
rem a node answers once it has read its chain, which can take a minute the first time after an update
for /l %%w in (1 1 60) do (
  timeout /t 3 >nul
  qchain.exe status --dir pubnet --node 127.0.0.1:9103 >nul 2>&1 && goto up
)
:up
(for %%i in (0 1 2 3) do qchain.exe status --dir pubnet --node 127.0.0.1:910%%i) > logs\pubnet-status.log 2>&1
ipconfig | findstr /R /C:"IPv4" > logs\pubnet-ip.log
echo [%date% %time%] TESTNET UP >> logs\pubnet-status.log
