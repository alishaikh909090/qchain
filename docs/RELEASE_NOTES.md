# Release notes

## v0.34.0 — strangers can no longer stop a node; swapping and collections in the wallet (no rule changed)

Not audited. **Nothing changes in the rules**, in the messages or on disk; it runs together with older versions. If strangers can reach your node, update it: up to v0.33 one of them, without a coin, could stop it.

- **Strangers who mean harm** (AUDIT_PREP F64 to F75). An attack program (`examples/intruder.rs`) tried what costs an attacker nothing, first against v0.33.0. Four validators on one machine:

  | What strangers did | v0.33.0 | v0.34.0 |
  |---|---|---|
  | certificates with wrong signatures, from three addresses to each of two validators | 0.05 blocks a second, 3,008 MB, a node ended | 0.95, as without an attack, 73 MB |
  | large blocks; asking for old blocks and not reading them | no block at all | 0.90 to 0.95, at most 178 MB |
  | 2,000 invented nodes told to one that then restarts | never finds the network again | finds it |
  | 144 silent guests, or 32 handshakes that never end | nobody else gets in | others get in |
  | a web request whose header never ends | 24 to 452 MB | refused at 16 KB |
  | 8 web requests sent a byte at a time | the pages stand still | they do not |
  | dear questions from 40 visitors | 139 answers a second | 880 and 2,050 in two runs, blocks at the usual pace |
  | transactions announced and never brought | a payment takes 25 s | 0.2 to 1.2 s |
  | made-up evidence | fills the list of waiting transactions, for nothing | not taken |

  - Active validators and the seeds you name are listened to first; what a stranger may have waiting, in number and in bytes, is limited; what is wrong costs its sender as much as it cost the node.
  - The address book keeps nodes that have answered apart from those it only heard of.
  - The HTTP server is our own now (`src/http.rs`), 500 lines that do little on purpose; `tiny_http` and the copy in `vendor/` are gone. Stored blocks are read by threads of their own.
  - Behind nginx or Caddy each visitor counts for himself (DEPLOY.md has both configurations).
  - Tested with up to 50,000 addresses, each in its own /16 group (`tests/many_peers.py`, `examples/floodpool.rs`): under sustained handshake churn the validators kept finalizing (about 0.87 blocks/s against 0.90 when the co-located attacker is not taking the node's two cores), memory bounded (about 50 MB), a fresh node still joined, invented addresses never reached its book. Not tested: hundreds of thousands of addresses, several machines, or a line filled from outside.
- **Swap**, a new tab of the wallet, for pools of the contract `exchange`: the price while you type, the least you accept, a warning when the order is too large for the pool, making a pool, filling it and taking your part out. The page works out itself what an order brings and uses only pools whose code it knows and
  nobody can replace.
- **Collections**, another tab, for things that exist once: make them from files, check that a file is the right one (it does not leave your computer), give them away. The explorer has a page for each pool and each collection.
- **A typing mistake in an address is seen.** Addresses are handed out with some capital letters that follow from the address itself. The wallet, the explorer's search and the command line refuse one whose capitals do not fit; small letters alone work as before, and older versions take both.
- A crash writes no memory to a file on Unix, since the key would be in it. How to report a flaw: SECURITY.md.
- **Checks:** all 80 of `tests/run-all.sh`, 21 of them on networks of protocol 5, and a network half of v0.33.0 and half of this version for ten minutes. New are `abuse`, `web-apps` and the fuzz target `http_head`. 362 unit tests, release and debug. Of 20 mistakes planted in the new files the tests found 14 at first;
  five new tests find the rest. Four checks failed in the first run and passed after a repair: one test had to talk to the node from another address, since the node no longer listens to an attacker, and three had to learn about the new pages and addresses. The fuzzing found one flaw, without harm, in the reader of
  backups (AUDIT_PREP, "Fuzzing").

## v0.33.0 — the wallet as a file that no node can change (no rule changed)

Not audited. **Nothing changes in the rules**, in the messages or on disk; it runs together with older versions.

- **`wallet/qchain-wallet.html`** (AUDIT_PREP O19). The wallet page has always come from the node it talks to, so whoever runs that node could change it and take your keys. This is the same wallet as one file on your own computer: open it, make a wallet or bring yours back with its 24 words,
  and give it the address of a node. `qchain wallet-file` writes the same file and prints its SHA-256; a test compares the two.
  - It loads nothing from anywhere, and only its own scripts run in it, whatever a node answers.
  - It does not take a node's word for how coins are counted, since a node that lies there could make you sign a million times what you read: that has to fit the rules the file knows. It remembers the network, and asks before it goes to another.
  - What a node can still do: show wrong balances, keep a transaction to itself, or name a fee that is too high, which you see before you sign. The file needs a node of this version or later.
  - The locked key is in the browser's storage for files. In Chrome all files opened from the disk share it, so do not open pages that strangers sent you as files in the browser that has your wallet.
- Nodes take `/api/tx`, `/api/view` and `/api/try` from other sites, too; the faucet still only from their own page. `/api/status` has the `protocol`.
- **Checks:** 26 of the 77 of `tests/run-all.sh`: unit tests (331), every page test on protocol 3 and the explorer, wallet, shared wallets and the file on protocol 5, both test networks, and a network half of v0.29.0 and half of this version for ten minutes. New is `tests/wallet_file_ui.py`, with a node that lies about
  the rules, the coins and the network. The rest was last run on v0.32.0, all of it; consensus, storage and messages have not changed since.

## v0.32.0 — when more transactions wait than fit, the better paid ones come first (no rule changed)

Not audited. **Nothing changes in the rules**, in the messages or on disk. It runs together with older versions; each node decides for itself which transactions it keeps and, when it leads, which it takes.

- **The mempool can no longer be blocked for next to nothing** (AUDIT_PREP F63, was O18). Up to now a node kept 10,000 pending transactions and then took none, whatever it paid, and most of those 10,000 could be ones that never cost their sender anything. Now, when there are too many, the one worth
  least goes for one that is worth more; one that cannot go into a block, because one before it is missing or the coins do not reach, is worth nothing.
- **Leaders take the best paid first**, compared with the lowest fee each could have, so payments and contract calls stand equal; among equal ones every sender's first before anybody's second. Before, they took the lowest nonces first, and an account that had sent much waited behind every new one.
- **A payment that waits can be replaced** by one with the same nonce that pays a tenth more: `qchain send --fee`.
- **The wallet pays what it takes to be next**, says so before the signature ("pays 2.5 times the usual fee"), and never goes above ten times the lowest fee by itself. If a transaction had to go, it says that nothing was taken. The faucet pays the fee of the moment, too.
  `/api/status` and `/api/account` have the `price`, in thousandths of the lowest fee; a refusal says the fee that is needed.
- A transaction that waits for a missing one before it goes after ten minutes, and a quiet chain no longer makes blocks because of it.
- Refused transactions and votes fill the log no longer (O21): 50 lines of each kind a minute, then how many more there were.
- New option `--mempool` (`QCHAIN_MEMPOOL`), how many transactions to keep. New file `src/pool.rs`, new live test `tests/fees.py`.
- Measured with 10,000 pending: 9 µs for one that comes in and pushes another out, 23 ns for one that is turned away (before its signature is checked), 3 ms to choose a block.
- **Checks:** all 75 of `tests/run-all.sh`, 19 of them on networks of protocol 5, passed; new are `fees` and `p5-fees`. 329 unit tests, release (12 threads) and debug. A network half of v0.29.0 and half of this version ran for ten minutes. Of 21 bugs planted in the new file the tests found 17 at first;
  two of the others change no result, and a stricter random test finds the other two. That test also found a mistake nobody had planted, now fixed: after a transaction had come in the middle of a row, the wrong one could be chosen to go.

## v0.31.0 — the pages show public keys (no rule changed)

Not audited. **Nothing changes in the rules**, in what nodes send each other or in what they store; it runs together with v0.19.2 and later as before.

- **Explorer:** the page of an address, and that of its first transaction, show its public key: the beginning, all 3,904 characters on a click, and a button that copies it. Before, they only said that the chain knows it.
- **Wallet:** "Receive" has your own public key under the address, with a button that copies it.
- `GET /api/account/<address>/public-key` gives it to programs: `scheme`, `public_key` in hex. 404 as long as the address has not sent anything, and for contracts, which have none. The address is SHA3-256 of the byte 01 and the key, so anybody can check the answer.
- Public keys were always public: they are in the blocks. Showing one gives nothing away, and ML-DSA-65 is made so that it stays that way with a quantum computer.
- **Checks:** 20 of the 73 checks of `tests/run-all.sh`, those that run the program's pages, state and networks: unit tests (322), all page tests on protocol 3 and the explorer and wallet on protocol 5, both test networks, roles, `--low-memory`, and a network half of v0.29.0
  and half of this version for ten minutes. The rest was last run on v0.30.0; no rule, message or stored byte has changed since.

## v0.30.1 — the tests also pass on computers with many cores (the program is that of v0.30.0)

Not audited. **Only tests changed**: the program does what v0.30.0 does, everything below about v0.30.0 holds, and the two run together.

- On a Windows laptop three of the 321 tests of v0.30.0 failed with "trees.redb is open elsewhere", and `update.bat` therefore replaced nothing. The contract tests are compiled twice, for protocols 3 and 5, and both copies counted their temporary folders from 0,
  so two tests that ran at the same time took the same folder. It did not show on two cores with two threads. With 12 threads it failed there in three runs of three, and with one counter for all tests (`src/testdir.rs`) in none of three. No node ever uses these folders.
- `tests/run-all.sh` now runs the unit tests with 12 threads.

## v0.30.0 — votes go only where they are missing, and the second draft of the new rules (today's chains unchanged)

Not audited. **Nothing changes in the rules of protocols 1 to 3**: same gas, encoding and messages, nodes run in one network with v0.19.2 and later, and no migration is needed from v0.21 or later. New chains are protocol 3
unless asked otherwise.

- **Much less traffic, on every chain** (AUDIT_PREP O17). Up to now each node sent every vote, every proposal and every final block to every peer, whether it had it or not. Now a node learns whose votes a peer gets from others and does not send
  it those; a peer that lacks something says so within 0.3 s and gets it from about two others (`src/routes.rs`, PROTOCOL_SPEC §10). Sent by each validator for each block: with 4 validators 40 kB instead of 170, with 10 0.15 MB instead of 1.4,
  with 30 0.76 MB instead of 11. With 20 and more validators it also takes half the processor time. It works between nodes that both have this version; an older peer is sent everything, as before.
  - In later rounds, and whenever somebody signs for two blocks, everything goes to everybody at once as before, so that a double-sign is still found: a validator that told two nodes two different things was slashed after 1 s.
  - The price: when connections break without warning, the next blocks take a few seconds longer than before, once. `QCHAIN_SEND_ALL=1` gives the old way.
- **Protocol 5, the second draft** (`qchain init --protocol 5`; PROTOCOL_SPEC §17, reasons in PROPOSAL_PROTOCOL5.md). As the first one in v0.29.0, and:
  - **A deposit for what contracts store:** a coin for a thousand bytes, taken from whoever signed the transaction, given back when the entry goes. Never more than ten times the fee that was signed. The wallet shows it before you sign.
  - **Seven days instead of 20 blocks** until coins taken out of stake come back, and cheating can be punished for as long. Jail is ten minutes, a raised commission waits a day. Taking out less than the smallest delegation is refused.
  - The first draft had the number 4. Its rules have changed, so this version refuses such a chain and does not run it by the wrong rules. Nobody is known to have one.
- Wallet and explorer show the date on which coins come back, and the wallet says before the signature how long that takes. A trial run also happens when somebody writes down how much gas to buy.
- `POST /api/try` answers with the deposit; `/api/status` has `unbonding`, `deposit_per_byte` and `deposits`; a contract's entries say whose deposit is kept for them. Under protocol 5 `release` is `release_ms`, and `from_height` is `from_ms`.
- `qchain equivocate --other <node>`: the second of two contradicting signatures goes to another node, for tests.
- **Checks:** all 73 of `tests/run-all.sh`, 18 of them on networks of protocol 5, passed at the first run; new is `tests/routes.py`. 321 unit tests. A network half of v0.29.0 and half of this version ran for ten minutes. Of 22 bugs planted in the new
  rules and routes the tests found 19 at first, and with three more tests all of them. The two fuzz targets that run the rules: ten minutes each without a crash.

## v0.29.0 — the rules of protocol 4 as a draft, and a trial run of calls (today's chains unchanged)

Not audited. **Nothing changes for chains of protocols 1 to 3**: same rules, gas, encoding and messages, nodes run in one network with v0.19.2 and later, and no migration is needed from v0.21 or later. New chains are protocol 3
unless asked otherwise.

- **Protocol 4, a draft** (`qchain init --protocol 4`; rules in docs/PROTOCOL_SPEC.md §17, reasons and what is still open in docs/PROPOSAL_PROTOCOL4.md). Its rules can still change, and a chain made with it may then stop working with newer versions.
  - A coin has six decimals. Commands, explorer and wallet show and read them (`--amount 2.5`); contracts and the API count millionths.
  - The lowest fee, 0.1 coin, is a rule for blocks and not only what nodes ask for. A million gas costs a coin as before, parts of a million parts of a coin.
  - The reward is 30 coins for each second instead of 1,000 for each block, so that a busy chain does not make up to 30 times as many coins as a quiet one (O28). A leader is paid for the time between the two blocks before its own, because it
    could otherwise set its clock ahead and take the reward of the next ones, too.
  - Reading storage costs 12,000 gas and 2 for each stored byte. A block full of reads of 16 kB values from disk took 4.0 s and takes 0.2 s (O26). Calls cost twice as much (O11).
  - Contracts can ask for the time, and hear why another contract they called failed.
  - Leaders follow in a fixed order by stake.
- **F62: under protocols 1 to 3 a leader can choose who leads next, itself included, whatever its stake.** Found while the reward was designed. The hash of a block chooses the next leader, and the maker of the block can try hashes. In a test a validator with a tenth of the
  stake leads 60 of 60 blocks. It cannot make a wrong block or take coins, but it can collect every reward and fee and keep transactions out. It cannot be fixed without new rules; the draft has it fixed.
- **A trial run of a call**, on every chain: `POST /api/try` says what a call would do now, why it would fail and how much gas it uses; nothing is kept and nobody signs. The wallet tries each call before it asks for a signature, warns if it would fail, and buys
  a quarter more gas than the trial used. The gas field of the Contracts tab can stay empty.
- `qchain send`, `stake`, `delegate` and the others say so when an amount has more decimals than the chain knows; `--arg coins:2.5` writes an amount of coins for a contract. `QCHAIN_NEW_CHAIN_PROTOCOL` makes `init` use another protocol, for the test scripts.
- SDK: `time()` and `call_error()`. `qchain::local::Local::with_protocol(4)`. The example contracts are the same files, byte for byte, and run on both protocols.
- Tests: every contract test runs under both protocols; ten more for the draft (`src/protocol4_tests.rs`), and its rules a second time in JavaScript (`wallet-src/vectors_check.mjs`) and a third time in Python against a running network
  (`tests/protocol4_live.py`). Both fuzz targets that run the rules do it for the draft, too. A network half of v0.28.1 and half of this version passed the contract and delegation scripts.
- Measured: with 10, 20 and 30 validators each sends 1.4, 5.8 and 11 MB for each block, nearly all of it votes that the others have already (docs/BENCHMARKS.md). Until nodes pass on only what is missing, about 10 validators are the sensible limit.
- **Checks:** all 72 of `tests/run-all.sh`, 18 of them on networks of protocol 4, passed at the first run. 305 unit tests. Of 20 bugs planted in the new rules the tests found 16 at first; with two more tests
  of the leader order and one of the lowest fee they find all of them, and two planted after that (`src/turns.rs`, `src/protocol4_tests.rs`).

## v0.28.1 — a quiet chain answers at once, also when a validator is off (no protocol change)

Not audited. Consensus rules, gas, block encoding and wire messages are unchanged. Nodes run in one network with v0.19.2 and later, and no migration is needed from v0.21 or later.

- **F61 (Medium, liveness):** on a chain without traffic a payment took up to 28.7 s if the validator whose turn it was did not run, and 28 s once after a leader was restarted. Now at most
  4.2 s and 0.12 s, measured with four validators. The other validators no longer wait out the 30 s of an idle leader when there is a payment, and a leader that is restarted
  while it only waited still takes its turn. It helps as soon as more than two thirds of the stake run this version.
- The mark that prevents two proposals in one round, which is slashed, is now written to disk directly before a proposal is signed. A simulation of 3,000 quiet chains kills nodes
  just before and just after that moment; `tests/restart_idle.sh` kills validators of a running network 40 times.
- **Checks:** all 54 of `tests/run-all.sh` passed at the first run.

## v0.28.0 — contracts that describe themselves, and a project to copy (no protocol change)

Not audited. Consensus rules, gas, block encoding and wire messages are unchanged, so it works on today's chains and nodes run in one network with v0.19.2 and
later. No migration is needed from v0.21 or later.

- **A contract can say what its methods are for** (contracts/ABOUT.md): a text in its file with names, types and a sentence for each. The explorer and the wallet then show a form
  for each method, and answers, inputs and transactions by name instead of hex. Pages say that these are the contract's own words. `escrow`, `exchange`, `collection`,
  `standard_token` and `timelock` have one; it makes each call about 15,000 to 25,000 gas dearer. A contract without one is used as before.
- `/api/contract/<address>` has it as `about`; `qchain about --wasm <file>` shows it and says what is wrong with it.
- **A project to copy** (contracts/template): a small contract with its description and its tests. The tests run on `qchain::local`, a chain in memory with the interpreter, gas and
  fees of a real one, without a network.
- **Is it really made from that source?** `contracts/source-check.sh` builds a source and compares it with the code on the chain (contracts/SOURCE_CHECK.md). The node, the explorer and the
  wallet name a contract whose code is exactly one of the examples of this repository (`known` in `/api/contract/<address>`, contracts/known.txt).
- **A guide for contracts that keep other people's money** (contracts/SECURITY_GUIDE.md), with a review of the examples by their author. With this, part A of the
  contracts in docs/ROADMAP.md is done, except for pages of their own.
- **The explorer's form for reading a contract did nothing** when its page was reached by a link inside the explorer, because the page appears with an animation and the
  form was connected before that. Fixed. Turning a phone no longer empties a half-filled form.
- **F60 (Low, only with the experimental `--state-db` or `--low-memory`):** a start that found the state file damaged could end in a panic of the database library while closing that file, instead of
  writing it again from the blocks. A broken file is no longer closed by the library; it is given up and set aside.
- `qchain deploy`, `qchain upgrade` and the wallet buy enough gas for the size of the file. The exchange needs 2.03 million, and the old default was 2 million.
- Tests: `tests/about_ui.py` in a browser, with a contract whose words try to be HTML; `tests/template.sh`; `tests/source_check.sh`; `contracts_describe_themselves_correctly` asks every reading method of five
  contracts and compares the answer with the description; 100,000 files damaged at random.
- **Checks:** all 53 of `tests/run-all.sh`, all passed in the end. `web` had failed once: `tests/explorer_ui.py` asked for a page's heading before the page was there. It now waits for the heading; what it
  checks is the same, and it passed 4 of 4 times afterwards.
- docs/PROPOSAL_PROTOCOL4.md lists twelve decisions about new rules, with recommendations. Nothing of it is implemented.

## v0.27.0 — dealing with strangers: escrow, exchange, and things that exist once (no protocol change)

Not audited. Consensus rules, gas, block encoding and wire messages are unchanged, so it works on today's chains and nodes run in one network with v0.19.2 and
later. No migration is needed from v0.21 or later.

- **Escrow** (contracts/README.md): a buyer pays in, a seller delivers, an arbiter decides if they do not agree. The seller agrees to the digest of exactly this deal.
  Whoever does nothing loses the right to object, so no deal can be stuck.
- **Exchange:** a pool of two tokens, or of coins and a token, where anybody can change one into the other. 0.3 % stays for those who filled it; their shares are tokens
  of the standard. No owner. Every order names the least it accepts and the last block it is good for.
- **Collections of things that exist once (NFTs)**, with a standard, QNS-1 (contracts/NFT_STANDARD.md), the crate `contracts/nft` and the example `collection`. An item is a hash and a
  link; a permission is for one item and one move. A number fixed at the start limits how many can ever be made.
- **F59 (Low, example contracts):** coins sent by hand along with a method of a QTS-1 token stayed in the token for ever. Such a call fails now, and the coins go back. Tokens
  deployed before keep their code. The wallet never sent coins that way.
- **Nobody reading the output stops nothing any more.** `qchain deploy … | grep -q` could end with a Rust panic before it had saved the contract's name, and a node ended together with
  the program that read its log. Found because `tests/token_index.sh` failed once; `tests/start_errors.sh` checks both now, and v0.26.0 fails there.
- The wallet and explorer have no pages for the three new contracts yet: use the Contracts tab or the commands.
- Tests: `src/market_contract_tests.rs` has every refusal, the known ways to cheat, and 2,100 random calls against models. Of 33 bugs planted in the contracts one at a
  time all were found by it; one of them only after a test had been made stricter. Three new modes in the fuzz target `contract_exec` (1,444 executions in 8 minutes, 0 crashes).
  Three new sections in `testnet-contracts.sh`.
- The other seven example contracts are byte for byte the same.
- **Checks:** all 50 of `tests/run-all.sh` except `unit-debug`, which was not run on this version. 48 passed in the end; `state-low` failed, for a reason that is in older versions too and is fixed
  in v0.28.0 (F60).

## v0.26.0 — shared wallets and time locks (no protocol change)

Not audited. Consensus rules, gas, block encoding and wire messages are unchanged, so it works on today's chains and nodes run in one network with v0.19.2 and
later. No migration is needed from v0.21 or later.

- **Two contracts for keeping money** (contracts/README.md): `multisig`, a wallet that pays, sends tokens or calls contracts only when enough of up to 16
  owners agree, and whose approvals name the digest of what they approve; and `timelock`, coins or tokens that somebody gets later, all at once or little by little,
  counted in blocks. `src/wallet_contract_tests.rs` compares both with models over 1,500 random calls; twelve bugs planted one at a time were all found by the
  tests. The fuzz target `contract_exec` has a thief who tries to rob the multisig, and checks that the time lock holds exactly what it owes.
- **Shared wallets in the wallet page:** a tab `Shared` to make one, join by link, ask for a payment in coins or tokens, agree, take it back, pay, and change the owners.
  The page computes the digest from what it shows, refuses contracts with other code or with an admin, and warns of calls it cannot explain. The explorer shows the owners.
  `tests/shared_ui.py` does it with three people in three browsers, one of whom is lied to by the node.
- **Coins that a contract pays are in the receiver's list now**, in the wallet and the explorer. Receipts do not say who got coins, and they are part of the state root,
  so they stay as they are: the node notes it while it executes a block and keeps it in an index of its own (role `rpc`). New: `/api/account/<address>/contract-payments`,
  and `sent` in the receipt of `/api/tx/<id>`. On an existing chain the list begins at the first block after the update and says so; `qchain db rebuild` makes it
  complete. `qchain db verify --deep` checks it.
- **Checks:** all 50 of `tests/run-all.sh` passed (24 on the evening of 24 December, 26 the night after, on the same source).

## v0.25.0 — tokens: a standard, and tokens in the wallet and explorer (no protocol change)

Not audited. Consensus rules, gas, block encoding and wire messages are as in v0.24.1, so it works on today's chains and nodes run in one network with
v0.19.2 and later. No migration is needed from v0.21 or later; a node with the role `rpc` adds its token index at the first start.

- **A token standard, QTS-1** (contracts/TOKEN_STANDARD.md): name, symbol, decimals, supply, balances, transfer, allowances, and fixed events. `approve` names the
  allowance it replaces, so lowering one cannot be used against its owner. New crate `contracts/token`, new example `standard_token` with
  minting by an owner and burning. The five older examples are byte for byte the same.
- **Tokens in the wallet like coins:** balances, a choice of what to send, decimals, a review with the token's full address, and the history. Tokens that somebody
  sends stay apart until they are taken into the list; one with the symbol of a known token is marked; movements that a contract
  invents are not shown. Warnings before sending to a contract or to an unused address.
- **Explorer:** a page for each token (supply, who can make more, movements), the tokens of an address, token payments shown like payments.
- **Node, role `rpc`:** an index of token movements in `state.redb`. An existing chain gets it at the first start from the stored receipts, without executing blocks
  again; an older version can still open the directory. New: `/api/account/<address>/tokens`, `/api/account/<address>/token-transfers`,
  `/api/token/<address>`, `/api/token/<address>/transfers`. `qchain db verify` checks the index.
- Tests: `src/token_tests.rs`, `tests/token_ui.py`, `tests/token_index.sh`, a token mode in the fuzz target `contract_exec`. A bug put into the token on purpose
  (sending to oneself makes tokens) was found by the unit tests and by the fuzzer.
- A command that cannot reach a node, or loses it, says so in one sentence and ends with code 1; it was a Rust panic. After a lost connection it warns
  that a transaction may have arrived.
- `windows/testnet-up.bat` waits until the nodes answer before it writes their status. After an update the first start reads the whole chain (33 s for
  6,707 blocks on a laptop), and the script had asked after 12 s.
- **Checks:** all 49 of `tests/run-all.sh`, all passed in the end; two had failed first. The explorer test found that the address page waited for two round trips one after the
  other, which is fixed. `tests/net_faults.py` failed check C once (3 blocks in 15 s, at least 5 wanted): the stopped validator was the leader of three heights in a
  row, 4 s each, as designed (O23). It then passed 6 of 6 times; the check is unchanged.

## v0.24.1 — clocks that differ no longer cost blocks (no protocol change)

Not audited. Consensus rules, block encoding, wire messages and the files on disk are unchanged. Nodes run in one network with v0.19.2 and
later, and no migration is needed from v0.21 or later.

- **F58 (Medium, liveness), found by the second test between two homes:** a leader whose clock was behind the block before proposed an invalid
  block and lost its turn. With clocks 2.4 s apart 2,016 transfers took 139 s; now 15 s (BENCHMARKS.md, "Two laptops, second test"). A
  leader now never writes an earlier time than the block before it. Rules, encoding and wire messages are unchanged; it helps
  as soon as the side with the slower clock has it.
- `tests/slow_link.py` can set the far side's clock wrong (`CLOCK=<seconds>`).
- **Whole repository checked against the program.** Corrected: the whitepaper said key files are not encrypted (they are since v0.16.3), the architecture
  document that anchors are not checked by SPV (they are since v0.14), the testnet plan listed two fixed problems as open, `qchain init --help` called
  protocol 2 the current one (it is 3), and more of that kind.
- **Four test scripts had been broken for some time and nobody noticed,** because no list named them: `deploy/test-setup.sh`, `tests/wire-proof.sh` (which
  also reported success), `tests/proof_economics.py`, `tests/proof_anchor.py`. They still assumed unencrypted keys and a block every
  second. The node was not at fault; all four pass again; `wire-proof.sh` now checks
  what it records and `proof_economics.py` checks today's rules. `fuzz/run-all.sh` now fails when a target fails.
- **A node that cannot start says why in one sentence.** A port that is taken, a missing key file or a wrong `genesis.bin` ended with a Rust panic. Wrong
  files now end with code 2 as before for a bad passphrase; a port that is taken with code 75, after which systemd tries again. Test: `tests/start_errors.sh`.
- **Explorer search:** a page that arrived late wiped what the visitor had typed meanwhile, or the answer "Nothing found", and on the first page the next block wiped
  that answer. Both stay now. Found because the page test failed once in a full run; the test now delays the page on purpose.
- `windows/update.bat` replaces `qchain.exe` only when the build and all tests passed, and keeps the old one as `qchain-previous.exe`.
- The wallet's libraries stay at `@noble/post-quantum` 0.8.0 and `@noble/hashes` 2.5.0. Newer ones came out in December (0.8.1 on the 22nd): they rewrite the
  inner parts of ML-DSA for speed and name no security fix, so they wait for a later release.
- `tests/backup.py` G expected v0.24.0 not to start on a restored directory that must wait. It knows of the wait, so it may start: the test
  now checks that it follows the chain and signs nothing. Older versions still must not start.
- **So that it does not happen again:** `tests/run-all.sh` runs every check of a release and stops if a test script is missing from it, and `tests/docs.py`
  compares commands, options, files, constants and version numbers in the documents with the program.

## v0.24.0 — backup and restore, and a node that mends its own disk (no protocol change)

Not audited. Consensus rules, block encoding and wire messages are unchanged. Nodes run in one network with v0.23.x, and no migration is needed.

- **Backup (Phase 3a, `src/backup.rs`):** `qchain db backup` writes every finalized block and the genesis to one file, also while the node
  runs. `db check-backup` reads or executes it. `db restore` makes a node directory from it and executes every block first. No keys are
  in it.
- **A restored validator waits before it signs,** so that it does not sign a height twice. It follows the chain and signs nothing until a block made after the restore is
  final. Before, a validator that lost its disk had no safe way back. If the old machine still runs with the same key, it notices and
  waits on; it cannot notice one that is cut off at the time or started again later, so that machine must stay off. v0.19 to v0.23 do
  not start on such a directory while it waits.
- **Old blocks are checked while the node runs (Phase 3b, `src/scrub.rs`):** once a week, slowly. A block that has gone bad on disk is taken
  from another node, checked, and written to the same place. `/api/status` shows it (`stored_blocks`).
- **F57 (Low), the block log is no longer written in append mode:** each record goes to the place the database has for it, also if the file has lost its
  end under the running node. Found by the new test.
- **New tests:** `tests/backup.py`, `tests/scrub.py`, `tests/backup_big.sh`, `windows/backup-test.bat`, a ninth fuzz target (`backup_read`,
  which found one flaw in the new code before release) and 10 unit tests.
- **Tests for this release, all passing:** 172 unit tests (release and debug), clippy, selftest, `cargo audit`, NIST and JavaScript vectors,
  wallet bundle and contract builds identical; `tests/backup.py` with v0.19.2, v0.20.0, v0.21.1 and v0.23.1; `tests/scrub.py`; the 10 live
  scripts; `net_faults.py`; every storage test (crash at each step, corruption, roles, kills, full disk, 30 simulated power cuts, the state
  database in both modes); explorer, wallet and contract pages in Chrome; 9 fuzz targets for 30 s each; a ten-minute run with faults and
  one validator on v0.23.1. Run before the version was raised: a backup of 3.2 GB, and `backup-test.bat` on Windows 11. That one passed but for
  its last part: one of the laptop's chains, made by v0.13.2, cannot be executed by any version since v0.15. It says so now.
- **The wallet page's test reads the QR code with ZXing now.** OpenCV's reader found nothing in 147 of 3,000 good codes; ZXing read all
  3,000 as the right address. The page is unchanged.
- **Not tested:** two homes over the internet, Safari, Firefox, real phones.

## v0.23.1 — a new explorer and wallet, and pages that always load (no protocol change)

Not audited. Consensus rules, block encoding, wire messages and storage are unchanged from v0.23.0: nodes of both
versions run in one network, and no migration is needed. What changed is the web server and the two pages it serves.

- **Explorer:** each page starts with the thing it is about, drawn from the chain's own data. The first page shows the newest
  blocks as a row of solid blocks (higher when fuller, amber when they carry transactions, on top one lit cell for each
  validator that signed) and the outline of the next one with the number of transactions that wait for it. A
  block's page shows it in its place in the chain; the arrow keys walk along. A payment shows both addresses, the amount and
  its way to final; an address its worth and where its coins are; the validators' page who has how many votes and how many
  a block needs. Long lists show 50 rows first.
- **Wallet:** every transaction is shown before it is signed: amount, whole address, fee, what is left. It warns when
  nobody has used the address yet (addresses have no checksum, so a wrong letter loses the coins), says in which
  block a payment became final, shows the address as a QR code, and locks itself after 15 minutes. Addresses paid before fill
  in with one click; validators are chosen from cards that show what they keep, what you lent them and what you can collect.
- **For everyone:** usable by keyboard alone, every field labelled, colour contrast calculated for the colours in use, light and dark
  (text at least 4.5, field borders at least 3), large touch targets, less motion when the system asks for it.
- **Stones:** each address has a cut stone drawn from its bytes, to recognise it by. It proves nothing.
- **Safer pages:** both pages load nothing from other sites (the explorer used Google Fonts before), and a Content Security
  Policy allows scripts from the node only, none written into a page. The recovery words are no longer shown after typing
  the password into a visible browser prompt.
- **F56 (Low, availability of the pages):** on a node that had just started, a browser's first visit could hang: `tiny_http` 0.12.0 left
  two of six connections that came at the same moment without an answer until another one closed (10 of 10 tries). In
  every version up to v0.23.0. Blocks, votes and coins are not touched by it. Fixed with a copy of the library that has one changed condition
  (`vendor/README.md`), and a unit test that fails without the change.
- **Tests for this release:** 162 unit tests (release and debug), clippy, selftest, `cargo audit`, NIST and JavaScript vectors, wallet
  bundle and contract builds identical; all live network scripts; `net_faults.py` (all gating checks; the old count in check B
  reported 12 of 15 blocks); the hostile relay; storage crash points and `state_db.sh`; three tests in headless Chrome:
  `tests/explorer_ui.py` and `tests/wallet_ui.py` (both new) and `tests/wallet_contracts_e2e.py`; eight fuzz targets for 25 seconds each, no
  crash; 25 minutes of load with 11 faults where one validator ran v0.23.0: no failure. Not tested: Windows, Safari, Firefox and real
  phones, and the second test between two real homes. Not rerun, as nothing they test has changed since v0.23.0: slow lines,
  power cuts, full disk, random kills, legacy storage migration.

## v0.23.0 — blocks and transactions cross a slow line once (no protocol change)

Not audited. Consensus rules and block encoding are unchanged, no migration. New nodes use new messages
between themselves and the old ones with v0.22.0 and older nodes, so both run in one network. **On a slow line the
gain comes only when the nodes on both sides are updated.**

- **Why:** the first test between two countries (Pakistan and India, 2026-12-23, v0.22.0, two validators on
  each laptop) passed, but one block took 25 s under load. Rebuilt here with a 10 Mbit/s line, v0.22.0 stopped for good
  under load: each full block (1.6 MB) crossed the line several times, votes waited behind it, rounds timed out, and
  each timeout sent more (BENCHMARKS.md, "Slow lines").
- **Blocks go out as lists of transaction ids** (`src/compact.rs`). A node puts the block together from the
  transactions it has and asks for the ones it lacks. The result is checked against the header.
- **Transactions are announced by id** and fetched from one peer at a time, as many at once as the line carries
  (`src/relay.rs`). Two nodes in one place share the work of fetching.
- **Votes and blocks go before transactions** in what waits for a peer (`src/outbox.rs`).
- **What was lost is asked for** instead of everything being sent again every 1.5 s (`src/here.rs`).
- **Leaders** prefer transactions the other validators have already, and make smaller blocks when blocks take long.
- **Measured:** with 2,016 transfers at 10 Mbit/s: v0.22.0 halts, now all final in 21 to 25 s. On one machine the speed is the same
  (201 transfers per second, v0.22.0: 202) and the four nodes together send 4.6 MB per full block instead of 39.
- **F54 (Medium, liveness):** any peer could make a node refuse a good block by sending it a changed copy first. Fixed.
- **F55 (Medium, stored data):** any peer could make a node store a final block with a public key left out, so that the
  node could not rebuild its state from its own blocks. Fixed. Both faults are in every earlier version; neither could change
  a balance or make two nodes disagree on a block. New test `tests/evil_relay.py` shows both on v0.22.0.
- **Windows:** the friend's window of `duo-test.bat` now ends and checks its copies by itself.
- **Tests for this release:** 160 unit tests (release; debug before the version number was raised), clippy, selftest, `cargo audit`,
  NIST and JavaScript vectors, wallet bundle and contract builds identical; all live network scripts; `net_faults.py` (all
  gating checks; the old count in check B reported 12 of 15 blocks); storage crash, roles, corruption, `state_db.sh` in both
  modes, 40 random kills, 30 simulated power cuts, full disk; slow lines and the hostile relay; eight fuzz targets for 2
  minutes each, no crash; 33 minutes of load with 13 faults, and 24 minutes with 9 faults where one validator ran v0.22.0:
  no failure. The two-laptop scripts were rehearsed on two simulated homes. Not tested: Windows, and a second
  test between two real homes with this version. Not rerun: legacy storage migration, the wallet's browser test.

## v0.22.0 — accounts and contracts on disk (experimental), faster block checks (no protocol change)

Not audited. Consensus rules, block encoding and wire format are unchanged; v0.22.0 nodes run together with
v0.21.x nodes, and no migration is needed from v0.21.x. The new storage mode is off by default. A node
started without new options works as before, only checks signatures in parallel and warns about disk space.

- **`--low-memory` (Phase 2 steps 5a and 5b, off by default, experimental, protocol 3):** the node keeps accounts, contract
  storage and contract code on disk only and reads them when needed, each read checked up to the state root. With 1M
  accounts, 200,000 of them with a public key, memory falls from 731 to 78 MiB; with 1M contract storage entries from
  424 to 78 MiB. It is slower, and **not for validators where strangers can deploy contracts**: a block full of storage
  reads can take seconds, because read gas was priced for state in memory (O26). Details, tests and limits: STORAGE.md.
- **Opening the state file (step 5c)** no longer reads all of it, so a start takes the same time whatever its size. A
  panic of redb on a broken file is treated as damage: the file is set aside and the state written again, instead of
  the node crashing at every start. 400 kinds of damage tested, never a wrong value.
- **Full disk (F53, Low):** a start on a full disk could leave unfinished copies in `quarantine/` that took the space
  freed for it. Fixed. The node now warns below 2 GiB of free space, and `/api/status` shows `disk_free_mb`. New
  test `tests/disk_full.sh` fills a validator's disk under load: 26 of 26 times it stopped cleanly and went on later.
- **Transaction signatures of a block are checked on several cores** (`good_signatures` in `chain.rs`), for new blocks, sync,
  replay and `db verify`. No rule changes: only a good result is used, and a transaction not shown to be good is checked the
  old way, so every refusal has the same reason. A test compares 254 good and faulty blocks with one-by-one execution;
  a chain of 227,030 transactions gives the same state root. On average 17 and 29% less time on two chains with 2 cores (BENCHMARKS.md).
- **Windows laptop:** `state-db-test.bat` with a `--low-memory` validator, 5 kills and a damaged state file: 24 of 24
  checks passed (small chain, 41 blocks).
- **Long run:** `tests/soak.py`, two hours of load with 83 faults (kills, freezes, damaged state files): no failure, all
  four chains re-executed and equal.
- **Two ways to run a node** are now described in the README: normal (default) and `--low-memory`. Both ran with 512 MiB of
  memory per validator, 380,000 accounts and load (`tests/small_memory.sh`).
- **State files of v0.21.3 (`--state-db`)** have an older layout. v0.22.0 recognises it and writes the state again from the
  blocks at the first start; going back to v0.21.3 does the same. Checked in both directions on a node folder with
  49,080 transactions; nothing else in the folder changes.
- **Contract unit tests** now execute every block a second time on a chain with its state on disk.
- **Tests for this release:** 151 unit tests (release and debug), clippy, selftest, `cargo audit`, NIST and JavaScript
  vectors, wallet bundle and contract builds identical; all ten live network scripts, `net_faults.py` (all gating
  checks; the old count in check B reported 14 of 15 blocks), storage crash 23/23 (32/32 with `--low-memory`), roles 12/12,
  corruption 33/33, 40 random kills with `--low-memory`, 30 simulated power cuts, `state_db.sh` 27/27 and 29/29, full disk;
  eight fuzz targets for 3 minutes each, no crash. The last check of the Windows laptop was on the build before the
  v0.21.3 state file fix. Not rerun: legacy storage migration, the wallet's browser test.
- `/api/contract/<address>` has a new field `storage_listed`; when it is false, the entry fields are null or empty.

## v0.21.3 — consensus restart fix, experimental state on disk (no protocol change)

Not audited. Consensus rules, block encoding and wire format are unchanged; v0.21.3 nodes run together with
v0.21.0 to v0.21.2 nodes, and no migration is needed. **Validators should update: F52 can halt a chain.**
The state on disk is off by default and saves no memory yet.

- **Consensus restart fix (F52, High, liveness):** a validator stopped right after signing a precommit, before
  sending it, could halt the chain for good when its vote was needed (three equal validators, or four
  with one down). After a restart it now sends that same vote again. All earlier versions have this fault.
  No rule, encoding or message changes; old and new nodes run together. Found when the crash test halted
  by chance; the new crash point `before_precommit_sent` shows it every time.
- **`fips204` 0.5.1 to 0.5.2 (RUSTSEC-2026-0707, low):** the ML-DSA library's signing could compile to branches
  that depend on the private key on some targets. The advisory found none in x86_64 or aarch64 release
  builds. The source difference was read: same results, only masks hidden from the optimizer. NIST vectors,
  our test vectors and the independent JavaScript implementation all still match.
- **Phase 2, steps 2 to 4 (`--state-db`, off by default, experimental):** a protocol 3 node can also keep its
  whole state on disk: accounts, validators, delegations, contracts, their code and storage. At every block
  it compares each tree's root with the state in memory, and the state root with the block's header. A
  difference is logged and switches it off; while it runs the node works from memory. At start it loads
  the state from disk and re-executes only the blocks after it, only if every record checks out and the state root is
  the one in the stored block's header; otherwise it discards it and starts as before. `qchain db verify` checks
  it. Live test: `tests/state_db.sh` (20,032 transfers, contract calls and an upgrade, restarts, SIGKILLs).
  Also passed with it on: `testnet-contracts`, `testnet-delegate`, `testnet-byzantine`, `testnet-recovery`,
  `storage_crash.sh` (with a new stop point after public keys are written), 40 random kills and 30 simulated
  power cuts. A directory with this data still works with v0.21.2.
  On Windows `windows/state-db-test.bat` passed (small 3-validator chain, 5 kills).
- **The state is written by another thread, up to 16 blocks at a time, to its own file (`trees.redb`).** On the
  laptop some blocks had taken 3 to 5.5 s to save, because its SSD now and then takes seconds to sync. Blocks no
  longer wait for that: with a block a second and one sync of 6.6 s, none did. A restart re-executes the
  blocks after the stored state, at most 65. Details in STORAGE.md, numbers in BENCHMARKS.md.
- **Windows, every node:** database files are marked sparse and synced through their own handle
  (`src/dbfile.rs`). A write after the file had grown could take 2.2 s, a read during a sync 7 s.
- **Fix:** `examples/blockcache_mem.rs` used a glibc function, so a plain `cargo test` or
  `cargo build --examples` failed to link on Windows. It now builds there and says it needs Linux.
- **Building a tree for a new or loaded map** is faster (one hash per node); roots are unchanged. This speeds
  up starts with a large state for every protocol 3 node.
- **Phase 2 started, step 1 (`src/statedb.rs`):** protocol 3's Merkle trees, account records and public keys
  on disk, with every read checked against the root. Tests compare its roots with the in-memory trees
  over random batches; new fuzz target `state_tree`; benchmark `examples/statedb_bench.rs`. With 10M
  accounts, saving a block of 600 updates takes 0.13 s and computing its root 0.17 s (median). A first
  layout, one record per tree node, took over the 1 s block time and was replaced; both are in
  BENCHMARKS.md. Debug builds now optimise the SHA3 crate, for test speed only. Steps: STORAGE.md. `fuzz/run-all.sh` now also runs `store_record`, which it had missed.
- **Opt-in consensus trace:** `QCHAIN_TRACE_CONSENSUS=1` makes a node print proposals, votes, timers and
  timeouts with millisecond timestamps (`TRACE t=…`). Off by default; it only adds log lines.
- **`tests/net_faults.py` check B:** B-time (per-height bounds from the timeout schedule) now decides the
  check; the original count is still printed with PASS/FAIL and listed at the end
  (`NF_COUNT_GATING=1` makes it decide again). Every `qchain status` call has a 5 s timeout, and check B
  fails as "measurement not valid" when a read takes 2 s or more (one read had taken 68.9 s and
  stretched the 30 s window to about 99 s).
- **Check C explained:** traced runs show the round-2 heights at a crash come from the validator
  isolated in scenario B still syncing (starting the height 1.7–3.8 s late as round-0 leader) while
  the killed validator is the round-1 leader (AUDIT_PREP O23).
- **Check C precondition:** scenario C now starts only after validator 3 has finalized 3 heights since its
  last sync (a failure if that takes over 60 s). What C asserts (5 blocks in 15 s) is unchanged. 36 runs:
  C passed 36 (it had failed 8 of 40); the smallest result was +5, exactly the threshold, in 3 runs, so C still
  depends on the leader schedule and can fail in a correct run. The old check B count failed 9 of 36.
- **B-time race fixed:** the log reader could be stopped up to 50 ms before it saw the last height, which
  B-time then reported as unseen (1 failure in the 3 runs before the fix; 36 of 36 passed after it).
- **Laptop:** v0.21.2 migration test on new copies: ALL PASS, `db migrate` peak 176–177 MB on the 602 MB
  chain (was 532–533 MB with v0.21.1).
- **Tests run for this release:** fmt; clippy `-D warnings`; 147 unit tests in release and debug; selftest;
  `cargo audit`; JS vectors and NIST KATs; wallet bundle identical to the committed file; 8 fuzz targets for
  15 to 90 s each, 0 crashes; live scripts testnet, byzantine, delegate, genesis, recovery, leader, public,
  anchor, contracts and anchor-replay; storage_crash 22/22, storage_roles 11/11; `net_faults.py` all pass, check
  C included. On the same code before the version number changed: storage_crash with `--state-db`, storage_corrupt
  33/33, 40 random kills and 30 simulated power cuts with `--state-db`, `state_db.sh` 26/26; on the Windows
  laptop `state-db-test.bat`, before the `fips204` update. While preparing the release the new unit test
  for the writer thread failed several times: it relied on the disk's speed to find the writer busy. The
  test now stops and starts the writer itself; the node's code did not change.
  Not rerun: storage_migrate and legacy_bigchain (the migration code is unchanged), wallet e2e.

## v0.21.2 — storage tools fixes, follow-up tests (no protocol change)

Not audited. Node, consensus, block encoding, wire format and on-disk layout are unchanged from
v0.21.1; only the `qchain db` tools changed (`src/dbtool.rs`). v0.21.1 and v0.21.2 nodes run together;
no migration. Phase 2 has not started.

- **`db verify` no longer calls a normal crash state damage (F50):** a stop between appending a block to
  the log and committing the database leaves that block in the log only; the node always adopted it, but
  `db verify` reported "tip.bin does not follow the log". It is now noted, and `--deep` includes the block.
  Found by the new power-cut test; `tests/storage_crash.sh` now verifies each directory as the crash left
  it (v0.21.1 fails 2 of these checks, v0.21.2 passes all 14).
- **`db migrate` memory bounded by block size (F51):** a commit every 64 blocks or 16 MiB, read-back 32
  blocks at a time; 379 MB → 153 MB peak on a 549 MB chain of large blocks, same tip, state root and bytes.
  The laptop's 602 MB chain (532 MB with v0.21.1) has not been rerun with v0.21.2.
- **Simulated power-cut testing:** `tests/powercut/powercut_fs` (a custom FUSE filesystem on Linux that
  drops unsynced writes and directory entries) and `tests/storage_powercut.sh`; 180 cuts on the fixed
  tools, nothing final lost, no double-sign (docs/POWER_LOSS.md). A simulation only: not real hardware,
  not Windows, not a hardware power-loss validation.
- **Laptop migration test:** `windows/migrate-test.bat` migrated copies of all 8 node folders of `pubnet`
  and the 602 MB `pubnet-protocol2` with v0.21.1: ALL PASS, originals unchanged (BENCHMARKS.md).
- **Memory under load:** `tests/memory_plateau.sh`. Validators level off at 112–177 MiB; an rpc node
  levels off at about 221 MiB (peak 230 MiB) after its database cache fills. STORAGE.md now says to plan
  256 MiB for an rpc node.
- **`net_faults.py`:** check B gets a time-based check next to the unchanged count (`B-time`, per-height
  bounds from the timeout schedule); check C prints a per-height timeline. 30 runs: count check B failed
  11, B-time 0; check C failed 6, with two crash-time heights needing round 2 (O23).
- **Tests run for this release:** fmt; clippy `-D warnings`; 139 unit tests in release and debug;
  selftest; `cargo audit`; JS vectors and NIST KATs; wallet bundle and a clean contract build identical
  to the committed files; 7 fuzz targets for 60 s each, 0 crashes; all 10 live scripts and
  `testnet-idle.sh`; storage_crash 14/14, storage_corrupt 32/32, storage_migrate 15/15, storage_roles
  11/11, storage_kill_loop 40/40, legacy_bigchain all, powercut selftest 12/12, storage_powercut 60
  cuts all pass; net_faults_timing all; wallet e2e all. **`tests/net_faults.py`: 1 FAILED, check C**
  (+3 blocks in 15 s; the three heights after the kill each needed round 1). Check B's count passed
  (+15) and B-time passed. The check is unchanged.

## v0.21.1 — storage review fixes, explicit database cache (no protocol change)

Not audited. Protocols 1–3, the block encoding, the wire format and the on-disk layout (record format,
`STORAGE` format 1) are unchanged; no migration is needed from v0.21.0. v0.21.0 and v0.21.1 nodes run in
one network, as do v0.19.2 and v0.20.0 (tested: `testnet-idle.sh` with a v0.19.2 validator,
`tests/storage_migrate.sh` with v0.20.0 validators). Findings from the Phase 1 engineering review:
AUDIT_PREP.md F45–F49. Phase 2 has not started.

- **Damaged database no longer crash-loops the node (F45):** redb checks every page when `state.redb` is
  opened, and a panic inside redb's open is caught. A damaged file is refused with `qchain db rebuild` as
  the fix. Before, 20 flipped bytes made every restart exit with a panic.
- **Transaction lookups check the index (F46):** `/tx/<id>` answers only with a transaction whose id
  matches; an inconsistent index gives HTTP 500 and a log line instead of a panic or a wrong answer.
  Receipts are checked the same way.
- **Missing `STORAGE` is not mistaken for an old directory (F47):** refused with `db rebuild`, which
  writes `STORAGE` again after checking chain id and genesis. Before, the node suggested `db migrate`.
- **A second migration keeps the first preserved copy (F48):** `db migrate` after a rollback writes to
  `legacy-v0.20-<time>/`; `legacy-v0.20/` is never replaced.
- **`db verify --deep` memory bounded (F49):** 579 MB → 149 MB on a 549 MB chain, same state root.
- **`--db-cache-mb` (`QCHAIN_DB_CACHE_MB`):** redb's page cache, on `qchain node` and `qchain db …`.
  **Default 64 MiB, as before.** The node prints both cache sizes at start. Memory is about block cache
  + database cache + network queues; STORAGE.md and BENCHMARKS.md ("Where the memory goes") explain the
  measurements.
- **New tests:** `tests/storage_corrupt.sh` (8 kinds of file damage), `tests/storage_kill_loop.sh` (40
  random SIGKILLs of a live validator), `tests/storage_roles.sh` (validators without indexes; rebuild
  reproduces the indexes), `tests/legacy_bigchain.sh` (a 549 MB protocol-2 chain built by v0.19.2,
  migrated, verified and exported back byte for byte), `tests/net_faults_timing.py` (time per height
  under faults), a second-migration check in `tests/storage_migrate.sh`, `examples/redb_crash_check.rs`,
  `examples/blockcache_mem.rs`.
- **Tests run for this release:** fmt; clippy `-D warnings`; 139 unit tests in release and debug;
  selftest; `cargo audit`; JS vectors and NIST KATs; wallet bundle and contract builds identical to the
  committed files; 7 fuzz targets for 60 s each, 0 crashes; all 10 live scripts and `testnet-idle.sh`;
  storage_crash 10/10, storage_corrupt 33/33, storage_migrate 15/15, storage_roles 12/12,
  storage_kill_loop 40/40 clean, legacy_bigchain all; net_faults_timing all; wallet e2e all.
  **`tests/net_faults.py` check B failed in 2 of 2 runs** (+13 and +14 blocks in 30 s against a threshold
  of 15; it passed in a run earlier the same day). The node logs show 5 of 14 heights needing round 1 with
  a missing leader, none needing round 2: the timing dependence described in O23, not a new fault. The
  check is unchanged.
- **Not tested:** power loss or kernel crash (O24), the storage suites on Windows, the laptop's real
  602 MB `pubnet-protocol2` directory, and a run long enough to see the memory plateau (O25).

## v0.21.0 — storage Phase 1: checksummed block log, on-disk indexes, migration tools (no protocol change)

Not audited. Protocols 1–3, the block encoding and the wire format are unchanged. v0.19.2, v0.20.0 and
v0.21.0 nodes run in one network: tested with a rolling migration of a live network
(`tests/storage_migrate.sh`) and with v0.19.2 validators in `testnet-idle.sh`.

**The on-disk layout changes.** Each node directory is converted once with `qchain db migrate --dir D
--key K` (Windows: `update.bat` does it). A v0.21 node refuses an unconverted directory instead of
converting it silently. `qchain db export-legacy` converts back. Findings: AUDIT_PREP.md F40–F44.

- **Block log in segments (F40):** `blocks/seg-NNNNNN.qlog`, 256 MiB each. Each record carries height,
  block hash and a CRC32C, checked on every read. Flipping any byte of a record is caught (unit test
  over every byte); a new fuzz target, `store_record`, accepts a record only if it is its block's exact
  encoding.
- **Database `state.redb` (F41):** redb 5.0.1 (pinned). It holds block locations and hashes, the
  committed height, and on the `rpc` role every transaction location, account history and receipt
  since genesis. Before, these were in memory, and receipts were capped at 200,000. Each block is
  appended to the log (synced), then `tip.bin` is written, then one durable database transaction runs.
  `--role validator` keeps no indexes, and its API says so instead of returning empty results.
- **One process per directory (F42):** an OS lock on `LOCK`.
- **Tools (F43):**
  - `db migrate`: copies, re-encodes with identical bytes, re-executes, reads back and compares,
    writes `STORAGE` last, keeps the old files, and can be re-run after an interruption.
  - `db verify [--deep]`: checks every record, the database and `tip.bin`, and reports duplicate
    transactions.
  - `db export-legacy`: rollback.
  - `db rebuild`: rebuilds the database from the log.
- **Crash injection (F44):** `--features failpoints` aborts at 5 points of the commit path, including
  half a record written. `tests/storage_crash.sh` recovers from each, and `db verify --deep` is clean
  afterwards with no duplicate transaction.
- **Fixes found while testing:**
  - A damaged block in the middle of a replay batch cut the log back to the start of the batch; now
    the blocks before it are kept.
  - Indexes could claim heights they lacked after a `--repair-store` cut; now indexing is contiguous,
    and a cut through indexed blocks rebuilds them at once.
- **redb at state scale (condition for Phase 2):** `examples/redb_bench.rs`, run at 1M accounts (all
  with public keys) and 10M (20% with keys; 10M with every key would need about 57 GB, more than this
  machine had).
  - A 600-update block commits in 198 ms at 1M and 251–258 ms at 10M.
  - Reads: 578,000 per second at 1M, 140,000 at 10M.
  - Reopening after a kill took **115.7 s at 10 GB without quick-repair, 0.00 s with it**. So every
    store write now uses redb's quick-repair.
  - 1,952-byte public keys leave B-tree pages half full (about 2.5x the packed size). Phase 2 will
    store them elsewhere.
- Checks run on the final build:
  - unit tests: 139 (release and debug);
  - clippy (also with `failpoints`), fmt, selftest, and `cargo audit` (clean, redb and crc32c
    included);
  - JS vectors and NIST KATs, wallet bundle identical, example contracts identical;
  - fuzzing 60–184 s each of `store_record`, `state_machine`, `codec_decode`, `p2p_handshake` and
    `contract_exec`: 0 crashes;
  - all 10 live scripts. `anchor-replay.sh` now migrates its v0.15.1 fixture first;
  - `testnet-recovery.sh` 11/11, `testnet-idle.sh` 11/11, `tests/storage_crash.sh` 9/9,
    `tests/storage_migrate.sh` 13/13;
  - `tests/wallet_contracts_e2e.py` 14/14 and `tests/net_bench.py` (199.4 tx/s);
  - laptop contracts chain copy: migrated, deep-verified, and exported back byte-identical.
- **`tests/net_faults.py` is flaky:** 13/14, 13/14 and then 14/14 on the final build, with a different
  check failing each time (B: +12 blocks in 30 s, needs 15; C: +4 in 15 s, needs 5). v0.20.0 in the same
  harness also failed B (+11). These are timing thresholds with one validator missing; see
  BENCHMARKS.md. The flakiness is not resolved.
- **Memory:** with the default 64 MiB block cache, memory was still rising 618 bytes per block at
  10,000 blocks. With an 8 MiB cache it was flat (58 bytes per block). Details in BENCHMARKS.md.
- **Not done** (later phases): disk-backed state (Phase 2); archive history, backup and restore,
  scrubbing, and disk-space monitoring (Phase 3).

## v0.20.0 — storage Phase 0: bounded block memory, verified snapshots, idle pacing (no protocol change)

Not audited. Protocols 1–3, the encoding, the wire format and the block files are unchanged. v0.19.2 and
v0.20.0 nodes run in one network: tested with 1 and with 2 of 4 validators on v0.19.2. A v0.19.2 binary
also starts on a directory a v0.20.0 node wrote, so a rollback works. This is Phase 0 of the approved storage
design (docs/STORAGE.md). Findings: AUDIT_PREP.md F34–F39 and O16.

- **Blocks in memory are capped in bytes (F34):** `--block-cache-mb`, 64 MiB by default, counted as
  estimated heap bytes and recounted when a block's votes are dropped. Older blocks are read back from
  `blocks.bin`. Over 10,000 blocks, memory levelled off at about 78 MiB. After the cache filled it grew 358
  bytes per block, against about 15 KB per block before. That remainder comes from the state and explorer
  indexes, which are still in memory (Phases 1–2).
- **Verified state snapshots (F35):** every 1,000 blocks (`--snapshot-every`), `snapshot.bin` holds the
  state after H and after H−1. At start it is used only if both roots match the stored headers of blocks
  H and H−1, the blocks link, and the chain, genesis and checkpoints match. The validator set that
  certified block H is computed from the verified parent state; an unreleased draft read it from the file
  unchecked. If a later block fails on top of the snapshot, the snapshot is set aside and the node replays
  from genesis. Restart at height 10,077: 0.87 s from the snapshot, 15.0 s with `--verify-all`.
- **No silent deletion of stored blocks (F36):** only a torn final write is cut automatically. Damage inside
  `blocks.bin`, or a failing stored block other than the tip, makes the node refuse to start (exit 3) with
  the reason, until it is started with `--repair-store`. Everything cut goes to `quarantine/` first.
- **Storage errors stop the node cleanly (F37):** `FATAL: storage write failed`, exit 74, instead of a
  panic. **`tip.bin` and snapshots are fsynced through the directory (F38).** `receipts.bin` keeps every
  contract receipt for the API.
- **Idle pacing (F39, node policy):** with an empty mempool, a block every 30 s (`--idle-block-ms`)
  instead of every second, and a transaction ends the wait. Idle disk growth with 4 validators drops from
  1.15 GB to about 39 MB a day. Live scripts set `QCHAIN_IDLE_BLOCK_MS=1000` to keep their timing.
- New tests:
  - unit tests `snapshots_are_checked_against_stored_headers`, `the_limit_is_bytes_not_blocks`, and
    `memory_is_bounded_and_every_height_reads_back`;
  - `testnet-recovery.sh` extended from 3 to 9 cases;
  - `testnet-idle.sh` (pacing and mixed v0.19.2 networks);
  - `tests/memory_flat.sh` (memory over 10,000 blocks, restart timing).

  The snapshot unit test covers protocols 1–3: a chain resumed from a snapshot reproduces every later
  state root, and 12 forged or mismatched snapshots are refused.
- Checks run on the final build:
  - 136 unit tests (release and debug), clippy, fmt, selftest, and `cargo audit` (clean);
  - JS vectors and NIST KATs, wallet bundle identical, example contracts rebuilt identical;
  - fuzzing: `state_machine` 83 s, `codec_decode` 61 s, `p2p_handshake` 61 s, `contract_exec` 153 s, with
    0 crashes;
  - all 10 live scripts, plus `testnet-recovery.sh` (9/9) and `testnet-idle.sh` (11/11);
  - `tests/net_faults.py` (14/14), `tests/wallet_contracts_e2e.py` (14/14; first reported as 15/15, a miscount that included the summary line), and `tests/net_bench.py`
    (206.7 tx/s, BENCHMARKS.md).
- Not done (later phases): checksums per record, on-disk state and indexes, the redb benchmark at 1M and
  10M accounts, disk-space monitoring, and a test on a really full disk.

## v0.19.2 — security and network review (no protocol change)

Not audited. Protocols 1–3, the encoding and the wire format are unchanged: v0.19.1 and v0.19.2 nodes run
the same chains together. (A v0.19.1 node syncing from a v0.19.2 node should still progress, but only one reply
per new block, because old receivers only re-ask after a full 201-block reply; reasoned from the code, not
tested. Upgrade nodes that sync.) Full findings: AUDIT_PREP.md
F26–F32 and O16–O22. Each was reproduced on a live 4-validator network before the fix and re-run after.

- **Sync (F26, critical for joining and recovery):** replies are capped at 8 MiB, not just 200 blocks. Before:
  after a 20,032-transfer load a fresh node synced 400 blocks and then looped disconnect/reconnect forever
  (replies over the 16 MiB frame). After: 28 blocks / 8.0 MB per reply, synced to the tip, 0 disconnects.
- **Read-only calls off the consensus thread (F27):** clients under the rate limit could stop finality
  (40 → 1 block per 40 s). Views now run on worker threads on an O(1) state snapshot, and costly requests
  count for more in the rate limiter. Same attack after: 29 blocks per 30 s (baseline 29), attackers banned.
- **`fetch-genesis --sha3` (F28):** refuses a genesis whose hash does not match; warns without it.
- **Heartbeat (F29):** quiet node peers are pinged after 5 s and dropped after 15 s of silence; sockets
  have a 20 s write timeout. Recovery after a 60 s 2 vs 2 split: 46–49 s before, 5.2 s after.
- **IPv6 per /64 (F30), frame buffers grow as data arrives (F31), one mempool transaction per
  (sender, nonce) (F32).**
- **`fips204` 0.5.0 → 0.5.1 (F33, RUSTSEC-2026-0682):** a possible 32-bit overflow in ML-DSA verification
  of an attacker-chosen key (no known trigger; with overflow checks it would crash the node). Results are
  unchanged for every input 0.5.0 handled: NIST vectors match and the v0.15.1 fixture chain replays.
- Checks run on the final build: 132 unit tests (release and debug), clippy, selftest, `cargo audit` clean,
  JS vectors and NIST KATs, wallet bundle identical, fuzzing 75 s each of `p2p_handshake`, `codec_decode`,
  `contract_exec`, `state_machine` (0 crashes), all 10 live scripts, `tests/wallet_contracts_e2e.py`
  (15/15), `tests/net_faults.py` (14/14).
- New tests: `tests/net_faults.py` (real packet loss with iptables: splits, isolation, crash, rolling
  restart, agreement; 14/14 pass), `tests/net_bench.py` (throughput, latency, CPU, memory, bandwidth,
  disk per node), unit tests `sync_replies_fit_one_frame_and_reach_the_tip`, `ipv6_limits_count_per_64`.
- New docs: `docs/BENCHMARKS.md` (measured on one 2-vCPU machine: 200.7 tx/s, finality p50 1.01 s, ~168 KB
  sent per validator per idle block, memory +~15 KB per idle block), `docs/TESTNET_PLAN.md` (what an
  independently operated testnet needs and how to get there). SECURITY.md, AUDIT_PREP.md, WHITEPAPER.md and
  PROTOCOL_SPEC.md (node policy, §11 and §13) updated.
- Still open and important: blocks kept in memory (O16), vote bandwidth growing with validators² (O17),
  fee-ordered mempool (O18), wallet served by the node (O19), the laptop testnet is single-operator (O20),
  contract calls about 2x underpriced on a laptop (O11, a protocol change).

## v0.19.1 — whole-repository check (no protocol change)

Not audited. Protocols 1–3 and the wire format are unchanged: v0.19.0 and v0.19.1 nodes run the
same chains together.

- Browser wallet: the Contracts tab can now upgrade a contract, hand its admin role to another
  address and give the role up for good (before, only the CLI could). The wallet checks the admin
  with `/api/contract` first and asks for confirmation before giving the role up.
- Node: account history (`/api/account`) also lists the transactions that name an address as a
  contract's admin (`Deploy` with an admin, `SetAdmin`).
- New `tests/wallet_contracts_e2e.py`: headless Chrome against a live 4-node network: create a
  wallet, faucet, deploy an upgradeable counter, call it, upgrade it to `counter_v2` (storage kept,
  new method works), hand over the admin role, give up the admin role of a second contract.
- Dead code: the crate-wide `#![allow(dead_code)]` in `lib.rs` and `main.rs` is gone, so unused code
  shows up as a warning again; the two leftovers it hid (an unread `Peer.dial` field in `node.rs`, an
  unused test helper) are removed.
- Checked and found in order: every match on a transaction kind (Rust, JavaScript, explorer, wallet)
  handles the contract kinds; every dependency is used; the wallet bundle rebuilds byte for byte;
  the example contracts rebuild byte for byte; the spec's constants table matches the code.

## v0.19.0, repository update (no code or protocol change)

- `windows/`: the scripts used for the laptop testnet are now in the repository (persistent testnet
  with encrypted keys, new contracts chain with demo contracts, gas benchmark, load test, Cloudflare
  link with retries). `setup.bat` installs Rust and then runs `update.bat`, which builds from the
  repository folder (git clone or "Download ZIP") or from the release tarball. The old `rebuild.bat`
  (v0.13) is replaced by `update.bat`. Everything the scripts create stays out of git.

## v0.19.0 — contract upgrades

Not audited. **Changes protocol 3** (the `Deploy` encoding and the contract record), before any public
network ran it: protocol-3 chains made by v0.18.x do not replay under v0.19. Protocols 1 and 2 are
unchanged.

- `Deploy` gains `admin: Option<Address>`; without one a contract is immutable forever.
- New transaction kinds: `Upgrade` (12, admin only) replaces a contract's code, keeping its address,
  storage and coins, and runs the new code's optional `migrate`; a failed upgrade keeps the old code.
  `SetAdmin` (13, admin only) hands the role to another address or gives it up for good.
- `init` and `migrate` cannot be called by transactions, views or other contracts.
- CLI `qchain deploy --admin`, `qchain upgrade`, `qchain set-admin`; the wallet can deploy upgradeable
  contracts; the explorer shows for every contract whether and by whom it can be upgraded, and when its
  code last changed. New example `counter_v2`.
- Tests: 4 new unit tests, the `contract_exec` fuzz target upgrades and gives up admin roles, live
  upgrade steps in `testnet-contracts.sh`, the new encodings in the conformance vectors (52 JavaScript
  checks).

## v0.18.2 — copying the state is O(1)

Not audited. No consensus change: encodings, state roots and test vectors are identical to v0.18.1.

- The state's maps (accounts, validators, delegations, reward records, contracts, code) and every
  contract's storage are now persistent maps (`imbl` 7.1) that share structure between copies. The
  node copies the state for every block and every pending-transaction check; at 1,000,000 accounts a
  copy now takes under 1 µs instead of 38 ms, and a block of 300 changed accounts (copy, changes, state
  root) about 6 ms. A contract's first write in a block no longer copies all of its storage.
- Cost: a single map update is 2–3x slower (about 1–3 µs, still small next to a 150 µs signature
  check); a 10,000-transfer load test ran at the same speed (216.5 vs 217.2 tx/s on 2 cores).

## v0.18.1 — calls between contracts, Merkle state root, benchmarked gas

Not audited. **Changes protocol 3** (contracts) before any public network ran it: a protocol-3 chain
made by v0.18.0 does not replay under v0.18.1. Protocol 1 and 2 chains are unchanged.

- **Calls between contracts**: `call` (SDK `qchain_sdk::call`) runs another contract with the caller
  as its sender, forwarded gas and optional coins; a failed callee is undone on its own and the caller
  gets a status; no re-entrancy (a contract on the call stack cannot be called again); at most 8
  deep. One transaction-wide ledger, undo log and event list, so an outer failure undoes everything.
  Events now name the contract that emitted them. New example: **dripper**, a token faucet that pays
  by calling the token.
- **Merkle state root** (protocol 3): every map that can grow (accounts, validators, delegations,
  reward records, contracts, code, contract storage) keeps a Merkle crit-bit tree up to date as it
  changes, and the state root combines their roots. At 1,000,000 accounts with 300 changed per block
  the root costs 5 ms instead of 175 ms. Checked after every block in every scenario test and fuzz
  target against a root rebuilt from scratch, and by an independent JavaScript implementation in the
  conformance vectors (48 checks).
- **Gas table benchmarked** (`gas_benchmark`): the slowest cases are now about 2 ns per gas on a 2-core
  machine. Calls pay 16 gas per byte of the callee's code (compiling an uncached contract cost 30x
  more time per gas than anything else: AUDIT_PREP F24); `call` and `call_indirect` cost 3 and 6;
  block gas limit 100 M (was 200 M).
