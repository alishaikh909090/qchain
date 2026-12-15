@echo off
rem Start a NEW testnet chain with smart contracts (protocol 3). The old chain is NOT deleted: pubnet\
rem is renamed to pubnet-protocol2\ (rename it back to return to it). Balances start fresh.
rem Then deploys demo contracts from the faucet wallet: a token (QTK), a dripper that gives
rem 100 QTK to anyone once, and an upgradeable counter. Addresses: logs\contracts.txt
setlocal
cd /d "%~dp0"
if not exist logs mkdir logs
taskkill /IM qchain.exe /F >nul 2>&1
timeout /t 2 >nul
if not exist pubnet goto fresh
if exist pubnet-protocol2 (echo pubnet-protocol2 already exists: move it away first > logs\new-chain.log & exit /b 1)
ren pubnet pubnet-protocol2
if errorlevel 1 (echo RENAME FAILED > logs\new-chain.log & exit /b 1)
:fresh
call testnet-up.bat
set QCHAIN_PASSPHRASE_FILE=%~dp0secrets\pass.txt
set C=%~dp0contracts
set N=127.0.0.1:9100
> logs\contracts.log 2>&1 (
  qchain.exe deploy --dir pubnet --node %N% --from faucet --wasm "%C%\token.wasm" --arg u64:1000000000 --arg str:QTK --name qtk
)
set /p QTK=<pubnet\contracts\qtk
>> logs\contracts.log 2>&1 (
  qchain.exe deploy --dir pubnet --node %N% --from faucet --wasm "%C%\dripper.wasm" --arg addr:%QTK% --name drip
)
set /p DRIP=<pubnet\contracts\drip
>> logs\contracts.log 2>&1 (
  qchain.exe call --dir pubnet --node %N% --from faucet --contract qtk --method transfer --arg addr:%DRIP% --arg u64:500000000
  qchain.exe deploy --dir pubnet --node %N% --from faucet --wasm "%C%\counter.wasm" --admin faucet --name counter
)
set /p CTR=<pubnet\contracts\counter
(
  echo QTK token        %QTK%
  echo Dripper          %DRIP%   ^(method drip: 100 QTK once per wallet^)
  echo Counter          %CTR%   ^(upgradeable by the faucet wallet^)
) > logs\contracts.txt
echo [%date% %time%] NEW CHAIN READY >> logs\contracts.log
