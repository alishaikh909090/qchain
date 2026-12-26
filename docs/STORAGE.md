# Node storage (v0.33.0)

This file covers what a qchain node keeps on disk, what it trusts at start, how to migrate and roll
back, and what is still planned. The approved long-term design is a block log, a database and node
roles, delivered in phases:

- Phase 0 (v0.20.0): bounded block memory, verified snapshots, idle pacing.
- **Phase 1 (v0.21.0): checksummed block-log segments, a redb database for block locations and API
  indexes, node roles, and migration and repair tools.**

Nothing here is consensus. The files are the node's own; the network protocol and the block encoding
are unchanged.

## Principle

The finalized blocks are the record. Balances, nonces, contract code and storage, and the validator set
are always a function of genesis and those blocks. The database holds only what can be rebuilt from
the blocks (`qchain db rebuild`). A snapshot is only a shortcut, used when it matches state roots in
stored block headers. An address is SHA3(scheme byte ‖ public key): it comes from the key, not from
storage, so no restart, migration or snapshot can change it.

## Files (`<dir>/node-<key>/`)

| File | Contents | Written | Trusted at start? |
|---|---|---|---|
| `STORAGE` | layout format (1), chain id, genesis hash, role, creating version | Once, last, when a directory is created or migrated | Must match the binary's format and the genesis |
| `LOCK` | (empty) held with an OS file lock | At start | A second process on the directory is refused |
| `blocks/seg-NNNNNN.qlog` | Blocks 1 … tip−1 without their votes, in records of `"QBLK" ‖ version ‖ height ‖ block hash ‖ length ‖ block ‖ CRC32C`. A new segment after 256 MiB | One record per block, then `sync_data` | Every read checks the CRC, the height and the hash; replayed blocks are re-executed |
| `tip.bin` | The tip block with its votes | Temporary file, fsync, rename, directory fsync | Re-executed |
| `state.redb` | redb 5.0.1: block locations and hashes, the committed height, and on the `rpc` role the transaction, account-history and receipt indexes | One durable transaction per block, with redb's quick-repair (reopening after a crash does not walk the file) | Derived; checked against the log |
| `consensus.bin` | Lock, valid value and own votes of the current height | Before any vote is sent | Safety data, unchanged |
| `snapshot.bin` | State after H−1 and after H, every 1,000 blocks | Background thread, temporary file, rename | Only after the Phase 0 checks (both roots match stored headers) |
| `quarantine/` | Whatever a start cut off or would not use, and the bytes of damaged records that were written again | Copied or moved, then fsynced | Never read by the node |
| `RESTORED` | Only after `db restore`: this validator must not sign yet, and since when ("Backup and restore") | By `db restore`; removed by the node when it may sign | Yes; if it cannot be read the node does not start |
| `scrub.txt` | Where the check of old blocks is and when it last ran | Once a minute | A hint |

## Commit order

For each finalized block h:

1. Block h−1 is appended to the log and synced.
2. `tip.bin` is replaced by block h.
3. One redb transaction records block h−1's location, block h as committed, and its indexes.

A crash leaves at most two blocks to re-execute at the next start:

- between steps 1 and 3, the next start finds the record after the last one the database knows,
  checks its CRC, height and link, and adopts it;
- a record cut short by a crash is moved to `quarantine/`.

A failed write stops the node with `FATAL: storage write failed` (exit code 74) before anything that
depends on it is sent. Every crash point is tested in `tests/storage_crash.sh`, and simulated power
cuts on a custom FUSE filesystem (Linux only, not real hardware; unsynced writes and directory entries dropped) in `tests/storage_powercut.sh`
(docs/POWER_LOSS.md).

## Start

1. Take `LOCK` and read `STORAGE`. A directory in the v0.20 layout (`blocks.bin`) is refused with the
   migrate command; the node never converts on its own.
2. Read the newest record the database references (CRC checked). Then read the records after it:
   - A torn final write is cut automatically.
   - A complete record that is not the next block is damage. The node **refuses to start** until it
     is started with `--repair-store`.
3. Use `snapshot.bin` if it passes the Phase 0 checks. On the `rpc` role, the snapshot must also not
   be newer than the indexes; otherwise the node replays from genesis to build them.
