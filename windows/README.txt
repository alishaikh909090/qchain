qchain v0.33.0 on Windows. Testnet coins have no value. The software is not audited.

First time on a new PC: setup.bat (installs Rust with the GNU toolchain, no Visual Studio, then runs
update.bat). Works from a git clone or GitHub "Download ZIP" of the repository: run the scripts in
this windows\ folder. Everything they create (qchain.exe, logs\, pubnet\, secrets\) stays here
and is ignored by git.

setup.bat          install Rust if needed, then build + test (logs\setup.log)
upgrade-v0.19.bat  only for a testnet from v0.17 or older, whose chain has no contracts: build + test, gas benchmark, then a
                   NEW chain (the old one is kept as pubnet-protocol2\). Progress: logs\upgrade.log. Otherwise: update.bat
update.bat         build qchain.exe from the repository (or qchain-v0.33.0.tar.gz) and run the tests
                   (logs\update.log). Keeps the chain; converts pubnet\ to the newer storage layout once and keeps
                   the old files in node-*\legacy-v0.20\. Stop the testnet first, start it again after.
gas-benchmark.bat  how fast contracts run on this laptop (logs\gas-benchmark.log)
new-chain.bat      start a fresh contracts chain and deploy the demo contracts (logs\contracts.txt)
testnet-up.bat     start (or restart) the PERSISTENT testnet in pubnet\: 4 validators on ports
                   9100-9103, explorer + wallet + faucet on port 8080. Keys are encrypted; the
                   passphrase is in secrets\pass.txt (keep a copy offline, never share it).
testnet-down.bat   stop it (the chain is kept)
start-testnet.bat  throwaway local test network (127.0.0.1 only, wiped each time)
stop-testnet.bat   stop it
loadtest.bat       100,000 test transfers through the persistent testnet (logs\loadtest.log)
contracts\         the example contracts (.wasm): token, dripper, piggybank, counter, counter_v2
qchain-wallet.html the wallet as a file (from update.bat): double-click it and give it the address of a node. No node can change it.

Demo contracts on the new chain (addresses in logs\contracts.txt):
 - QTK token: in the wallet's Contracts tab, read "balance_of" with "addr:<your address>".
 - Dripper: call method "drip" once to get 100 QTK (the dripper pays by calling the token).
 - Counter: call "increment"; the faucet wallet can upgrade it to contracts\counter_v2.wasm.

Sharing a link (friends, investors): no router settings, only the web page is reachable.
 1. install-cloudflared.bat   once (installs Cloudflare's cloudflared with winget)
 2. share-web.bat             prints a public https link (also in logs\public-url.txt);
                              explorer = the link, wallet = the link + /wallet. New link each start.
 3. stop-share.bat            closes the link (the testnet keeps running)

Letting other people join as validators:
 - On the same Wi-Fi: they use http://<this laptop's IP>:8080 (see logs\pubnet-ip.log).
 - Each joiner runs:  qchain fetch-genesis --dir mynode --http <ip>:8080
   then keygen, gets coins from the faucet, stakes 10000, and runs a node with --seeds <ip>:9100.
 - The laptop must stay on and awake for the network to keep producing blocks.

Backup and tests
----------------
backup.bat          all blocks of the chains here into backups\, each executed again from genesis (testnet stopped)
backup-test.bat     backup, restore and repair tested on this PC with a network of its own, then backup.bat
state-db-test.bat   the state on disk (--state-db, --low-memory) with kills, on a new chain of its own (logs\state-db-test.log)
disk-test.bat       how long a block waits for this disk, then state-db-test (logs\disk-test.log)
migrate-test.bat    the conversion from the layout of v0.20, on copies of pubnet\ and pubnet-protocol2\ (logs\migrate-test.log)

Two laptops, two homes
----------------------
install-cloudflared.bat   once, if cloudflared is not there yet
duo-chain.bat             one chain of the new rules (protocol 5, a draft) with a friend for some days: two validators here, two there. Packs
                          qchain-chain-friend.zip for the friend (it holds duo-chain-friend.bat under the name START), then says what to send. Run it again to go on with the same chain; the
                          friend then needs the new chain-invite.txt. The chain rests while one laptop is off. In duo-chain\, log: logs\duo-chain.log
duo-chain-test.bat        both sides of it against each other on this laptop, five minutes (logs\duo-chain-test.log)
duo-test.bat              a new test chain between this laptop (2 validators) and a friend's (2 validators). Builds v0.33.0,
                          makes qchain-friend.zip for the friend (it holds duo-friend.bat under the name START), says what to do step by step. Each side makes its
                          own keys; only public keys are exchanged. While it runs, one node port of this test chain is
                          reachable through a Cloudflare quick tunnel with a random address; no router port is opened.
                          The friend needs Windows 10/11 and cloudflared. Result: logs\duo-test.log
                          Done twice, on 2026-12-23 and 2026-12-24, all checks passed (docs/BENCHMARKS.md).
                          Windows may block the unsigned qchain.exe on the friend's side (Smart App Control).
