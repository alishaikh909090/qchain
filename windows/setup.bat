@echo off
rem qchain on Windows: installs Rust (GNU toolchain, no Visual Studio needed) if missing,
rem then builds qchain with update.bat and runs the full test suite. Logs go to logs\. Safe to run again.
setlocal
cd /d "%~dp0"
if not exist logs mkdir logs
set LOG=%~dp0logs\setup.log
echo [%date% %time%] setup start > "%LOG%"
set PATH=%USERPROFILE%\.cargo\bin;%PATH%
set TC=stable-x86_64-pc-windows-gnu

where rustup >nul 2>&1
if errorlevel 1 (
  echo Installing Rust ^(rustup, GNU toolchain^)... 
  echo rustup not found: downloading rustup-init >> "%LOG%"
  powershell -NoProfile -Command "Invoke-WebRequest https://win.rustup.rs/x86_64 -OutFile '%TEMP%\rustup-init.exe'" >> "%LOG%" 2>&1
  "%TEMP%\rustup-init.exe" -y --default-host x86_64-pc-windows-gnu --default-toolchain %TC% --profile minimal >> "%LOG%" 2>&1
) else (
  echo rustup found: adding %TC% without changing your default toolchain >> "%LOG%"
  rustup toolchain install %TC% --profile minimal >> "%LOG%" 2>&1
)
rem the GNU toolchain ships dlltool (needed by windows-sys) but does not put it on PATH
set PATH=%USERPROFILE%\.rustup\toolchains\%TC%\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;%PATH%
cargo +%TC% --version >> "%LOG%" 2>&1 || (echo RUST INSTALL FAILED >> "%LOG%" & echo Rust install failed, see logs\setup.log & pause & exit /b 1)

echo Building and testing qchain ^(release^)... this takes 10-20 minutes
call "%~dp0update.bat"
findstr /C:"BUILD OK" "%~dp0logs\update.log" >nul || (echo BUILD FAILED >> "%LOG%" & echo Build failed, see logs\update.log & pause & exit /b 1)
type "%~dp0logs\update.log" >> "%LOG%"
echo [%date% %time%] setup done >> "%LOG%"
echo.
echo Done. Results: logs\setup.log. Next: testnet-up.bat (persistent testnet) or start-testnet.bat (throwaway)
timeout /t 15
