@echo off
rem Send 100,000 test transfers through the running testnet (testnet-up.bat must be running).
rem Paid by the faucet wallet (about 220,000 test coins). Watch it live in the explorer.
rem Result: logs\loadtest.log
setlocal
cd /d "%~dp0"
set QCHAIN_PASSPHRASE_FILE=%~dp0secrets\pass.txt
qchain.exe loadtest --dir pubnet --node 127.0.0.1:9100 --from faucet --txs 100000 > logs\loadtest.log 2>&1
echo [%date% %time%] LOADTEST EXIT %errorlevel% >> logs\loadtest.log