- Fuzzing found that a Merkle tree could fall out of step after its change list was dropped (only by
  switching a state's protocol, which chains never do); fixed before release (F25).

## v0.18.0 — protocol 3: smart contracts

Not audited. **Consensus change for new chains only.** `qchain init` now creates protocol-3 networks
(`--protocol 1|2` for the older rule sets); existing protocol-1 and protocol-2 chains replay and run
unchanged, without contracts. All validators of a protocol-3 network must run v0.18.

- **Contracts**: WebAssembly modules deployed with `Deploy` and run with `Call` (transaction kinds 10
  and 11), executed by every validator in the wasmi interpreter (pinned to 2.0.6) with fuel metering.
  Each contract has its own storage and coin balance; it sees its caller, the coins sent, the block
  height, and can pay out its own coins, return bytes and emit events. No calls between contracts yet.
- **Gas**: the fee must be at least 1 coin per 1,000,000 gas; at most 20 M gas per transaction and
  100 M per block since v0.18.1 (checked before anything runs), plus 1 MiB of contract code and input per block. A
  failing contract keeps the fee and undoes everything else, including the coins sent with the call.
- **Determinism**: eager compilation, no floating point or other non-deterministic features, 1 MiB
  memory, call depth 256, fixed error strings, and receipts (success, gas, return value, events, error)
  in the state root. The gas used by the example counter is pinned by a test.
- **Tools**: `qchain deploy / call / view`; HTTP `/api/contract/<addr>`, `/api/receipt/<tx>`,
  `POST /api/view`; P2P `GetReceipt` and `View`; explorer pages for contracts and receipts; a
  Contracts tab in the browser wallet (read, call, deploy a `.wasm` file); `qchain selftest` runs a
  token, a failing call and an endless loop.
- **SDK**: `contracts/` (no_std Rust) with three examples: counter, token, piggy bank.
- **Security**: a contract could crash a node through wasmi's tail-call dispatch (native stack
  overflow in a debug build, found by our own test before release); wasmi now uses its portable
  interpreter loop in every build (AUDIT_PREP F23). New open items O11–O14 (gas table not benchmarked,
  storage hashed in full per block, host out-of-memory, view calls on the node thread).
