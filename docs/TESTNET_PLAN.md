# Plan: an independently operated public testnet

Status (v0.34.0): **not reached.** Today's networks are run by one person: the laptop testnet's four
validator keys were all created by `qchain init` on one machine, its P2P port is closed by design (only
the web page is reachable, through a Cloudflare tunnel), so nobody else can run a validator on it. This
document is the plan to change that; nothing in it has happened unless a section says so.

qchain is unaudited. A public testnet exercises the software under real conditions; it does not make the
software safe for value, and coins on it have none.

## What "independently operated" means here

1. Every validator key was generated on its operator's own machine (`qchain keygen --encrypt`); the
   genesis file contains only public keys (`qchain init --pubkeys`), so no single person ever held a
   validator's secret key.
2. No operator (the founder included) controls 1/3 or more of the voting power, at genesis or later.
   With four validators that means four different operators; seven gives room for two to be offline.
3. Validators run on machines in at least two hosting providers and two regions, so one provider outage
   cannot halt the chain (more than 1/3 of power down halts it; nothing is lost, it resumes after).
4. Anyone can join without permission: fetch and verify genesis, get coins, stake, run a node
   (`testnet-public.sh` rehearses this on one machine and passes).
5. At least two seed/RPC nodes run by different operators, P2P port open, so a newcomer does not depend
   on one server or one person.

## Blockers before going public (from the v0.19.2 review, see AUDIT_PREP.md)

| # | Blocker | Status |
|---|---------|--------|
| 1 | A node could not sync past heavy blocks (sync replies exceeded the 16 MiB frame) | **Fixed in v0.19.2** (R2), tested live |
| 2 | Free read-only calls could stop finality (views ran on the consensus thread) | **Fixed in v0.19.2** (R1), tested live |
| 3 | `fetch-genesis` did not check the genesis hash | **Fixed in v0.19.2** (`--sha3`) |
| 4 | Every block stayed in memory and startup replayed the whole chain | **Fixed in v0.20–v0.21:** blocks and explorer indexes are on disk, memory for them is bounded (BENCHMARKS.md), and restarts resume from a verified snapshot (10,000 blocks: 0.23 s instead of 14.6 s). The state is in memory by default and grows with accounts and contracts; `--low-memory` keeps it on disk but is experimental and not for validators of a public chain before blocker 8 |
| 5 | Contract calls are underpriced about 2x on a laptop (AUDIT_PREP O11) | In the draft of protocol 5, measured on a laptop (v0.30.1): 2.7 ns per gas at most instead of 4.6 |
| 6 | No fee priority or eviction in the mempool: it can be filled cheaply | **Fixed in v0.32.0** (F63) |
| 7 | Recovery after a long partition waited for TCP retransmission timers (46 s measured after 60 s) | **Fixed in v0.19.2** (heartbeat, F29): 5.2 s |
| 8 | Reading contract storage is priced for memory, not disk: with the state on disk a hostile block can take seconds (O26) | In the draft of protocol 5 |
| 9 | A validator that lost its disk had no safe way back | **Fixed in v0.24.0** (`qchain db backup`, `restore`) |
| 10 | Slow home lines stopped the chain; clocks a few seconds apart cost every third block | **Fixed in v0.23.0** and v0.24.1 (F58); the second not yet tried between two homes |
| 11 | One stranger without a coin could stop validators, fill their memory or cut a new node off (F64 to F75) | **Fixed in v0.34.0**, tested with attackers from up to 18 addresses (`tests/abuse.py`); not with thousands |

Items 5 and 8 must be done before the public chain's genesis: they change the rules, so they must be in the chain's protocol from block 0.

## Topology

```
               operators' own machines (validators, P2P 9100 open, HTTP closed)
   +-----------+   +-----------+   +-----------+   +-----------+   (+ more)
   | val A     |   | val B     |   | val C     |   | val D     |
   | provider 1|   | provider 2|   | home/ISP  |   | provider 1|
   | region EU |   | region US |   | region PK |   | region AS |
   +-----+-----+   +-----+-----+   +-----+-----+   +-----+-----+
         \               |               |               /
          +---------- full mesh over the PQ transport --------+
         /                                                     \
   +-----+------+                                      +-------+----+
   | seed/RPC 1 |  P2P 9100 open, HTTP behind a TLS     | seed/RPC 2 |
   | (founder)  |  reverse proxy, faucet, explorer      | (operator) |
   +------------+                                      +------------+
```

