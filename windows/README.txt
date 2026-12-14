qchain on Windows (local test network, nothing is exposed to the internet)

1. setup.bat          installs Rust if needed (GNU toolchain, no Visual Studio), builds qchain.exe,
                      runs all tests. Results: logs\setup.log, logs\tests.log, logs\kat.log, logs\selftest.log
2. start-testnet.bat  starts 4 validators on 127.0.0.1, sends a test payment alice -> bob,
                      opens the explorer at http://127.0.0.1:8080/ (wallet: /wallet)
3. stop-testnet.bat   stops all qchain nodes

Testnet coins have no value. The software is unaudited.