- **Tests**: 10 new unit tests (end to end through blocks, hostile modules, limits, envelope check,
  receipts in the root), a new fuzz target `contract_exec` (0 crashes in its first run),
  `testnet-contracts.sh` (live, 4 validators), contract encodings in `docs/test-vectors.json` (checked
  in JavaScript too: 46 checks), and the browser wallet deploys and calls a contract against a live node
  (`wallet-src/interop.mjs`).
- Also: `Chain::replay_verify` replays under the chain's own protocol (it assumed protocol 1); HTTP
  request bodies may be 256 KiB (a deploy carries up to 64 KiB of code).

## v0.17.2 — `qchain loadtest`

No consensus or node change. New command `qchain loadtest --from <wallet> --txs N`: creates fresh
wallets in memory, funds them from one wallet (e.g. a testnet faucet), streams N one-coin transfers
through the normal mempool and BFT finality, and reports throughput. Checked on a local 4-validator
network: 3,008 transfers, all final, 192 tx/s end to end on a 2-core machine running all four nodes.

## v0.17.1 — running the explorer behind a tunnel

Not audited. No consensus change.

- The HTTP API takes the visitor's address from `CF-Connecting-IP` when a request arrives from this
  machine (a local tunnel such as `cloudflared` forwards every visitor from 127.0.0.1). Without this,
  all visitors shared one address: no rate limit applied (loopback is exempt) and the first faucet
  request blocked everyone else for 100 blocks. The header is ignored on any other connection, so a
  remote client cannot choose its own address. Checked with curl: two visitors each get the faucet once,
  a third address is rate-limited after its burst.

