# Proposal: what protocol 5 should change

Status on 2026-12-25: **decided along the recommendations and implemented as a draft** (`qchain init --protocol 5`, PROTOCOL_SPEC §17): a first one in v0.29.0, which had the number 4, and with points 8 and 14 the second in v0.30.0. A draft can still change, and a chain made
with it may then stop working; new chains are protocol 3 unless asked otherwise. Rules can only change on a new chain, so everything that needs new rules
is decided together, once, before the public testnet's first block. Chains of protocols 1 to 3 keep their rules. The text below is the one the decisions were made on; the table says what came of it.

| | Decision | In the draft |
|---|---|---|
| 1 | Reading costs by the byte | Yes: 12,000 and 2 for each stored byte. A full block of reads of 16 kB values from disk took 4.0 s and takes 0.2 s; of small ones 2.9 s and 0.5 s (BENCHMARKS.md) |
| 2 | Calls cost twice as much | Yes. The slowest case is 1.3 ns for each gas in the cloud, before 1.7, and 2.7 on the laptop, before 4.6 |
| 3 | Contracts know the time | Yes: `time()`, whole seconds |
| 4 | Reward for time | Yes: 30 coins a second, at most a minute for each block. Paid for the time between the two blocks *before* the leader's own, because a leader chooses its own block's time and could otherwise take the reward of the next ones, too |
| 5 | Six decimals | Yes. Commands, explorer and wallet show and read coins with a point |
| 6 | The lowest fee is a rule | Yes: 0.1 coin, about what checking a signature costs at the price of gas. A million gas costs a coin, as before, and parts of a million cost parts of a coin |
| 7 | ML-DSA check for contracts | No: nothing on the first public testnet needs it |
| 8 | A deposit for what is stored | Yes, (b): a coin for a thousand bytes, kept for whoever stored them, back when the entry goes, whoever removes it. Never more than ten times the fee that was signed. The amount is a guess, like all prices here, and belongs with point 12 |
| 9 | Unused gas comes back | No. Instead a free trial run (`POST /api/try`): the wallet tries each call first and buys a quarter more than it used |
| 10 | A caller hears why | Yes: `return_read` after a failed call, at most 256 bytes |
| 11 | How many validators | No rule changed; the limit stays 100. Measured: each validator sends 1.4 MB for a block with 10 of them, 5.8 MB with 20 and 11 MB with 30 (BENCHMARKS.md). About half of it was votes passed on to peers that had them, the rest final blocks sent to peers that had them. Since v0.30.0 both go only where they are missing, on every chain and without new rules: 0.15, 0.37 and 0.76 MB. The next limit is the block itself, which carries every vote (200 kB with 30) |
| 12 | Penalties | Unchanged, for a testnet whose coins have no value |
| 13 | **Who leads next** (new) | Yes. While the draft was written it turned out that a leader can choose the next leader, itself, under protocols 1 to 3 (AUDIT_PREP F62). The draft has a fixed order by stake |
| 14 | Waiting times in blocks (new) | Yes, in time: coins taken out of stake come back after 7 days, jail is 10 minutes, a raised commission waits a day. Cheating can be punished for those 7 days, too |

Each point has what is wrong today, the choices, and a recommendation. The answer is the owner's.

## A. Should be in

**1. Reading state costs by the byte.** (PROPOSAL_READ_GAS.md, AUDIT_PREP O26.) A full block of reads takes 7 to 10 s from disk today, and the leader has 3 s.
Recommended: 12,000 gas for each read and 2 for each stored byte.

**2. Calls cost about twice as much.** (O11.) On a laptop, calls take 3.5 to 4.4 ns for each gas, other instructions 1.4 to 2.3. Recommended: double `FUEL_CALL`,
`FUEL_CALL_INDIRECT` and `GAS_CALL_CODE_BYTE`, and measure a full block again on the slowest machine meant to be a validator.

**3. Contracts can ask for the time.** Today they count blocks, and a block takes 1 s on a busy chain and 30 s on a quiet one, so a deadline of 100,000 blocks is anything from a day
to five weeks. The block's header already has a time. Rules today: never earlier than the block before. That it is at most 15 s ahead is only what
nodes do when they vote, not a rule. Recommended: `time()` returns the header's time in whole seconds, with this said in the guide: the leader can choose it within about 15 s, so it is good for
days and useless as a random number.