- Validators: one process per key, never two (`deploy/qchain-node.service`); key encrypted at rest,
  passphrase as a systemd credential; HTTP off or bound to 127.0.0.1.
- Seeds/RPC: not validators (a public HTTP endpoint is the most attacked surface). They carry the faucet
  and the explorer; HTTPS through a reverse proxy (Caddy/nginx) so wallet JavaScript cannot be changed in
  transit.
- Minimum hardware per validator, from the measurements in BENCHMARKS.md: 2 vCPU, 2 GB RAM, SSD, and a line of
  4 Mbit/s or more in each direction for four validators (ten need about as much since v0.30.0, thirty about 6 Mbit/s when blocks come every second). A clock set by the network (NTP).

## Genesis ceremony (no one holds anyone else's key)

1. Each operator: `qchain keygen --encrypt --dir ~/qchain --name val` on their own machine; publishes the
   `.pub` file and address in a pull request to a public testnet repository, signed from their GitHub
   account (identity = account, not a claim in a chat).
2. Coordinator: `qchain init --pubkeys a.pub,b.pub,... --wallets faucet --protocol 5` with equal stake (once protocol 5 is
   fixed; until then it is a draft, PROPOSAL_PROTOCOL5.md);
   publishes `genesis.bin` and its SHA3-256 in the same repository and announces the hash in a second
   channel.
3. Each operator independently: `qchain fetch-genesis --http <seed> --sha3 <hash>` (refuses a mismatch)
   or `deploy/setup-node.sh --genesis-sha3 <hash>`; starts at an agreed time. The chain finalizes once
   more than 2/3 of stake is online.
4. The faucet key is held by the coordinator and holds only coins, no stake; anything it funds that
   stakes counts towards that staker's share, and nobody should be helped past 1/3.

## Operating rules (each operator)

- Never run a second copy of a validator key, never restore `consensus.bin` or the data directory from
  an older copy (both look like double-signing and are slashed 100%). Back up the encrypted key file and the passphrase, and the
  chain with `qchain db backup`; come back with `qchain db restore`, which waits until it is safe to sign.
- Upgrades: patch versions (same protocol) can be mixed and rolled one validator at a time
  (`tests/net_faults.py` scenario D rolls all four with the chain finalizing); protocol changes need a
  new chain or a coordinated activation height, announced in advance.
- Monitoring: `/api/status` (height, round, peers, `stored_blocks`) every minute; alert if the height stops for 90 s (an idle chain makes a block every 30 s) or the
  round stays above 0, if peers drop below 2, or memory grows faster than BENCHMARKS.md predicts.
- Logs rotate (the node writes one line per block and per rejected message).

## Test programme for the public testnet

Run in order; each step has a pass condition and its numbers go into BENCHMARKS.md with the machines named.

| Step | What | Pass condition |
|------|------|----------------|
| 1 | 4 validators, 4 operators, 2 providers, 1 week idle | no halt longer than 60 s; memory and disk growth per day measured |
| 2 | WAN latency: finality time p50/p95 between regions | recorded; no round > 0 without a cause |
| 3 | Planned faults: stop one validator for 1 h; firewall one provider for 10 min; restart all one by one | the chain keeps finalizing with 3 of 4; resumes after the provider returns; nobody slashed |
| 4 | Load: `qchain loadtest` from a client machine, 100k transfers; a contract load (token transfers) | tx/s and finality latency recorded per machine; every node agrees; a late node syncs afterwards |
| 5 | Adversarial: `qchain attack`, `flood`, the view flood (review tool), an equivocating validator on a spare key | attacks cut off or slashed; finality continues |
| 6 | Newcomer: an outside person joins with `DEPLOY.md` only, syncs from genesis, stakes, validates | done without help from the founder |
| 7 | Grow to 7+ validators, no operator above 1/3 | finality time and bandwidth recorded |

Only after steps 1–7 hold for several weeks is it honest to call the network an independently operated
public testnet. An external security audit is a separate, later step and is not replaced by any of this.