## v0.17.0 — protocol 2: reward index, downtime window

Not audited. **Consensus change for new chains only.** `genesis.bin` now records a protocol (rule set):
chains created before v0.17 are protocol 1 and keep replaying under their old rules (the v0.15.1 fixture
and the Bitcoin testnet4 anchor still verify); `qchain init` creates protocol-2 chains (`--protocol 1`
for the old rules). All validators of a protocol-2 network must run v0.17.

- Delegator rewards through a reward index: blocks no longer pay every delegator; `qchain claim`
  (transaction `ClaimRewards`) collects, and any change to a delegation settles it first.
- Downtime: jailed after more than 50 missed of the last 100 blocks (was 10 in a row), counted against
  the validators that were asked to sign.
- API: `/api/account/<addr>` shows each delegation's unclaimed rewards and the chain's protocol.
- Docs: `docs/PROTOCOL_SPEC.md` (the protocol in one document) and `docs/test-vectors.json`
  (conformance vectors, checked by the Rust tests and independently by `wallet-src/vectors_check.mjs`).

## v0.16.3 — handshake limits, API hardening, encrypted keys by default

Not audited. No consensus change: v0.16.2 and v0.16.3 nodes can share a network.

- Inbound handshakes are rate-limited per IP and capped at 32 in progress.
- HTTP API: account history and recent transactions come from indexes instead of scanning the chain;
  4 server threads; 20 requests per second per IP; cross-site POSTs refused (faucet abuse from other web
  pages); CORS only for reads.
