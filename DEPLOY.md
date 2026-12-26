# Running a public qchain testnet

You need: 1-3 small Linux VPS (1 vCPU / 1 GB is plenty, about $5/month each), a domain is optional.

## 1. Founder: first seed server (also faucet + explorer)

    # on the server
    curl https://sh.rustup.rs -sSf | sh && source ~/.cargo/env
    git clone https://github.com/alishaikh909090/qchain && cd qchain && cargo build --release
    ./target/release/qchain --version      # now 0.34.0; which versions work together: "Versions" below
    sudo cp target/release/qchain /usr/local/bin/

    # create the network ONCE (on your own machine is safer; keep keys/ private)
    # key files are encrypted with the passphrase in this file (chmod 600, keep a copy offline)
    export QCHAIN_PASSPHRASE_FILE=~/qchain.pass
    qchain init --dir /var/lib/qchain --validators 4 --wallets faucet
    # keys/val0..val3.seed are the genesis validators. Give val1..val3 to trusted
    # operators (each runs their own server), keep val0 + faucet on the seed.

    # publish the genesis hash so joiners can verify what they download
    python3 -c "import hashlib;print(hashlib.sha3_256(open('/var/lib/qchain/genesis.bin','rb').read()).hexdigest())"

Then install the node as a hardened service with the setup script (asks for a key passphrase,
stores it root-only, encrypts the key, checks the genesis hash, installs and starts
`qchain-node.service`):

    sudo deploy/setup-node.sh --name val0 --external YOUR.PUBLIC.IP:9100 \
        --genesis /var/lib/qchain/genesis.bin --http 127.0.0.1:8080 --faucet faucet
    # the faucet key must use the same passphrase (the service reads one):
    sudo env QCHAIN_PASSPHRASE_FILE=/etc/qchain/passphrase qchain encrypt-key --dir /var/lib/qchain --name faucet
    # open port 9100/tcp (p2p) in the firewall
    journalctl -u qchain-node -f

The unit (`deploy/qchain-node.service`) runs as an unprivileged `qchain` user with a read-only system,
no new privileges and no capabilities (`systemd-analyze security` rates it 3.0, "OK"). Settings are in
`/etc/qchain/node.env`. A rehearsal of the whole flow on one machine: `deploy/test-setup.sh`.

Put Caddy or nginx in front of 127.0.0.1:8080 for HTTPS (`explorer.yourdomain.com`). The node must see the name the visitor asked for and his address, or all visitors share one limit and
one portion of free coins:

    # Caddyfile: nothing else is needed, Caddy sends both by itself
    explorer.yourdomain.com {
        reverse_proxy 127.0.0.1:8080
    }

    # nginx, inside the server block that has your certificate
    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }

The node believes these headers only from a proxy on the same computer, and of `X-Forwarded-For` only the last address, which the proxy wrote itself.

### Safer genesis: nobody but you holds your validator key

Instead of `--validators 4` (one machine generates every key), each operator runs on their OWN machine:

    qchain keygen --dir ~/qchain --name val        # writes keys/val.seed (secret) and keys/val.pub (shareable)

and sends only `val.pub` to the founder, who builds the network from the public keys:

    qchain init --dir /var/lib/qchain --pubkeys a.pub,b.pub,c.pub --wallets faucet

Then everyone gets `genesis.bin` + its hash and runs `qchain node --key val ...` with their own seed.
Demo of the whole flow on one machine: `./testnet-genesis.sh`.

## 2. Other genesis validators

Same build, own server. Put their own key at `/var/lib/qchain/keys/val1.seed` (or let the script create
one before genesis: `qchain keygen --encrypt`, send only the `.pub`), then:

    sudo deploy/setup-node.sh --name val1 --external THEIR.IP:9100 --seeds YOUR.PUBLIC.IP:9100 \
        --genesis-http YOUR.PUBLIC.IP:8080 --genesis-sha3 <published hash>

