@echo off
rem Measure how long gas takes on this laptop (slowest contract instructions and host calls), the
rem state root and state copies. Run with the testnet stopped for clean numbers. Log: logs\gas-benchmark.log
setlocal
cd /d "%~dp0"
if not exist logs mkdir logs
set TC=stable-x86_64-pc-windows-gnu
set PATH=%USERPROFILE%\.rustup\toolchains\%TC%\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;%USERPROFILE%\.cargo\bin;%PATH%
if exist "%~dp0..\Cargo.toml" (cd /d "%~dp0..") else (cd qchain-v0.24.1)
echo [%date% %time%] gas benchmark > "%~dp0logs\gas-benchmark.log"
cargo +%TC% test --release --lib -- --ignored --nocapture --test-threads 1 gas_benchmark state_root_cost state_copy_cost >> "%~dp0logs\gas-benchmark.log" 2>&1
echo [%date% %time%] BENCHMARK DONE >> "%~dp0logs\gas-benchmark.log"
