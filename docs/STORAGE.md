# Node storage (v0.21.2)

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
| `quarantine/` | Whatever a start cut off or would not use | Copied or moved, then fsynced | Never read by the node |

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
| Transactions by id, account history, every receipt since genesis | no: lookups answer "not enabled on this node" | yes, in `state.redb` |

- Changing to `validator` drops the indexes.
- Changing to `rpc` builds them at the next start by re-executing from genesis.
- No role deletes finalized blocks.

An `archive` role (state at any height) is Phase 3.

## Tools (`qchain db …`, node stopped)

| Command | What it does |
|---|---|
| `migrate --dir D --key K [--role R]` | v0.20 layout → this layout. Copies every record, re-encodes it and checks that the bytes are identical, and re-executes every block. It then checks that every copied block reads back with its original hash and that the tip and state root match. Memory is bounded by the block cache plus at most 64 blocks or 16 MiB of blocks per commit (since v0.21.2, F51). `STORAGE` is written last. The old files move to `legacy-v0.20/`, and nothing is deleted. An interrupted run leaves the old files untouched; the next run sets the leftovers aside and starts over. |
| `verify --dir D --key K [--deep]` | Reads every record, checking CRC, height and link. Checks the database's locations and hash index, `tip.bin`, and the transaction index (on `rpc`). Reports any transaction id or (sender, nonce) that appears twice. `--deep` also re-executes the chain from genesis. Exit 1 on any problem. A stop between steps 1 and 3 above is not a problem: it is noted ("block N is in the log but not yet in the database"), and that block is included in `--deep` (since v0.21.2, F50; v0.21.1 reported it as damage). |
| `export-legacy --dir D --key K` | Rollback. Writes `blocks.bin` from the log, so a v0.20.0 or v0.19.2 binary starts on the directory with every block. The new-layout files are moved to `layout-v0.21-<time>/`. |
| `rebuild --dir D --key K` | Sets `state.redb` (and the snapshot) aside and rebuilds block locations from the log. The next start re-executes the chain and rebuilds the indexes. |

The Windows `update.bat` runs `db migrate` once for each node folder of `pubnet` and
`pubnet-protocol2` that is still in the old layout.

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
| Database (redb page cache: read cache and write buffer of `state.redb`) | `--db-cache-mb` (`QCHAIN_DB_CACHE_MB`), also on `qchain db …` | 64 MiB (unchanged from v0.21.0) | Pages of `state.redb` as the file grows. A validator's file grows about 180 B per block, so this cache fills only after a few hundred thousand blocks; an RPC node with indexes fills it sooner |

The node prints both sizes at start (`caches: blocks … MiB, database … MiB`).

- **Network queues:** each peer has an outbound queue of up to 4,096 messages, and frames being
  written are held until the write returns. This part varies with timing and load.
- **Indexes:** since v0.21 they are on disk, in `state.redb`.
- **Still in memory:** the state (accounts, contracts, validators). It grows with the number of
  accounts and contracts, not with the number of blocks. It moves to disk in Phase 2, for protocol 3
  chains.
- **Small machines:** lower both caches, for example `--block-cache-mb 16 --db-cache-mb 16`. Neither
  setting affects consensus or the data written; they only change how much is read back from disk.

How this was measured (v0.21.1 review): `docs/BENCHMARKS.md`, "Where the memory goes".

## Not yet

- **Phase 2 (started 2026-12-22, steps 1 to 4 of 5 done):** disk-backed state for protocol 3 chains, and a
  compact parent proof in snapshots in place of the full parent state. The steps are below. redb was benchmarked at 1M and 10M accounts (BENCHMARKS.md):
  - it stays, with quick-repair;
  - at 10M accounts a 600-update block commits in about 0.25 s;
  - public keys go in a write-once file rather than B-tree pages, which random inserts of 1,952-byte
    values leave half full.
- **Phase 3:** the archive role (balance and storage at any height), backup and restore, background
  scrubbing, and disk-space monitoring with a storage halt.

Known limits until then:

- Damage in a stored block older than the newest one is found when that block is read, or by
  `db verify`. It is not found at start, unless with `--verify-all`.
- Disk space is not watched in advance.
- Migrating a large `blocks.bin` takes about as long as replaying it (laptop contracts chain, 6,707
  blocks, 92 MB: 10.9 s).

## Phase 2 steps