- `init` and `keygen` encrypt key files by default and need `QCHAIN_PASSPHRASE_FILE` (or
  `QCHAIN_PASSPHRASE`). **Scripts that create keys without a passphrase must now pass `--plaintext`.**

## v0.16.2 — internal security review fixes

Not audited. **Upgrade every node:** v0.16.1 and earlier can be crashed by any peer (R1 below).
`MIN_DELEGATION` is a new consensus rule: all validators must run v0.16.2 before anyone delegates less
than 1,000 (existing chains, which have no smaller delegations, replay unchanged).

- Critical: `GetBlocks` with a huge start height from any peer crashed the node (integer overflow).
  Fixed, with a regression test and a proof of concept checked before and after.
- New delegations must be at least 1,000 coins.
- Outbound dial slots taken by addresses learned from peers are freed after 10 failed dials.
- HTTP responses forbid framing (clickjacking) and MIME sniffing.
- Full review, including open findings: docs/REVIEW_v0.16.2.md.

## v0.16.1 — fuzzing

Not audited. No change to consensus, encoding or the network protocol.

- Five libFuzzer targets in `fuzz/` (codec, Bitcoin SPV, anchor parsing, state machine invariants, P2P
  handshake over TCP), about 57 million executions in total, 0 crashes. Details and limits:
  docs/AUDIT_PREP.md, "Fuzzing".