4. Re-execute every stored block after the snapshot.
   - If a block fails on top of the snapshot, the snapshot is set aside and the node replays from
     genesis.
   - If a stored block other than the tip fails, or cannot be read (CRC), the node refuses to start
     unless `--repair-store`. With it, the failing blocks are set aside and synced again from peers.
     Blocks before the damaged one are kept.

A refusal names the block and the reason. Copy the directory before using `--repair-store`.

## Roles (`--role`, recorded in `STORAGE`)

| | `validator` | `rpc` (default for a new directory) |
|---|---|---|
| Block log from genesis, block locations, snapshots | yes | yes |
| Transactions by id, account history, every receipt since genesis, movements of tokens | no: lookups answer "not enabled on this node" | yes, in `state.redb` |

- Changing to `validator` drops the indexes.
- Changing to `rpc` builds them at the next start by re-executing from genesis.
- No role deletes finalized blocks.

An `archive` role (state at any height) is still open (Phase 3c).

## Tools (`qchain db …`, node stopped, but for `backup`)

| Command | What it does |
|---|---|
| `migrate --dir D --key K [--role R]` | v0.20 layout → this layout. Copies every record, re-encodes it and checks that the bytes are identical, and re-executes every block. It then checks that every copied block reads back with its original hash and that the tip and state root match. Memory is bounded by the block cache plus at most 64 blocks or 16 MiB of blocks per commit (since v0.21.2, F51). `STORAGE` is written last. The old files move to `legacy-v0.20/`, and nothing is deleted. An interrupted run leaves the old files untouched; the next run sets the leftovers aside and starts over. |
| `verify --dir D --key K [--deep]` | Reads every record, checking CRC, height and link. Checks the database's locations and hash index, `tip.bin`, and the transaction index (on `rpc`). Reports any transaction id or (sender, nonce) that appears twice. `--deep` also re-executes the chain from genesis. Exit 1 on any problem. A stop between steps 1 and 3 above is not a problem: it is noted ("block N is in the log but not yet in the database"), and that block is included in `--deep` (since v0.21.2, F50; v0.21.1 reported it as damage). |
| `export-legacy --dir D --key K` | Rollback. Writes `blocks.bin` from the log, so a v0.20.0 or v0.19.2 binary starts on the directory with every block. The new-layout files are moved to `layout-v0.21-<time>/`. |
| `backup --dir D --key K --out FILE` | Every finalized block and the genesis in one file. Works while the node runs. See "Backup and restore". |
| `check-backup FILE [--deep]` | Reads a backup completely (checksums, links, digest). `--deep` also executes it from genesis. |
| `restore --from FILE --dir D --key K [--role R]` | Makes `node-K` from a backup, executing every block. |
| `rebuild --dir D --key K` | Sets `state.redb` (and the snapshot) aside and rebuilds block locations from the log. The next start re-executes the chain and rebuilds the indexes. |

The Windows `update.bat` runs `db migrate` once for each node folder of `pubnet` and
`pubnet-protocol2` that is still in the old layout.

## Backup and restore

    qchain db backup  --dir net --key val0 --out /elsewhere/chain-2026-12-23.qbak      # the node may run
    qchain db check-backup /elsewhere/chain-2026-12-23.qbak --deep
    qchain db restore --from /elsewhere/chain-2026-12-23.qbak --dir net --key val0

**One backup is enough for a network.** Every node has the same blocks, so the file fits each of them. It is about as large
as the block log (signatures do not compress) and always complete; there are no increments.

**What is in it:** `genesis.bin` and every finalized block, the last one with its certificate; at the end the number of
blocks, the last hash and a SHA3-256 of the whole file. **What is not:** keys (back up `keys/<name>.seed` and its passphrase
yourself, apart from this file) and `consensus.bin`.

**While the node runs** the backup reads only the block log, which only grows. It ends one or two blocks before
the newest, because a block's certificate is in the next one. With the node stopped it includes the newest block. A v0.20
directory (`blocks.bin`) can be backed up as it is; stop its node first. The file gets its name after it was synced and
read back; an existing file is never overwritten. Damage in the log stops the backup.

**A restore trusts nothing but the genesis.** The digest finds damage, not forgery. So every block is executed, with all
signatures, certificates and state roots, before the directory gets its name; interrupted at any moment, it leaves only a
folder `node-<key>.restoring-…`, which can be deleted. The genesis must be the one in the directory. If there is none, it is
taken from the backup and its hash is printed: compare it with one from elsewhere. A directory that is not empty is never
replaced. A chain made before v0.15 cannot be executed by any later version (transaction ids changed), so its
backup cannot be restored: keep the folder and the version that made it.

