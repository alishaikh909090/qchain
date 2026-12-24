# Is this contract really made from that source?

On the chain is WebAssembly, which people cannot read. Somebody who publishes the source says "it is this". Anybody can check it: build the source
and compare the hash of the result with the hash of the code on the chain. The same source with the same compiler gives the same bytes.

    contracts/source-check.sh <folder with the source> <contract address> [http://node:8080]

    building with rustc 1.97.0 (2d8144b78 2026-07-07) ...
      15221464…  collection.wasm
    on the chain: 15221464…
    THE SAME: 571ec997… has exactly the code of collection.wasm

**The examples need no check of yours:** `known.txt` has the hashes of all versions of them, and the node, the explorer and the wallet name a contract that has one of
these codes. For that you believe the node you ask, as for balances.

## For authors: make it possible

1. Publish the whole folder: the source, `Cargo.toml`, **`Cargo.lock`** and `.cargo/config.toml`. Without the lock file others get other versions of the dependencies.
2. Say how it was built: the line `rustc --version`, and whether the target `wasm32-unknown-unknown` was installed or the core library was built from source (`build.sh` takes
   what it finds). A toolchain file (see the rustup book) with the version makes others use the same one.
3. If a dependency comes from git, name the commit (`rev = "…"`), not a branch.
4. Deploy exactly the file you built, and give the address together with the source.

## What was tested, and what not

- The same bytes from another folder with another name, for all eleven examples, with Rust 1.97.0 on Linux and the core library built from source.
- Not tested: other versions of Rust (they usually give other bytes), a ready-made target instead of the core library from source, and Windows or macOS.
  So a different hash is a reason to ask, not a proof of fraud. The same hash is a proof.

## What it does not say

- Whether the contract is good, or honest. It says that you can read what it does.
- What the code will be tomorrow, if it has an admin. The explorer shows whether it has one.
- **Building somebody's source runs their code on your computer** (build scripts and macros). For a stranger's source use a computer or container without your keys.