- The crate is now a library plus the `qchain` binary, so the fuzz targets can call it.

## v0.16.0 — bincode removed, relay fee, validator cap

Not audited. Same bytes on the wire and on disk as v0.15: v0.15 chains load and replay unchanged, and
v0.15 and v0.16 nodes can run in one network as long as it has at most 100 eligible validators.

- bincode (unmaintained, RUSTSEC-2025-0141) replaced by `src/codec.rs`, our own serde encoder/decoder
  that writes exactly the bytes bincode 1 wrote, with strict decoding. Checked against golden vectors
  recorded from bincode, and against a real chain written by v0.15.1, which replays to the block hash
  anchored on Bitcoin testnet4. `cargo audit`: no advisories.
- Minimum relay fee 1 (mempool policy, not a validity rule). Evidence and unjail exempt; faucet payouts pay it.
- At most 100 active validators: the eligible ones with the most stake (ties to the lower address).
  Only they vote, count toward finality and are checked for downtime.
- Amnesia (lock-violation) slashing: deliberately not built; see docs/AUDIT_PREP.md O4 for why.
- First public Bitcoin anchor: qchain block 30 (anchor-demo network) in Bitcoin testnet4 tx
  fff94e32…348c, block 166456. Verified by SPV proof against an observer node: 12 confirmations, MATCH.
  `./anchor-replay.sh` repeats the check from the files in `docs/anchor-testnet4/`.