**A restored validator does not sign at once.** It has forgotten what it signed since the backup, and a second, different
signature for a height costs the whole stake. The node therefore follows the chain and signs nothing until a block is final whose
time is more than 30 s after the restore. That block is later than anything the validator can have signed for: it signed for height
*h* only when *h*−1 was final, which was before the restore (validators refuse blocks more than 15 s ahead of their clock).
The block before that one must be from after the restore too (by more than 15 s). `/api/status` shows `restored_waiting`. This needs two
things from the operator, and the node watches both:

- **The old node with this key is off, for good.** While it waits, the node looks for its own key's signatures in votes and blocks made after
  the restore. It has signed none, so another node did. It then says `ANOTHER NODE RUNS WITH THIS KEY` (`key_used_elsewhere` in
  `/api/status`) and waits for as long as it sees the other, plus the time above. To its peers it uses a key made for the occasion until it
  signs, because peers keep one connection per key and the two would push each other out. **What it cannot see:** an old node that is cut off
  from the network at the time, or that is started again later. Then both sign, and the stake is lost.
- **The clock is right.** A slow clock is noticed: the chain's blocks are then ahead of it, and the node waits and says so.

A validator that is away longer than the downtime rule allows is jailed and loses 1%, as after any other absence.

**When a whole network goes back to a backup,** nobody is left to finalize a block, and all of them would wait forever. Only
then use `--sign-at-once`. Anyone who kept votes signed after the backup can use them as evidence.

**Older versions do not know `RESTORED`** and would sign. So during the wait `STORAGE` says format 2, which v0.21 to v0.23 refuse as newer than
theirs, and `blocks.bin` is a folder, at which v0.20 and v0.19 stop. Both are put back when the wait is over. `export-legacy` refuses too.
If `STORAGE` says format 2 and `RESTORED` is gone, somebody removed it, and the node does not start.

Tested on live networks by `tests/backup.py`: backups of a validator under load; a validator that loses its disk just after signing a
proposal for the height the chain waits for, restored from an older backup (no second signature, then signing again,
nobody slashed); the same with `--sign-at-once`, where it does sign a second proposal; an rpc node on another machine; a whole network
taken back; 25 backups and 25 restores killed at random moments; the old machine running on with the same key; v0.19.2, v0.20.0, v0.21.1 and
v0.23.0 on a restored directory. `tests/backup_big.sh`: a backup of 3.2 GB (941 full blocks) read in 24 s, executed in
210 s and restored in 352 s on two cores, with at most 202 MB of memory. On Windows 11 `windows\backup-test.bat`: repair, backup, restore and the
wait on a live network, and the backups of the laptop's own chains of 92 and 603 MB, each executed from genesis.

## Checking old blocks

A disk can lose data long after it was written. A running node reads its whole block log once a week (`--scrub-hours 168`, 0
turns it off), at 4 MB/s (`--scrub-mb-s`), and checks each record: checksum, height, hash. On Linux it has the system read from the
disk, not from its cache. A restart goes on where the check was.

A bad record is reported (`ERROR: stored block N has gone bad on disk`) and the block is asked for from one peer after the other.
What a peer sends is only written if it is what was there: the hash the database has for that height, transactions and votes that fit
the header, every public key the block needs (the hash does not cover those, AUDIT_PREP F55), and the same length. It goes to
the same place in the log; the bytes found there are kept in `quarantine/`. `/api/status` shows `stored_blocks`: progress, last check,
damaged and repaired blocks. **If it happens more than once, replace the disk.**

- It checks blocks, not `state.redb`, `trees.redb` or `snapshot.bin`. Those are made from the blocks and are checked when they are read
  (`db verify` checks all of them, with the node stopped).
- A node that must execute its chain from genesis at a start meets the damage before the check does. Then `--repair-store`, or
  a restore from a backup.

Tested by `tests/scrub.py` on a live network: single bits in five blocks, 200 kB of noise with one of the blocks also bad on another
node, and the log cut short under the running node. Each time the log was the same as before, byte for byte.

## Memory