## 3. Anyone joining (no permission needed)

    qchain keygen --dir ~/qchain --name me             # key stays on YOUR machine
    qchain fetch-genesis --dir ~/qchain --http YOUR.PUBLIC.IP:8080
    #   check the printed sha3 matches the one the founders published
    # paste your address into the explorer faucet, or:
    curl -X POST YOUR.PUBLIC.IP:8080/api/faucet -d '{"address":"<your address>"}'
    qchain node --dir ~/qchain --key me --listen 0.0.0.0:9100 \
        --external YOUR.IP:9100 --seeds YOUR.PUBLIC.IP:9100
    # once synced (explorer height matches), become a validator:
    qchain stake --dir ~/qchain --node 127.0.0.1:9100 --from me --amount 15000

Your node finds the rest of the network from the seed by itself.

## Operating a validator safely (consensus)

- **One key, one process.** Two nodes running the same validator key will double-sign and the key's whole
  stake is slashed. Do not run a "hot standby" with the same key.
- **Never copy back an old `node-<key>/` folder of a validator.** `consensus.bin` in it records what the validator has
  already voted for; an older copy makes it forget and vote again, and the whole stake is slashed. To move a validator to a
  new machine: stop the old node, copy the *whole* directory, start the new node, never both. If the directory is lost, use
  `qchain db restore` (below): the node then waits until it is safe to sign.
- **Clock:** keep the system clock set by the network (NTP; on by default on most servers). A few seconds do no harm. A node more than 15 s
  slow does not vote for the others' blocks, and one that is fast gets no votes for its own.
- To show the explorer and wallet without opening any port: `cloudflared tunnel --url http://127.0.0.1:8080`
  gives a public https link (it changes each time it starts; a named Cloudflare tunnel keeps one). Only
  the web page is reachable; P2P port 9100 stays closed. qchain takes each visitor's address from the
  tunnel's `CF-Connecting-IP` header, so rate limits and the faucet cooldown stay per visitor.
- Key files are encrypted by default since v0.16.3 (`keygen` and `init` refuse to run without
  `QCHAIN_PASSPHRASE_FILE` or `QCHAIN_PASSPHRASE`; Argon2id + ChaCha20-Poly1305). `--plaintext` writes
  unencrypted keys and is only for throwaway local test networks; `encrypt-key` converts an old plain file.
  Without the passphrase the key is lost: write it down offline.
- Back up `keys/<name>.seed` (offline, encrypted). Do not back up/restore `consensus.bin` independently of the key.
- **Versions:** nodes from v0.19.2 on run in one network if the chain's protocol is one they know (`/api/status` shows it), so upgrade one node at a time.
  v0.23.0 or newer on every node is much better on home lines, v0.24.1 where clocks differ by seconds, and v0.34.0 where strangers can reach the node: before, one of them could stop it (AUDIT_PREP F64 to F75). Read the release notes before each upgrade.
- Check health with `qchain status`; with >1/3 of stake offline the chain halts by design and resumes when the
  validators return.

## Storage

- **A directory from v0.20 or older is converted once.** Stop the node, then run
  `qchain db migrate --dir <dir> --key <key>`.
  - It copies and re-executes every block, then checks the copy against the original.
  - It keeps the old files in `node-<key>/legacy-v0.20/`.
  - If it fails or is interrupted, the old files are unchanged; run it again.

  A node refuses an unconverted directory and names this command. On Windows, `update.bat` does
  it for `pubnet` and `pubnet-protocol2`.
- **Back to v0.20 or v0.19.2:** stop the node, run `qchain db export-legacy --dir <dir> --key <key>`, then start the older
  binary.
- **Backups:** `qchain db backup --dir <dir> --key <key> --out <file>`, also while the node runs, for example once a day to another
  disk. One node's backup serves all. It holds no keys: keep `keys/<name>.seed` and its passphrase apart from it. Try
  `qchain db check-backup <file> --deep` now and then.