## v0.15.1 — networking hardening

- Inbound connection slots are reserved before the connection thread starts (a burst could exceed the cap).
- At most 8 inbound connections per IP address, handshakes included (loopback exempt).
- Faucet forgets addresses and IPs whose cooldown has passed.
- Every live network script passes (testnet, byzantine, delegate, genesis, recovery, leader, public, anchor).

## v0.15.0 — pre-audit fixes

Not audited. See docs/AUDIT_PREP.md for the full list of findings, fixed and open.
**Transaction ids change** (they no longer cover the unsigned public key), so blocks that contain
transactions hash differently: all nodes of a network must upgrade together, and chains with
transactions made by v0.14 cannot be replayed by v0.15. Empty blocks are unaffected.

- Transaction id malleability fixed: id = SHA3("qchain/txid/v2" || body || signature). Wallet updated.
- Evidence must arrive strictly within UNBOND_BLOCKS (an offender's unbonding coins escaped at the boundary).
- An offender cannot report its own equivocation (it got the 10% reporter reward back).
- Nodes refuse to vote for a proposal timed more than 15 s ahead of their clock.
- Dependencies: serde_json 1.0.157 (three advisories), x25519-dalek 3 / curve25519-dalek 5.1 (one advisory).
  Remaining: bincode 1 is unmaintained (no known vulnerability).

## v0.14.0 — Bitcoin confirmation proofs (SPV)

Not audited. Wire-compatible with v0.13 (no change to blocks, votes or the network protocol).

- New `src/spv.rs`: verifies that an anchor transaction is buried in Bitcoin without trusting whoever supplied
  it: txid with witness stripped (64-byte transactions refused), BIP37 partial merkle tree as returned by
  `gettxoutproof` / mempool.space (all of Bitcoin Core's consistency checks, CVE-2012-2459 duplicate subtrees
  refused, padding bits must be zero), merkle root match, linked headers, proof-of-work per header against the
  network's limit, minimum confirmations (default 6) and minimum total work (default 2^80 on mainnet).
- `verify-anchor` gains `--proof`, `--headers`, `--network`, `--min-confirmations`, `--min-work-log2`; hex
  arguments accept `@file`.
- `anchor-proof.sh <txid> <network>` fetches the transaction, proof and headers from mempool.space.
- Tests: real Bitcoin mainnet vectors (genesis block, its coinbase txid, block 1), every tree size 1-40 at every
  position, every single-byte change to a proof, broken and weak header chains, wrong network, segwit txid,
  fuzzing. `testnet-anchor.sh` now verifies a proof built by an independent Python encoder
  (`tools/regtest_proof.py`) against a live 4-validator network.
- Still not done: a checkpoint published on a public Bitcoin network (needs a funded wallet), automatic
  publication.

## v0.13 (Cargo version 0.13.0) — consensus rewrite, hardening, tests, docs

Not audited. Not production-ready. **Wire-incompatible with v0.12** (new vote, proposal and handshake formats;
all nodes of a network must upgrade together; v0.12 data directories can be replayed only if started from
genesis, v0.12 `lock.bin` is ignored).

### Consensus (the main change)
- Replaced the single-vote-per-height protocol by Tendermint-style propose / prevote / precommit with locking,
  unlocking by proof of lock, growing timeouts, round skipping and decide-in-any-round, as a pure state machine
  (`src/consensus.rs`) with a thin node adapter.
- **Fixed the v0.12 liveness hole**: an equivocating leader could split honest votes (e.g. 2-2 of 4 validators)
  and stall a height forever, because honest validators could never change their vote. Test:
  `sim_equivocating_leader_split_vote_recovers`.
- New signed formats: votes bind chain id, kind, height, round and value; proposals are signed by the round's
  leader and bind round and proof-of-lock round; precommit certificates carry their round and must be a single
  round from > 2/3 of the previous active stake.
- **Safe restarts**: `consensus.bin` (locks, valid value, every signed vote, proposed rounds, locked block
  bodies) is `fsync`ed and renamed before any vote is sent. Replaces `lock.bin`.
- Double-sign evidence is now vote-based (two different prevotes or two different precommits for one
  height/round) instead of two block headers; nodes detect and submit it automatically.

### Cryptography review (algorithms unchanged)
- Seed files are created with mode 0600 from the start (previously `init` used default permissions and
  `keygen` chmod-ed after writing) and are never overwritten.
- Handshake: frames are capped at 16 KB before authentication (previously up to 16 MB could be allocated by
  an unauthenticated peer); initiator and responder signatures now use separate FIPS 204 contexts.
- Added `CTX_PROPOSAL` and vote bytes that include the chain id.

### Staking / economics review
- **README said the block reward was 100; the code mints 1,000.** Documentation corrected to 1,000. No economic
  parameter was changed.
- Overflow hardening: quorum products, slashing percentages and reporter rewards now computed in `u128`;
  `minted`/`burned` use checked arithmetic; genesis supply is capped at 2^60 and duplicate genesis allocations
  are refused; release builds enable `overflow-checks`.

### Bitcoin anchoring
- Payload v2 `QCH2 | chain_id | height | hash` (48 bytes) — anchors can no longer be replayed across chains
  (v1 `QCHN` payloads are no longer accepted).
- Strict transaction parser (truncation, trailing bytes, segwit witnesses, absurd counts); typed errors.
- `checkpoints.txt` loader fails closed (bad line, height 0, conflicting hashes abort start-up; previously bad
  lines were silently skipped and the last duplicate won).
- Not implemented (needs external infrastructure): publishing, confirmation proof, automation. See `docs/SECURITY.md`.

### Tests
- `cargo test`: 59 tests (consensus rules and simulation, anchoring, crypto, handshake and malformed
  messages, replay, evidence, certificates, the full offline selftest).
- New live script `testnet-byzantine.sh` (4 independent validator processes + a late joiner).

### Docs
- New `docs/WHITEPAPER.md`, `docs/ARCHITECTURE.md`, `docs/SECURITY.md`, this file. README and DEPLOY corrected
  (block reward; DEPLOY referenced a wrong archive name, `qchain-v7.tar.gz`); DEPLOY gained validator
  operating rules and the anchoring procedure.

### Files changed vs v0.12
`Cargo.toml`, `Cargo.lock`, `README.md`, `DEPLOY.md`, `src/main.rs`, `src/crypto.rs`, `src/chain.rs`,
`src/consensus.rs` (new), `src/consensus/tests.rs` (new), `src/node.rs`, `src/p2p.rs`, `src/api.rs`,
`src/client.rs`, `src/demo.rs`, `src/anchor.rs`, `testnet-byzantine.sh` (new), `docs/*` (new).

### Known limitations
See `docs/SECURITY.md`. Most important: leader equivocation and lock violations are not slashable; vote gossip
does not scale to large validator sets; no SPV/publishing for Bitcoin anchoring; seeds are unencrypted on disk.

## v0.13 addendum: load test findings

Measured on one 2-core machine running 4 validators (not a realistic deployment):

- 10,000 genesis wallets: genesis 408 KB, nodes restart from disk at height 217 and continue (about 25 s to replay).
- 3000 transfers via the CLI (16 parallel processes): all finalized, about 12.6 tx/s (limited by one CLI process per transaction).
- New `qchain bench` (pre-signed, nonce-chained transfers over several connections): 2000 transactions finalized, 0 rejects.
- Finding: the leader used to put the whole mempool into one block. A 1456-transaction block took longer to verify than the propose timeout and cost 3 rounds (liveness held, but slowly). Fix: proposer-side policy `MAX_PROPOSE_TXS = 300` in `node.rs`. This is local policy, NOT a consensus rule; validators still accept larger blocks, so a malicious leader can still send one. A consensus-level block size cap is a known gap.
- After the fix: 2000 transactions, all rounds 0, 41 tx/s end-to-end. That figure is bounded by the client's submit pacing (the node limits each client to 50 requests/s), not a measured chain maximum.
- Per-client rate limiting was confirmed: a polling client that exceeded 50 requests/s was disconnected.

## v0.13 addendum 2: why 100,000 transactions were slow on 2 cores, and what was fixed

Measured with `cargo test --release scale_probe -- --ignored --nocapture` (ML-DSA-65 verify = 0.15 ms):

| Accounts | `apply_tx` before | after | `state_root` (every block, every node) |
|---|---|---|---|
| 1,000 | 0.7 ms | 0.16 ms | 9 ms |
| 10,000 | about 9 ms | 0.16 ms | 72 ms |
| 50,000 | about 56 ms | 0.16 ms | 364 ms |

1. **Fixed: `apply_tx` cloned the whole state for every transaction**, so cost grew with the number of accounts and 98% of the time at 10,000 accounts was copying, not signatures. Transfers now mutate in place with an exact undo on error (`transfer_fast_path_matches_general` compares it to the old logic, including overflow and self-transfer cases). Other transaction kinds still use the clone path.
2. **Fixed: after every block each node re-verified the signature of every pending transaction** (10,000 pending = about 1.6 s per node per block; with 4 nodes on 2 cores, blocks took about 5 s instead of 1 s). Mempool re-checks now skip the signature (it was verified at admission) via `apply_tx_sig_checked`. Never used for transactions inside a received block.
3. **Not fixed: `state_root` serialises and hashes the entire state every block** (72 ms at 10,000 accounts, 364 ms at 50,000). Fixing it needs an incremental or Merkle state commitment, which is a consensus-format change.
4. Not fixed: mempool cap is 10,000 (`MEMPOOL_MAX`), so 100,000 transactions must be streamed; per-sender mempool counting is O(mempool); each transaction is about 5 KB on the wire when it carries its public key.
5. Limits unrelated to code: one block per about 1 s plus the 300-transaction proposer cap means roughly 300 tx/s at best; each client may send 50 requests/s.

Observed after fixes 1 and 2 (same machine): 8,000 transactions, 8,000 finalized, all round 0, about 98 tx/s end to end (was 41). A 100,000-transaction streaming run was started; 31,200 transactions in 180 blocks finalized with no rejected blocks and no panics before all processes (nodes and bench) disappeared at once. No error appears in any log, so this looks like the sandbox stopping background processes, but that was not proven and the 100,000 run was NOT completed. Do not cite a 100,000-transaction result.

## v0.13 addendum 3: 100,000 transactions completed

Three more per-block costs were measured (`per_block_mempool_costs` probe, 10,000 pending) and removed:

| Cost per node per block | Before | Fix |
|---|---|---|
| Re-hashing every pending tx id (twice) | about 390 ms | ids cached in the mempool (`Vec<(Hash, Tx)>`) |
| Cloning the whole mempool to propose | about 31 ms | sort indices, clone only the 300 chosen |
| Re-executing the block at commit (signatures + `state_root`) | about 120 ms | `Chain::commit_validated` reuses the state `validate_proposal` computed against the same tip; height, parent, tx root, last-commit root and the finality certificate are still checked. Test: `commit_validated_matches_full_commit` |

The bench now signs on all cores and waits for finality with one status request per 2 s instead of re-reading every nonce.

**Result** (fresh network, 4 validators, 10,000 genesis wallets, one 2-core machine):

- 100,000 transfers signed (58 s), all 100,000 accepted (563 s, mempool full 5,500 times so the client backed off), all 100,000 finalized in 642 s from first submission: about 156 tx/s end to end.
- 418 blocks, max 300 transactions each, every block decided in round 0; 0 rejected blocks or proposals and 0 panics on all 4 nodes.
- All 4 nodes on the same tip hash (height 423), which commits to the same state root.
- All 10,000 wallets read over HTTP from one node: every balance exactly 999,990 and nonce 10 (each sent 1..10 and received 1..10, paying 10 fees). 40 random wallets re-checked on another node: all correct.
- Supply = 10,001,000,000 genesis wallets + 400,000 stake + 418,000 minted (418 blocks x 1,000) = 10,001,818,000, matching the node's report; 0 burned.

Still not measured: separate servers over the internet, more validators, long-run state growth. `state_root` (whole-state hash, 72 ms at 10,000 accounts) and the 300-transaction proposer cap with a 1 s block time remain the limits.

## v0.13.1: bug fixes after the 100,000-transaction run

Consensus-format change: the state root and two block rules changed, so v0.13.1 nodes cannot follow a chain
created by v0.13.0. Start testnets from a fresh genesis.

- **Leader equivocation is now slashable.** New `ProposalEvidence` transaction: two different signed
  proposals for one height and round. Nodes submit it automatically when they see the second proposal.
  Same penalty as double voting (100% of bonded, delegated and unbonding stake; 10% to the reporter).
  Unit test `leader_equivocation_is_slashable` (accepts the real case, refuses identical proposals, wrong
  signing context, another key's signature, stale and repeated evidence); live test `testnet-leader.sh`.
  New CLI: `qchain equivocate --proposal`.
- **Consensus block cap**: more than 1,000 transactions is invalid (`Reject::TooManyTxs`).
- **Header time may not go backwards** (`Reject::BadTime`). Test `block_size_cap_and_monotonic_time`.
- **State root 35x cheaper**: 2.1 ms instead of 72 ms at 10,000 accounts, 9 ms instead of 364 ms at 50,000.
  Accounts commit to their key through the address (see whitepaper section 3). Test
  `state_root_commits_to_every_field` checks that each committed field changes the root and that every stored
  key hashes to its address.
- Mempool per-sender counts are now O(1) instead of a scan of the whole mempool per transaction.
- Clippy clean. One suggested fix was rejected on purpose: clippy proposed `truncate(true)` when opening
  `blocks.bin`, which would have erased the stored chain on every restart; it is now `truncate(false)` with a
  comment.

Verification of v0.13.1 (all run and observed in this session):
- `cargo fmt --check` clean; `cargo clippy --release` 0 warnings; `cargo test` 64 passed, 0 failed (2 ignored
  timing probes); `QCHAIN_FUZZ_SEEDS=3000` simulation 11 passed; `qchain selftest` ALL CHECKS PASSED.
- Live scripts, all exit 0: testnet.sh, testnet-delegate.sh, testnet-genesis.sh, testnet-anchor.sh,
  testnet-recovery.sh, testnet-public.sh, testnet-leader.sh (new), testnet-byzantine.sh.
- 100,000 transfers on a fresh 10,000-wallet network: 100,000/100,000 finalized in 543 s (about 184 tx/s,
  was 156 in v0.13.0), 415 blocks all in round 0, 0 rejected blocks, 0 panics, all 4 nodes on the same tip,
  all 10,000 balances exact, supply = 10,001,815,000 as expected.

## v0.13.2: encrypted keys and a deployment kit

- **Key files encrypted at rest** (`src/keystore.rs`): `qchain-key-v1:salt:nonce:ciphertext`, key derived
  with Argon2id (64 MiB, 3 passes) and the seed sealed with ChaCha20-Poly1305 (format tag as associated
  data). New dependency: `argon2` (RustCrypto), needed for a standard password KDF. Passphrase from
  `QCHAIN_PASSPHRASE_FILE` or `QCHAIN_PASSPHRASE`, minimum 12 characters. New: `keygen --encrypt`,
  `init --encrypt`, `qchain encrypt-key` (atomic in-place conversion, verified before replacing). Plain key
  files still load; the node warns. A wrong or missing passphrase stops the node with exit code 2. Test
  `keystore::tests::roundtrip_and_failures` (wrong passphrase, tampering, re-labelling, truncation, fresh salt
  and nonce, legacy files).
- **Deployment kit** (`deploy/`): `qchain-node.service` (unprivileged user, read-only system, no
  capabilities, key passphrase passed as a systemd credential; `systemd-analyze verify` clean,
  `systemd-analyze security` 3.0 "OK") and `setup-node.sh` (installs, encrypts the key, verifies the published
  genesis hash, writes the config, starts the service; idempotent, never replaces a key).
  `deploy/test-setup.sh` rehearses it with four servers plus a joiner on one machine, starting each node with
  the unit's exact command line and credential. systemd itself was not run (the test machine has no systemd),
  and nothing has been deployed to a real server.
- **Leader rotation fix (consensus rule).** `testnet-byzantine.sh` failed once in v0.13.2 testing: after a
  restart, rounds 1-5 of height 20 all picked the same offline validator as leader (each round was an
  independent random pick), costing about 30 s of growing timeouts. Round 0 is still a stake-weighted random
  pick; later rounds now rotate through the active set, so f offline validators waste at most f rounds in a
  row. Test `leader_rotation_is_round_robin_and_round0_weighted`. This changes who may propose, so v0.13.2
  nodes cannot follow a v0.13.1 chain.

## Cryptography proof (docs/CRYPTO_PROOF.md)

- `src/kat.rs`: known-answer tests against NIST ACVP vectors (`tests/vectors/nist-acvp-subset.json`, from
  github.com/usnistgov/ACVP-Server): ML-DSA-65 keyGen 25, sigGen 30, sigVer 15; ML-KEM-768 keyGen 25,
  encaps 25, decaps 10, key checks 20; SHA3-256 151 messages, Monte Carlo, 4 long messages (1-8 GiB);
  X25519 RFC 7748. All match. Negative control: one changed byte in the vectors makes the tests fail.
- `wallet-src/wallet_kat.mjs`: the browser wallet's ML-DSA-65 and SHA3-256 against the same vectors: all match.
- `tests/wire-proof.sh` + `tests/wire_proof.py`: a recorder between two real nodes decodes the handshake
  (ML-KEM-768 key 1,184 B and ciphertext 1,088 B, X25519 32 B, ML-DSA-65 key 1,952 B and signature 3,309 B),
  recomputes node addresses with Python's SHA3-256, and shows that one flipped bit in traffic or in the KEM
  ciphertext is rejected.
- New unit tests `p2p::tests::tampered_kem_ciphertext_is_refused` and
  `p2p::tests::session_keys_need_both_kem_and_x25519_secrets`. Outbound handshakes that fail a protocol check
  are now logged. Clippy is clean including test code.

## Protocol proof (docs/CRYPTO_PROOF.md sections 5-9)

- ChaCha20-Poly1305 against 325 Google Wycheproof vectors (`kat::kat_chacha20poly1305_wycheproof`): 256 valid
  exact, 60 forged rejected.
- `demo::tests::finality_needs_more_than_two_thirds_of_stake`: exactly 2/3 refused; stake-weighted, not head count.
- `tests/proof_economics.py` (live): delegator rewards, double-sign slash (90% burned / 10% reporter), 1%
  downtime slash and the supply identity, all checked to the coin.
- `tests/proof_anchor.py` (live, python-bitcoinlib): a signed Bitcoin transaction carrying the checkpoint in
  OP_RETURN is verified by bitcoinlib and by `qchain verify-anchor`. Not published on Bitcoin.
- Fixed: `verify-anchor` now exits 1 on mismatch/refusal and 3 on an unreached height (was always 0), prints
  full hashes, and no longer hangs and crashes on an anchor beyond the node's height. The validators API now
  lists delegations.
- Correction: `testnet.sh`, `testnet-delegate.sh`, `testnet-genesis.sh`, `testnet-public.sh` and
  `testnet-recovery.sh` previously did not check their results (exit 0 only meant they ran to the end). They now
  assert every expected outcome. All 11 live and proof scripts pass with the checks in place.

## Windows

- `windows/setup.bat`, `start-testnet.bat`, `stop-testnet.bat`: install Rust (GNU toolchain, no Visual Studio)
  if missing, build, run all tests, start a 4-validator testnet on 127.0.0.1 with the explorer.
- Built and tested on a Windows 11 x64 laptop (Rust 1.100.1, x86_64-pc-windows-gnu): `cargo test --release`
  76 passed, 0 failed; all NIST / Wycheproof / RFC 7748 known-answer tests match; `qchain selftest` ALL CHECKS
  PASSED; the testnet ran with all 4 nodes on the same tip and a payment final in about 1 s.
- Fix: clap's `color` feature is disabled. It pulled in `windows-sys`, whose import libraries need GNU binutils
  (`as.exe`) that the Rust GNU toolchain does not ship, so the build failed on Windows. Help text is unchanged,
  only without terminal colours. `setup.bat` also puts the toolchain's own `dlltool` on PATH.

## Explorer redesign

- New single-page explorer (`src/explorer.html`): search by block number, block hash, transaction id or
  address; pages for blocks (paginated), transactions, validators (stake, voting power, blocks proposed,
  missed), each block (finality signatures, parent, state root), each transaction (status, confirmations,
  signature size) and each address (balance, staking, sent/received history); faucet page; live chain strip of
  the latest 30 blocks. Light and dark themes; checked at 1366, 1024, 800, 390 and 360 px with no overflow.
- New API: `GET /api/tx/<id>`, `GET /api/search/<q>`, `GET /api/blocks?limit=&before=` (pagination);
  `/api/status` adds `total_txs` and `avg_block_ms` (the median gap over the last 100 blocks, so an outage does
  not distort it); `/api/validators` adds `proposed_recent` and `recent_window`. The node keeps in-memory indexes
  of transaction ids and block hashes so lookups stay fast at 100,000+ transactions.
- HTTP responses now carry `Cache-Control: no-cache`, so browsers load the new explorer after an upgrade.
