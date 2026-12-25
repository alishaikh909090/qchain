# Proposal: what protocol 4 should change

Status on 2026-12-25: **a list of decisions, nothing of it is implemented.** Rules can only change on a new chain, so everything that needs new rules
is decided together, once, before the public testnet's first block. Chains of protocols 1 to 3 keep their rules. The numbers are from the documents named beside
them; what was not measured says so.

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
the lowest fee becomes a rule; ordering by fee and throwing out the cheapest from a full mempool (O18) stay with the nodes and can be done on today's chain.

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

## Not in protocol 4

- Mining. The chain is proof of stake, and a second way to agree would double what has to be right.
- A second signature scheme beside ML-DSA. The format has room for one (`scheme`), so it does not need to be decided now.
- Anything else that can be done without new rules: the idle wait after a restart (O27), the mempool (O18), pages.

## How it would be built

1. The answers to 1 to 12, written into PROTOCOL_SPEC as text first.
2. Protocol 4 as a set of rules beside 1 to 3, chosen by the chain, never by a node's option. Old chains must replay with the same receipts and roots.
3. New test vectors, a second implementation of the changed parts in JavaScript, the models and fuzz targets for each new rule, and the worst full block timed on Linux and on the laptop.
4. A private chain for some days, with the friend's computer; then the public testnet (TESTNET_PLAN.md).
