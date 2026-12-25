# Proposal: a gas price for reading state (protocol 5)

Status: **in the draft of protocol 5 since v0.29.0** (PROTOCOL_SPEC §17.6), measured there: BENCHMARKS.md. What follows is the proposal as it was. Gas prices are consensus rules, so this needs a new protocol
version, and that means a new chain. Chains of protocols 1 to 3 keep their rules. It answers AUDIT_PREP O26.

## The problem

`storage_read` costs 2,100 gas (100 for the host call, 2,000 for the read) plus 1 gas per byte copied. A block may buy
100,000,000 gas, so about 47,000 reads. The price was set for state in memory. Measured in the cloud
workspace (2 cores, file already in the page cache; BENCHMARKS.md):

| 47,000 reads in one block | In memory | `--low-memory` |
|---|---|---|
| values of 32 bytes, 1M entries | 0.11 to 0.16 s | 0.8 s with every record cached, else 2.3 to 5.3 s |
| values of 16 kB, 20,000 entries | not measured | 7 to 10 s |

Per read from disk that is 50 to 113 µs for a small value and 150 to 210 µs for a large one. A disk that has to be
read physically is slower; that has not been measured. The propose timeout is 3 s.

There is a second fault: a contract can pass `cap = 0` to learn a value's length. The node still reads and hashes up
to 16 kB, and the contract pays nothing for the bytes.

## The change

| | Protocol 3 | Protocol 5 |
|---|---|---|
| `GAS_STORAGE_READ` | 2,000 | **12,000** |
| Per byte | 1 per byte copied (at most `cap`) | **2 per byte of the stored value, whatever `cap` is** |
| `storage_write`, `storage_remove` | 20,000, writes + 100 per byte | the same: 4,000 writes took 0.53 s |
| Calls, deploys, code | 20,000 + 16 per byte of code | the same: 64 KiB of code is already 1,000,000 gas |

Expected worst case per block, from the measurements above, not yet measured with these prices:

| | Reads per block | Time |
|---|---|---|
| Small values | about 8,200 | 0.4 to 0.9 s |
| 16 kB values | about 2,200 | 0.3 to 0.5 s |

The value's length is only known after it is read. So the base price is charged before the read and the bytes after it, and a
contract that cannot pay for the bytes fails with `out of gas`. One read of at most 16 kB is then unpaid per failed
transaction, and that transaction still pays its fee for all its gas.

**What users notice.** Every storage read costs about 10,000 gas more. The fee is 1 coin per started 1,000,000 gas,
so a token transfer (a few reads) still costs 1 coin. A transaction can make at most about 1,600 reads.

## Not proposed

- **A lower price for a key already read in the same block** (as Ethereum does). It is fairer, but every node must then
  track exactly which keys were read, also in calls that failed, and that is a new source of consensus bugs. It can come later.
- **A lower block gas limit.** It would also cut contracts that only compute, which are priced well.

## If accepted

1. `chain.rs`: protocol 5 as a rule set; prices chosen by the chain's protocol, never by a node option.
2. Tests: old chains replay with identical receipts; new test vectors; the pinned gas numbers for both protocols; a
   block full of the dearest reads, timed in both modes on Linux and on the laptop.
3. PROTOCOL_SPEC §16 and the constants table, contracts/README, then a new test chain.

Only after step 2 shows such a block well under the propose timeout can `--low-memory` become safe for a validator
where strangers deploy contracts, or the default.