A node has two caches, sized separately. Its steady-state memory is about the sum of both, plus
network queues and a baseline of about 20 MiB, not the block cache alone. With the defaults that is
roughly 150–170 MiB once both caches are full. Measured under sustained load (BENCHMARKS.md, "memory
under sustained load"): validators stay at 112–177 MiB; an rpc node grows by about 300 bytes per indexed
transaction while its database cache fills, then levels off (220.7 MiB for over 1,000 s of further load
in a one-hour run, peak 229.6 MiB). Plan at least 256 MiB for an rpc node at the defaults, or lower
`--db-cache-mb`. Memory also steps up a little at each state snapshot (every 1,000 blocks) as the number
of accounts grows.

| Cache | Option (environment variable) | Default | What fills it |
|---|---|---|---|
| Blocks | `--block-cache-mb` | 64 MiB | The newest blocks; older ones are read back from the log. Full after about 5,000 idle blocks |
| Database (redb page cache: read cache and write buffer of `state.redb`) | `--db-cache-mb` (`QCHAIN_DB_CACHE_MB`), also on `qchain db …` | 64 MiB | Pages of `state.redb` as the file grows. A validator's file grows about 180 B per block, so this cache fills only after a few hundred thousand blocks; an RPC node with indexes fills it sooner |

The node prints both sizes at start (`caches: blocks … MiB, database … MiB`).

- **Network queues:** each peer has an outbound queue of up to 4,096 messages, and frames being
  written are held until the write returns. This part varies with timing and load.
- **Indexes** are on disk, in `state.redb`.
- **The token index** (tables `token_seen` and `token_moves`) lists what the receipts' `Transfer` events say: by token, by address, and which tokens an
  address has seen. It is written with the block, like the others. `token_height` in `meta` says how far it goes. If that is not the height of
  the other indexes (the version before had no token index, or ran in between), the next start makes it again from the stored
  receipts, and nothing is executed again. It holds no balances. One movement takes at most five small entries. Test: `tests/token_index.sh`.
- **Coins sent by contracts** (table `sent`): no receipt says who got them, so the node notes them while it executes a block. They cannot be made from stored data without
  executing: after an update the list begins at the next block (`sent_from` in `meta`, `from_block` in the API), and `db rebuild` makes it complete.
- **In memory by default:** the state (accounts, contracts, validators). It grows with the number of
  accounts and contracts, not with the number of blocks. `--low-memory` keeps most of it on disk (Phase 2 below; protocol 3
  chains, experimental), with a cache of its own, `--state-cache-mb`.
- **Small machines:** lower both caches, for example `--block-cache-mb 16 --db-cache-mb 16`. Neither
  setting affects consensus or the data written; they only change how much is read back from disk.

How this was measured (v0.21.1 review): `docs/BENCHMARKS.md`, "Where the memory goes".

## Node options as environment variables

For services and tests. An option on the command line comes first.

| Variable | Option |
|---|---|
| `QCHAIN_DB_CACHE_MB`, `QCHAIN_STATE_CACHE_MB` | `--db-cache-mb`, `--state-cache-mb` |
| `QCHAIN_BLOCK_TIME_MS`, `QCHAIN_IDLE_BLOCK_MS` | `--block-time-ms`, `--idle-block-ms` |
| `QCHAIN_MEMPOOL` | `--mempool` |
| `QCHAIN_STATE_DB`, `QCHAIN_LOW_MEMORY` | `--state-db`, `--low-memory` |
| `QCHAIN_SCRUB_HOURS`, `QCHAIN_SCRUB_MB_S` | `--scrub-hours`, `--scrub-mb-s` |
| `QCHAIN_PASSPHRASE_FILE`, `QCHAIN_PASSPHRASE` | (no option) the passphrase of the key files |

For tests and diagnosis only: `QCHAIN_TRACE_CONSENSUS=1` (consensus events with times in the log), `QCHAIN_NO_COMPACT=1` (send whole blocks, as before
v0.23), `QCHAIN_STATE_FLUSH_BLOCKS` (how often the state on disk is written), `QCHAIN_DB_SPARSE=0` (Windows: do not make the database files sparse),
`QCHAIN_FAILPOINT` (only in builds with the `failpoints` feature).

## Not yet

- **Phase 2 (v0.21.3 and v0.22.0):** disk-backed state for protocol 3 chains is done, as an option that is off by
  default. `trees.redb` holds a compact parent proof. Still open: `snapshot.bin`, which a node uses without
  `--low-memory`, holds the full parent state as before, so two states. Making the option the default is not planned now. The steps are below. redb was benchmarked at 1M and 10M accounts (BENCHMARKS.md):
  - it stays, with quick-repair;
  - at 10M accounts a 600-update block commits in about 0.25 s;
  - public keys go in a write-once file rather than B-tree pages, which random inserts of 1,952-byte
    values leave half full.
- **Phase 3:** backup and restore (3a) and the check of old blocks (3b) are done, see above; so is the warning before a full disk, on
  which the node stops. Open: the archive role (3c: balance and storage at any height).

Known limits until then:

- Damage in a stored block older than the newest one is found when that block is read, by the weekly check, or by
  `db verify`. It is not found at start, unless with `--verify-all`.
- **A full disk** stops the node (exit 74); what is stored stays right, and it goes on once there is space. It warns
  below 2 GiB free and shows `disk_free_mb` in `/api/status`. Tested by `tests/disk_full.sh`, a validator on a small tmpfs
  that fills up under load, 26 times over the three modes (state in memory, `--state-db`, `--low-memory`): always exit
  74, also when started on the full disk; `db verify --deep` clean each time; then it caught up. Not tested on Windows.
- Migrating a large `blocks.bin` takes about as long as replaying it (laptop contracts chain, 6,707
  blocks, 92 MB: 10.9 s).

## Phase 2 steps

Protocols 1 and 2 hash every account for each state root, so their state stays in memory. Phase 2 is for
protocol 3 chains, whose roots come from incremental Merkle trees. State roots, block encoding and the
wire format do not change: a node with state on disk and one with it in memory must agree on every root.

| Step | What | Status |
|---|---|---|
| 1 | The Merkle trees, account records and public keys on disk (`src/statedb.rs`), tested against the in-memory trees | Done, v0.21.3 |
| 2 | Accounts written to disk by a running node next to the in-memory state (off by default), comparing the two roots at every block | Done, v0.21.3: `--state-db`. **The node still decides everything from memory** |
| 3 | Contracts, code and contract storage the same way; also validators, delegations, reward and signing records, and the rest of what the state root covers | Done, v0.21.3, same option |
| 4 | Start from the state on disk without a snapshot or replay; catch up after a crash; `db verify` for it; crash and simulated power-cut tests; compact parent proof | Done, v0.21.3, same option |
| 5a | Accounts on disk only, read when needed; measured with 1M accounts | Done, v0.22.0: `--low-memory`, off by default, experimental |
| 5b | Contract storage and code the same way | Done, v0.22.0, same option |
| 5c | Open the file without reading all of it, whatever its size; a panic of redb on a broken file is damage, not a crash loop | Done, v0.22.0 |
| 5d | Long runs, Windows, a release. Making it the default waits for a gas price for reads (O26) | Two-hour run with faults and the Windows laptop done (BENCHMARKS.md); v0.22.0 |

### Step 1: what is stored

- **`state_buckets`:** every largest subtree of at most 16 entries as one record: its entries in key order,
  each with its tree key, value hash and data. The hashes inside are recomputed when it is read. An
  account's data is its address, balance, nonce and the number of its public key.
- **`state_nodes`:** the inner tree nodes above the buckets, each with both children's position, entry count
  and hash.
- **`state_blobs`:** data over 256 bytes (contract code, large stored values, validator records), one record
  per entry, outside its bucket, so changing a small entry never rewrites large neighbours.
- **`state_roots`:** each tree's root.
- **Key file:** public keys, 1,952 bytes each, appended once, synced before a record that names them is
  committed. Keys after the last committed one are cut at open; fewer than committed is damage.

Rules it follows:

- Computing a root writes nothing. `apply` returns the changes, so a proposal can be executed and dropped.
  `write` puts the changes of final blocks into the caller's transaction, together with their height.
- Every record has a CRC32C over its key and value. Each record read is also hashed and compared with its
  parent, up to the root. A mismatch or a missing record is an error, never "no such account".
- A public key read back must hash to its account's address.

### Steps 2 to 4: `--state-db`

`qchain node --state-db` (or `QCHAIN_STATE_DB=1`), protocol 3 chains only, off by default. It is there to
test the storage on live nodes; it saves no memory yet and uses more disk.

- **Stored:** the nine trees of the state root (accounts, validators, delegations, two reward indexes, signing
  records, contracts, contract code, contract storage), and the "rest": the other fields the
  root covers, in the bytes it hashes. The state root can be computed from these alone.
- **At every block** what changed is taken from the two in-memory states and applied to the stored trees.
  Each tree's root is compared with the one in memory, and the whole with the state root in the block's
  header. This happens after the block itself is on disk.
- **Written a few blocks at a time, by another thread.** The changes collect in memory. Every 16 blocks, or
  about 64 MB, one transaction writes them: first new public keys are synced to `keys.dat`, then the trees
  and the height they are of are committed to `trees.redb`. So a block does not wait for the state to be
  synced (see "Why another thread" below). The stored state is of one block, at most 64 before the newest
  one, never after it. If the disk cannot keep up, at 64 blocks or about 192 MB the next block waits for it.
- **`trees.redb` is a file of its own.** redb allows one writer per database; in `state.redb` the next block's
  commit would wait for the state. `state.redb` is as in v0.21.2. If `trees.redb` is broken, the node sets
  it aside in `quarantine/` and writes the state again: it holds nothing that is not in the blocks.
- **If a root differs or a stored record is bad**, the node logs `ERROR: STATE-DB OFF`, stops writing the
  state and goes on from memory. Nothing it signs or decides depends on the stored state.
- **At start** the node loads its state from here instead of re-executing blocks since the last snapshot.
  1. Every record, public key and contract code is read and checked.
  2. The state root is computed again from what was loaded. It must be the one in the header of the stored,
     certified block of that height, and trusted checkpoints must match: the same rule as for `snapshot.bin`.
  3. The validators that certified that block come from the state before it. Instead of that whole state,
     the stored state holds its tree roots, its "rest", and the validators the block changed. The validators
     before the block are rebuilt from it, and must give the state root in the header before.
  4. Blocks after it (at most 65) are re-executed, and what they changed is written at once.

  If anything does not fit, the stored state is discarded, the node starts from its snapshot or genesis as
  without the option, and writes the state again. `--verify-all` does not use it.
- `qchain db verify` checks every stored record, public key and contract code, compares the root with the
  block's header, and with `--deep` with the re-executed chain. `db rebuild` sets `trees.redb` and
  `keys.dat` aside with the database, and `db export-legacy` moves them away with the rest.
- `/api/status` shows `state_db`: the height, the height on disk (`written`), the last and slowest time to
  compare the roots and to write, and how long blocks have waited for the writer (`waited_ms`).
- **Directories from development builds** before this change have the state in `state.redb` instead. It is not
  read any more; the state is written again. `db rebuild` gets rid of the unused tables.

Sizes and times are in BENCHMARKS.md, "`--state-db` with a large state". Not covered yet: a live chain with
much contract storage.

**On Windows** (`windows/state-db-test.bat`, on a new 3-validator chain on the laptop): all checks passed. The
17 storage unit tests; transfers, a contract deployed and called; one validator killed 5 times, each time
started from the state on disk; `db verify --deep` clean on all three. That chain was tiny (32 blocks, 5
accounts, 4 storage entries). Power loss and a large live chain were not tested there.

**Why another thread.** With the state written in the block's own transaction, some blocks on the laptop took 3
to 5.5 s to save, with a block time of 1 s. `windows/disk-test.bat` showed three causes:

1. **The SSD.** Syncing the state there takes 0.1 to 0.5 s and now and then 2 to 7 s (3.1 s once for 6 MB). Nothing the node does
   makes that faster, so blocks must not wait for it: hence the other thread and the separate file.
2. **A file that grows.** redb doubles the file; Windows then fills everything up to the place written with
   zeros first, on disk, while the write waits (up to 2.2 s seen). The file is now marked sparse, and the
   slowest write is a few milliseconds (`src/dbfile.rs`).
3. **One handle.** Windows runs one operation at a time per file handle, so reading the trees waited for the
   sync going on in the other thread (a 7.1 s read during a 7.3 s sync). The sync now has its own handle.

The block's own data (the block log, `tip.bin`, `state.redb`) is synced before the block counts as final, as
before. On a disk that stalls, that still takes as long as the disk takes.

### Steps 5a and 5b: `--low-memory`

`qchain node --low-memory` (or `QCHAIN_LOW_MEMORY=1`), protocol 3 only, implies `--state-db`. **Not for validators on a
chain where strangers can deploy contracts** (see "Reads cost more than their gas" below); the node warns.

- **On disk only:** accounts with their public keys, contract storage, contract code: the parts that grow with use.
- **In memory** are what was changed since the newest final block, up to two sets of tree changes the writer has not
  finished, and a cache of checked tree records (`--state-cache-mb`, 64). Everything else is read from `trees.redb` when
  it is needed (`src/treebase.rs`, `accounts.rs`, `storage.rs`, `code.rs`).
- **Every read is checked** from the record up to its tree's root, and that root is part of the state root in the
  finalized block's header. "Not there" is also only believed when the tree shows it. The cache holds records that
  were checked, by their hash and place, so it is right for the state of any block.
- **The root of a proposal** is computed from the stored tree and the changes, without writing anything. After the
  block is final the state continues on a new view that includes it. Older views stay readable, so contract
  queries on another thread see one block's state.
- **A start** loads everything but those trees. A damaged record is therefore found when it is read, or by
  `db verify`, not at the start. Then the node stops rather than guess, leaves the marker `trees.damaged`, and
  the next start sets the file aside and writes the state again by executing the blocks from the newest
  usable snapshot or genesis. **A node that always ran with `--low-memory` has no snapshot, so that is the whole chain:**
  2,342 blocks with about 130,000 transactions took 200 s on a busy 2-core machine. The longer the chain, the longer
  the validator is away.
- **No `snapshot.bin`** is written: it is the whole state in one piece. An existing one is kept and still used if the
  stored state is lost.
- **A contract's storage cannot be listed:** entries are stored by hash. `/api/contract` says `storage_listed: false`
  and the explorer shows that.
- **Still in memory:** contract records (not their code or storage), validators, delegations, reward and signing
  records, the block cache, two database caches. The genesis state is built in memory at every start (bounded by
  the 16 MB limit of `genesis.bin`) and given back afterwards.

**Reads cost more than their gas.** A block may hold about 47,000 storage reads. From memory they take 0.1 s. From disk
they take 0.8 s when every record is in the cache, and 2 to 5 s when not (1M entries of 32 bytes); 7 to 10 s with values
of 16 kB. The propose timeout is 3 s. Someone who first fills a contract with enough entries could send blocks that
low-memory validators cannot follow in time. Gas prices are consensus rules and were set for state in memory;
charging more for reads, and by the byte, needs a new protocol version and so a new chain (AUDIT_PREP O26; proposed prices: PROPOSAL_READ_GAS.md).

Tested: the same random blocks with this state in memory and on disk, compared at every block (roots, accounts,
sums), with proposals dropped, old views read and restarts; every block of every contract unit test executed on a
second chain with its state on disk, with receipts and views compared; a live network of two such validators and two
normal ones (`MODE=--low-memory tests/state_db.sh`); and with all validators in this mode `testnet-contracts`, every
point of `storage_crash.sh`, 40 random kills, 30 simulated power cuts. Later also on the Windows laptop (BENCHMARKS.md). Not tested: a live chain with
millions of accounts or entries.

**Opening `trees.redb` (step 5c)** no longer reads the whole file: 0.96 s for 1.1 GB before (from the page cache; from
disk far more), now under 0.01 s there and 0.03 to 0.07 s on the Windows laptop (0.14 and 0.29 GB). redb only checks what it needs to work, so damage is found when a
record is used. redb 5.0.1 can also panic on a broken file; every use of it is guarded and a panic counts as damage: at
a start the files are set aside in `quarantine/` and the state is written again, while running the node stops
with the marker. `db verify` still has redb check the whole file. Tested by damaging copies of the files in 400
ways (truncated, zeroed, pages copied over others, 1 to 500 bits flipped, bits flipped in the key file), then
opening, reading every account, entry and code, and writing a block: never a wrong value or root, only an error,
a stop, or everything right.

Open:

- Loading reads the whole state: about 15 s for 1M accounts. On a short chain that is slower than re-executing
  it. With `--low-memory` the accounts are not loaded.
- A block full of storage writes takes 0.3 s to compute the roots with the state in memory, and 0.5 s (at most 0.9 s
  seen) with `--low-memory` and 1M entries stored, on top of executing it. The block does wait for that.
- `state.redb` is still checked in full at every open (F45). It holds block locations and indexes and grows with the
  chain on an rpc node.
- With `--state-db` there are two databases, each with its own page cache (`--db-cache-mb`).
