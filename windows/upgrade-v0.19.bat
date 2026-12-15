@echo off
rem One step: build and test v0.19.1, measure gas on this laptop, then start the new contracts chain
rem (the old chain is kept as pubnet-protocol2\). Takes 10-20 minutes. Progress: logs\upgrade.log
setlocal
cd /d "%~dp0"
if not exist logs mkdir logs
echo [%date% %time%] start > logs\upgrade.log
call update.bat
findstr /C:"BUILD OK" logs\update.log >nul || (echo UPDATE FAILED, see logs\update.log >> logs\upgrade.log & exit /b 1)
echo [%date% %time%] update done >> logs\upgrade.log
call gas-benchmark.bat
echo [%date% %time%] benchmark done >> logs\upgrade.log
call new-chain.bat
echo [%date% %time%] ALL DONE >> logs\upgrade.log
