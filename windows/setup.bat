@echo off
rem qchain on Windows: installs Rust (GNU toolchain, no Visual Studio needed) if missing,
rem builds qchain and runs the full test suite. Logs go to logs\. Safe to run again.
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

if not exist qchain\Cargo.toml (
  echo extracting source >> "%LOG%"
  tar -xzf qchain-v13.2.tar.gz >> "%LOG%" 2>&1
)
cd qchain
echo Building qchain ^(release^)... this takes a few minutes
cargo +%TC% build --release > "%~dp0logs\build.log" 2>&1
if errorlevel 1 (echo BUILD FAILED >> "%LOG%" & echo Build failed, see logs\build.log & pause & exit /b 1)
copy /y target\release\qchain.exe "%~dp0qchain.exe" >nul
echo BUILD OK >> "%LOG%"

echo Running tests...
cargo +%TC% test --release > "%~dp0logs\tests.log" 2>&1
if errorlevel 1 (echo TESTS FAILED >> "%LOG%") else (echo TESTS OK >> "%LOG%")
cargo +%TC% test --release kat -- --nocapture > "%~dp0logs\kat.log" 2>&1
"%~dp0qchain.exe" selftest > "%~dp0logs\selftest.log" 2>&1
if errorlevel 1 (echo SELFTEST FAILED >> "%LOG%") else (echo SELFTEST OK >> "%LOG%")
echo [%date% %time%] setup done >> "%LOG%"
echo.
echo Done. Results are in logs\setup.log. Next: double-click start-testnet.bat
timeout /t 15
