@echo off
rem Build qchain v0.33.0, run the tests, then replace qchain.exe (and copy the example contracts).
rem The old qchain.exe stays in place and the nodes keep running if the build or a test fails. Otherwise it stops the nodes and
rem keeps the old program as qchain-previous.exe. Deletes no chain. Log: logs\update.log
setlocal
set ROOT=%~dp0
cd /d "%~dp0"
if not exist logs mkdir logs
set VER=0.33.0
set LOG=%~dp0logs\update.log
set TC=stable-x86_64-pc-windows-gnu
set PATH=%USERPROFILE%\.rustup\toolchains\%TC%\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;%USERPROFILE%\.cargo\bin;%PATH%
echo [%date% %time%] update to v%VER% start > "%LOG%"
rem Source: the repository this folder sits in (git clone or GitHub "Download ZIP"),
rem otherwise qchain-v%VER%.tar.gz next to this script.
if exist "%~dp0..\Cargo.toml" (cd /d "%~dp0.." & echo source: repository folder >> "%LOG%" & goto build)
if exist qchain-v%VER% rmdir /s /q qchain-v%VER%
tar -xzf qchain-v%VER%.tar.gz >> "%LOG%" 2>&1
if errorlevel 1 (echo EXTRACT FAILED >> "%LOG%" & exit /b 1)
cd qchain-v%VER%
:build
echo building... >> "%LOG%"
cargo +%TC% build --release > "%~dp0logs\build-v%VER%.log" 2>&1
if errorlevel 1 (echo BUILD FAILED >> "%LOG%" & exit /b 1)
echo BUILD OK >> "%LOG%"
echo testing... >> "%LOG%"
cargo +%TC% test --release > "%~dp0logs\tests-v%VER%.log" 2>&1
if errorlevel 1 (echo TESTS FAILED: nothing was replaced, see logs\tests-v%VER%.log >> "%LOG%" & exit /b 1)
echo TESTS OK >> "%LOG%"
taskkill /IM qchain.exe /F >nul 2>&1
timeout /t 2 >nul
if exist "%~dp0qchain.exe" copy /y "%~dp0qchain.exe" "%~dp0qchain-previous.exe" >nul
copy /y target\release\qchain.exe "%~dp0qchain.exe" >nul
if errorlevel 1 (echo COPY FAILED: qchain.exe is still in use >> "%LOG%" & exit /b 1)
if not exist "%~dp0contracts" mkdir "%~dp0contracts"
copy /y contracts\build\*.wasm "%~dp0contracts\" >nul
copy /y wallet\qchain-wallet.html "%~dp0" >nul
"%~dp0qchain.exe" --version >> "%LOG%" 2>&1
"%~dp0qchain.exe" selftest > "%~dp0logs\selftest-v%VER%.log" 2>&1
if errorlevel 1 (echo SELFTEST FAILED >> "%LOG%") else (echo SELFTEST OK >> "%LOG%")
rem v0.21 storage layout: convert each node folder of the old layout once (it copies and checks
rem every block; the old files stay in node-*\legacy-v0.20; a failed conversion changes nothing)
for %%n in (pubnet pubnet-protocol2) do (
  if exist "%ROOT%%%n\genesis.bin" for /d %%d in ("%ROOT%%%n\node-*") do call :migrate "%ROOT%%%n" "%%d"
)
echo [%date% %time%] UPDATE DONE >> "%LOG%"
exit /b 0

:migrate
if not exist "%~2\blocks.bin" exit /b 0
if exist "%~2\STORAGE" exit /b 0
set NODE=%~nx2
set KEY=%NODE:node-=%
echo migrating %~1 %KEY% >> "%LOG%"
"%ROOT%qchain.exe" db migrate --dir "%~1" --key %KEY% >> "%LOG%" 2>&1
if errorlevel 1 (echo MIGRATION FAILED for %~1 %KEY%: that node folder is unchanged >> "%LOG%")
exit /b 0
