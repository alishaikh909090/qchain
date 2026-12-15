# Node storage (v0.20.0)

What a qchain node keeps on disk, what it trusts at start, and what is still planned. The approved
long-term design (block log segments, a redb state database, archive and RPC roles) is delivered in
phases; this file describes what is implemented now. Phase 0 is v0.20.0. Nothing here is consensus:
the files are the node's own, and the network protocol is unchanged.

## Principle

The finalized blocks are the record. Balances, nonces, contract code and storage, and the validator set
are always a function of genesis and those blocks. A snapshot is only a shortcut to that function's
result, and it is used only when it matches state roots in stored block headers. An address is
SHA3(scheme byte ‖ public key): it comes from the key, not from storage, so no restart, migration or
snapshot can change it.

## Files (`<dir>/node-<key>/`)

| File | Contents | Written | Trusted at start? |
|---|---|---|---|
| `blocks.bin` | Finalized blocks 1 … h−1 without their votes (the next block's `last_commit` holds them), `u32 BE length ‖ encode(Block)` each | One write per block, then `sync_data` | Blocks after the snapshot are re-executed; earlier ones were validated when stored |
| `tip.bin` | Block h with its votes | Temporary file, fsync, rename, directory fsync | Re-executed |
| `consensus.bin` | Lock, valid value and own votes of the current height | Before any vote is sent; fsync, rename, directory fsync | Safety data, as before |
| `snapshot.bin` | Version 2: chain id, genesis hash, height H, hash of block H, state after H−1, state after H | Every `--snapshot-every` blocks (1,000), on a background thread; temporary file per height, fsync, rename | Only after the checks below |
| `receipts.bin` | `(height, receipts)` per block with contract transactions | Appended at each such block | Derived; cut back to the chain's height at start |
| `quarantine/` | Anything a start cut off or would not use | Copied or moved, then fsynced | Never read by the node |

The `blocks.bin`, `tip.bin` and `consensus.bin` formats are the same as in v0.15–v0.19.2. A v0.19.2
binary therefore starts on a directory a v0.20 node wrote and ignores the new files (tested in
`testnet-idle.sh`).

## Commit order

For each finalized block h: the receipts of h are appended to `receipts.bin`; block h−1 is appended to
`blocks.bin` and synced; `tip.bin` is replaced by block h (with its votes); every 1,000 blocks a
snapshot is started. A crash between any two steps leaves files the next start recovers from: at most
the tip is re-fetched from peers, and receipts beyond the stored chain are cut back. A failed write
(disk full, I/O error) stops the node with `FATAL: storage write failed` and exit code 74, before it
sends anything that depends on the write. Earlier versions panicked.

## Start

1. `blocks.bin` is scanned record by record; only offsets are kept, not blocks. A record cut short
   (a torn final write), or a tail of zero bytes, is a normal crash and is cut off at the end. A
   complete record that is not the next block means damage inside the file, and so does more than
   16 MiB of unreadable data. In either case the node **refuses to start** and says why, unless it is
   started with `--repair-store`.
2. `snapshot.bin` is used only if all of these hold:
   - its version, chain id and genesis block hash are this chain's;
   - H is a stored, certified height;
   - stored block H has the snapshot's hash and links to stored block H−1;
   - the root of the state after H equals block H's header state root, and the root of the state
     after H−1 equals block H−1's;
   - every trusted checkpoint at or below H matches.

   The validator set that certified block H, which execution of block H+1 needs, is computed from
   the verified state after H−1. It is never read from the file. `--verify-all` ignores the
   snapshot. A snapshot that fails a check is moved to `quarantine/` and the reason is logged.
3. Every stored block after H (after genesis without a snapshot) is re-executed and fully validated.
   If one fails on top of the snapshot, the snapshot is set aside and the node replays from genesis:
   the blocks are the record, not the snapshot.
4. If a stored block other than the tip still fails, the node **refuses to start** unless started
   with `--repair-store`. Only the tip may fail without it (its certificate can be lost in a crash).
5. Whatever is cut from `blocks.bin`, `tip.bin` or `receipts.bin` is first copied to `quarantine/`.

With `--repair-store`, the node sets the failing blocks aside and syncs them again from peers. Before
using it, copy the node directory for inspection: a refusal means disk corruption or a software bug,
not a crash.

## Memory

Blocks: the newest blocks within `--block-cache-mb` (64 MiB by default, counted as estimated heap bytes
per block) stay in memory, plus always the tip and the block before it. Older blocks are read back
from `blocks.bin` when needed (sync replies, explorer). State, the explorer indexes (transactions by id
and by address, block hashes) and the newest 200,000 receipts are still in memory and grow with the
chain. Moving them to disk is Phases 1 and 2. Measured over 10,000 blocks: see `docs/BENCHMARKS.md`.

## Idle pacing

With an empty mempool, a leader waits `--idle-block-ms` (30 s) before an empty block, and the other
validators wait with it. A transaction ends the wait at once. With 4 validators this cuts idle disk
growth from 13.3 KB per second to 13.3 KB per 30 s: about 38 MB a day instead of 1.15 GB. Test networks
that need a block every second set `QCHAIN_IDLE_BLOCK_MS=1000`. Every live script in this repository
does, except `testnet-idle.sh`, which tests the default.

## Not yet (later phases)

- **Phase 1:** checksummed block-log segments, an on-disk database for block locations and explorer
  indexes, node roles, and a migration tool.
- **Phase 2:** disk-backed state for protocol 3 chains, and a compact parent proof in place of the
  full parent state in snapshots. Before redb is chosen for mainnet, it will be benchmarked with 1M
  and 10M accounts.
- **Phase 3:** archive history (balance at a height), `db verify`, backup and restore, and disk-space
  monitoring with a storage halt.

Until then, these limits apply:

- No checksum per record. A bit flip in a stored block below the snapshot height is found only by
  `--verify-all`, or by a peer that rejects the block when it is served.
- A snapshot holds two full states, so it is about twice the state's size.
- Disk space is not watched in advance: a full disk stops the node cleanly when a write fails.
