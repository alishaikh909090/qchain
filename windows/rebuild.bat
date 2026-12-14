@echo off
rem Rebuild qchain.exe after a source update (no tests), then restart the local testnet.
cd /d "%~dp0"
set TC=stable-x86_64-pc-windows-gnu
set PATH=%USERPROFILE%\.rustup\toolchains\%TC%\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;%USERPROFILE%\.cargo\bin;%PATH%
taskkill /IM qchain.exe /F >nul 2>&1
cd qchain
cargo +%TC% build --release > "%~dp0logs\rebuild.log" 2>&1
if errorlevel 1 (echo REBUILD FAILED >> "%~dp0logs\rebuild.log" & exit /b 1)
copy /y target\release\qchain.exe "%~dp0qchain.exe" >nul
echo REBUILD OK >> "%~dp0logs\rebuild.log"
cd /d "%~dp0"
call start-testnet.bat