Protocols 1 and 2 hash every account for each state root, so their state stays in memory. Phase 2 is for
protocol 3 chains, whose roots come from incremental Merkle trees. State roots, block encoding and the
wire format do not change: a node with state on disk and one with it in memory must agree on every root.

| Step | What | Status |
|---|---|---|
| 1 | The Merkle trees, account records and public keys on disk (`src/statedb.rs`), tested against the in-memory trees | Done, on `main` |
| 2 | Accounts written to disk by a running node next to the in-memory state (off by default), comparing the two roots at every block | Done, on `main`: `--state-db`. **The node still decides everything from memory** |
| 3 | Contracts, code and contract storage the same way; also validators, delegations, reward and signing records, and the rest of what the state root covers | Done, on `main`, same option |
| 4 | Start from the state on disk without a snapshot or replay; catch up after a crash; `db verify` for it; crash and simulated power-cut tests; compact parent proof | Done, on `main`, same option |
| 5 | Remove the in-memory copy, measure a node's memory with many accounts, release | Not started |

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
  `write` puts a final block's changes into the caller's transaction, together with the block's height.
- Every record has a CRC32C over its key and value. Each record read is also hashed and compared with its
  parent, up to the root. A mismatch or a missing record is an error, never "no such account".
- A public key read back must hash to its account's address.

### Steps 2 to 4: `--state-db`

`qchain node --state-db` (or `QCHAIN_STATE_DB=1`), protocol 3 chains only, off by default. It is there to
test the storage on live nodes; it saves no memory yet and uses more disk.

- **Stored:** the nine trees of the state root (accounts, validators, delegations, two reward indexes, signing
  records, contracts, contract code, contract storage), and `state_rest` in `meta`: the other fields the
  root covers, in the bytes it hashes. The state root can be computed from these alone.
- **At every block** what changed is taken from the two in-memory states and applied to the stored trees.
  Each tree's root is compared with the one in memory, and the whole with the state root in the block's
  header. New public keys are synced to `keys.dat`; everything else is committed in the same database
  transaction as the block.
- **If a root differs or a stored record is bad**, the node logs `ERROR: STATE-DB OFF`, stops writing the
  state and goes on from memory. Nothing it signs or decides depends on the stored state.
- **At start** the node loads its state from here instead of re-executing blocks since the last snapshot.
  1. Every record, public key and contract code is read and checked.
  2. The state root is computed again from what was loaded. It must be the one in the header of the stored,
     certified block of that height, and trusted checkpoints must match: the same rule as for `snapshot.bin`.
  3. The validators that certified that block come from the state before it. Instead of that whole state,
     `state_parent` holds its tree roots, `state_rest`, and the validators the block changed. The validators
     before the block are rebuilt from it, and must give the state root in the header before.
  4. Blocks after it (normally none, one after some crashes) are re-executed, and what they changed is
     written at once.

  If anything does not fit, the stored state is discarded, the node starts from its snapshot or genesis as
  without the option, and writes the state again. `--verify-all` does not use it.
- `qchain db verify` checks every stored record, public key and contract code, compares the root with the
  block's header, and with `--deep` with the re-executed chain. `db rebuild` sets `keys.dat` aside with the
  database.
- `/api/status` shows `state_db`: the height, and how long the last and slowest block took here.
- **Older versions:** v0.21.2 was started on a directory with these tables. It ran and ignored them, and the
  next start of the new version wrote the state again.

Sizes and times are in BENCHMARKS.md, "`--state-db` with a large state". Not covered yet: a live chain with
much contract storage.

**On Windows** (`windows/state-db-test.bat`, on a new 3-validator chain on the laptop, source `06af2a5`): all
checks passed. The 16 storage unit tests; transfers, a contract deployed and called; one validator killed 5
times, each time started from the state on disk with no block re-executed; `db verify --deep` clean on all three.
That chain was tiny (31 blocks, 5 accounts, 4 storage entries). Power loss and a large live chain were not
tested there.

Open before step 5:

- Loading reads the whole state: about 15 s for 1M accounts. On a short chain that is slower than re-executing
  it. Step 5 is to not load it at all.
- A block full of storage writes takes about 0.6 s here with 1M entries stored, on top of executing it.
- On the Windows laptop at least two of 30 such blocks took over 5 s to save (200,000 entries stored; at most
  0.26 s on the cloud machine). The cause is not known yet.
- `state.redb` is checked in full at every open (v0.21.1, F45). That is fast now, but reads the whole file,
  which will be gigabytes with state in it. It needs another way to catch a damaged file without a panic.