- **After a lost disk:** `qchain db restore --from <file> --dir <dir> --key <key>` with the key file in place, then start the node. A
  validator follows the chain and signs again by itself once a block made after the restore is final. The old machine
  must never run again with this key, and the clock must be right. If the log says `ANOTHER NODE RUNS WITH THIS KEY`, find that
  other node and turn it off. STORAGE.md, "Backup and restore".
- **Old blocks** are checked once a week while the node runs, and bad ones are taken from other nodes again. Look at
  `stored_blocks` in `/api/status`; if `repaired` grows, replace the disk.
- **Check a stopped node:** `qchain db verify --dir <dir> --key <key>` reads every stored block.
  `--deep` also re-executes the chain. If `state.redb` is damaged, run `qchain db rebuild`; it holds only
  data rebuilt from the blocks.
- `--role validator` keeps only what consensus needs. The default `rpc` also keeps the explorer's
  transaction, account-history and receipt indexes. Run the public explorer on an `rpc` node.
- Only one process can use a node directory at a time (`LOCK`).
- With no pending transactions a chain makes one empty block per 30 s (`--idle-block-ms`), and a
  transaction is still final within about a second. `--block-time-ms` (1 s) is the least time between
  blocks.
- A restart resumes from `snapshot.bin` (every `--snapshot-every` 1,000 blocks) after checking it against
  the stored block headers. `--verify-all` re-executes every block from genesis instead.
- `--block-cache-mb` (64) bounds the memory used for blocks, and `--db-cache-mb` (64, or
  `QCHAIN_DB_CACHE_MB`) the database's page cache; plan for about both plus 30 MiB (docs/STORAGE.md,
  "Memory"). On a small machine lower both, e.g. 16 each. The state (accounts, contracts) is in
  memory and grows with accounts, not blocks; `--low-memory` keeps it on disk (experimental, not for a validator where strangers can deploy
  contracts). The explorer indexes are on disk.
- **If the node refuses to start because `state.redb` is damaged** ("state.redb cannot be opened" or "is
  damaged"), run `qchain db rebuild --dir <dir> --key <key>` with the node stopped. The file only holds
  data rebuilt from the block log; rebuild sets it aside and the next start rebuilds it.
- **If the node refuses to start** with "refusing to start: … stored block … failed verification" or
  "unreadable bytes", the files are damaged or a bug was hit; it is not an ordinary crash. Copy the whole
  `node-<key>/` directory first, then start once with `--repair-store`. The node copies what it cuts into
  `node-<key>/quarantine/` and syncs those blocks again from peers. Nothing in `quarantine/` is deleted
  by the node; remove it yourself once you no longer need it.
- `FATAL: storage write failed` (exit code 74) means a write failed (often a full disk). Free space and
  start again; nothing that was finalized is lost.

## Bitcoin anchoring (operator procedure)

    qchain checkpoint --dir <dir> --node 127.0.0.1:9100     # prints payload + bitcoin-cli commands
    # publish with your own funded Bitcoin wallet (not automated, by design), wait ~6 confirmations
    ./anchor-proof.sh <bitcoin txid> mainnet                  # tx, merkle proof and headers (not trusted)
    qchain verify-anchor --dir <dir> --node 127.0.0.1:9100 --network mainnet \
        --txhex @anchor-<txid>/tx.hex --proof @anchor-<txid>/proof.hex --headers anchor-<txid>/headers.txt
    echo "<height> <hash>" >> <dir>/checkpoints.txt           # then restart nodes; bad lines abort start-up

With `--proof` qchain checks the merkle proof, the header chain and its proof-of-work itself (6 confirmations
and 2^80 work by default on mainnet), so the data source need not be trusted. It does not prove the headers
are Bitcoin's best chain; for the strongest check also compare the block hash with your own Bitcoin node.

## Before calling this "public"

- The faucet key is a normal funded wallet: keep its balance small.
- HTTP (not HTTPS) is used by `fetch-genesis`; always compare the genesis hash out-of-band.
- Back up `keys/*.seed`. Lost key = lost coins. Leaked key = stolen coins.
- Not yet audited. Test coins only.