**4. The reward counts time, not blocks.** Each block makes 1,000 new coins (`BLOCK_REWARD`). A quiet chain makes about 2,900 blocks a day, a busy one up to 86,400. So whoever keeps the chain busy,
which costs a few coins of fees for each block, makes up to 30 times as many new coins, and validators earn from it. It was noticed while writing this list (O28). Recommended: a reward for each second since the
block before, with an upper limit for each block, so that a stop of the chain is not paid either. It depends on the header's time, so the limit must be small enough that moving the clock 15 s ahead gains nothing
worth having.

**5. How small the smallest amount is.** A coin has no parts today, and the lowest fee is 1 coin. If a coin is ever worth something, a payment cannot cost less than one. Amounts are 64-bit
numbers, so there is room. Recommended: the smallest unit is a millionth of a coin (6 decimals), the rules go on counting units, and only the genesis, the constants and the pages change. The largest
possible supply is then 18 million million coins. Changing it later means a new chain, so it belongs here.

**6. The fee is a rule.** (O2, F11.) That a fee must be paid at all is what nodes ask for before they pass a transaction on, not a rule: a leader can put free transactions into its own blocks. Recommended:
the lowest fee becomes a rule; ordering by fee and throwing out the cheapest from a full mempool (O18) stay with the nodes and can be done on today's chain (done, v0.32.0).

## B. To decide: useful, but with a price

**7. Checking an ML-DSA signature in a contract.** It would allow payments that somebody else sends for you, and bridges. One check takes about 0.15 ms, which is 40,000 to 80,000 gas at today's
speeds; it would cost about 150,000 with the hashing of up to a few kB. Recommended: yes, if there is a use for it on the first public testnet. No, if not: it is one more thing to audit.

**8. A deposit for what is stored.** Storing costs a fee once, and every validator keeps it for ever. At 20,000 gas and 100 for each byte, a full block can store about 3,300 entries of 100 bytes for
100 coins. Choices: (a) nothing, as today; (b) a deposit for each byte that comes back when the entry is removed; (c) rent. Rent makes contracts die when nobody pays, which surprises people. Recommended: (b), but it touches the
sum of all coins (`supply + burned = genesis + minted`), so it needs the most care of everything here. If it is not ready, go without it on a testnet.

**9. Unused gas comes back.** Today all of it is paid. Recommended: no. It is the simplest rule, it makes a block's limit honest, and a free trial run (a feature of the nodes, no rule) solves the real problem, which is
not knowing how much to buy.

**10. A callee's error text reaches its caller.** (O15.) "The token refused" would become "the token refused: more than the allowance". Recommended: yes, at most 256 bytes, paid like other copied bytes. It is small and
helps everybody who has to find a mistake.

## C. Must be known before the chain starts, may need rules

**11. How many validators.** (O17.) Votes are 3.3 KB each and are not combined; with 4 validators each sends about 170 KB for an empty block, and it grows roughly with the square of their number. There is no combined
form of ML-DSA signatures that is a standard. Choices: a small set (up to about 20 to 30, not measured) for the first public testnet, or a certificate that carries only the votes that are needed, or votes sent only to those who ask.
Recommended: measure 10, 20 and 30 validators first; start with a small set.

**12. Penalties.** (O2.) The percentages for slashing and for the reporter are placeholders that nobody has analysed. Recommended: keep them for a testnet whose coins have no value, and say so; have them looked at before anything with value.

## Not in protocol 5

- Mining. The chain is proof of stake, and a second way to agree would double what has to be right.
- A second signature scheme beside ML-DSA. The format has room for one (`scheme`), so it does not need to be decided now.
- Anything else that can be done without new rules: the mempool (O18, done), pages.

## How it was planned to be built

1. The answers to 1 to 12, written into PROTOCOL_SPEC as text first.
2. Protocol 5 as a set of rules beside 1 to 3, chosen by the chain, never by a node's option. Old chains must replay with the same receipts and roots.
3. New test vectors, a second implementation of the changed parts in JavaScript, the models and fuzz targets for each new rule, and the worst full block timed on Linux and on the laptop.
4. A private chain for some days, with the friend's computer; then the public testnet (TESTNET_PLAN.md).
