# Writing contracts that keep other people's money

What goes wrong in contracts, and what that means on this chain. It is written from the examples here and the mistakes found while making them; it is no
replacement for somebody else reading your code. **Nothing in this repository has been audited.** A contract without an admin can never be repaired.

## What this chain does for you

- **Nobody can call back into a contract that is running.** A callee that tries gets `Reentrant`. The mistake behind the best-known thefts elsewhere cannot be made here.
  Another contract can still be called in between, by the same transaction.
- **All or nothing.** If a call ends with `abort`, a panic or no gas, everything it did is undone, also what the contracts it called did, and the coins sent with it go back. Only the
  fee is gone.
- `init` runs once, at deploy, and nobody can call it later. `migrate` runs only in an upgrade by the admin.
- The caller cannot be faked: `caller()` is who signed the transaction, or the contract that is calling.

## What it does not do: a list to go through

**Who may do this?** Every method that is exported can be called by anybody. Ask for each one: who is calling, and what if it is a stranger, a contract, or both sides at once?

**Coins**
- A method that has no use for coins must refuse them: `require(value() == 0, …)`. Otherwise they stay in the contract for ever (F59: the token example until v0.27.0).
- An ordinary payment to the contract's address runs no code. `balance()` can therefore be larger than what you wrote down, and anybody can make it so. Decide by what you
  wrote down, never by `balance()` (`exchange` keeps its own numbers, so nobody can move the price with a gift).
- Write down first what is paid, then pay. It is undone together if something fails, but the next reader understands it.

**Numbers**
- In a normal release build `u64::MAX + 1` is 0, without a word. Set `overflow-checks = true` in `Cargo.toml`, as the template does, or use `checked_add` and `checked_sub`.
- Multiply before you divide, in `u128`. Round in favour of the contract, both ways: what is taken in up, what is paid out down. One unit too much for each call is a hole.
- Dividing a pot into shares: the first one can make a single share so expensive that everybody after loses by rounding. `exchange` keeps 1,000 shares back.

**Other contracts**
- `call(…)` returns `Err` if the callee failed, and your contract goes on. Look at the result every time; usually the right answer is `abort`.
- A token is somebody else's program. It can lie, refuse, keep a part, or be replaced by its admin. Compare `balance_of` before and after when you take tokens in (`qchain_token::keep`),
  and make sure that a bad token can only hurt those who chose it.
- An answer is bytes. Check the length before you read a number from it.

**Being kept waiting**
- Can somebody block others by doing nothing? Every step that needs a person needs a way on without them (`escrow`: whoever is silent loses the right to object).
- Can somebody block others by being paid? Paying coins runs no code here and cannot fail for the receiver's sake. A token payment can fail. Let people fetch their money instead of
  sending it to many in one call.
- **Lists that others can make longer** cost gas to read. Never loop over a list without a limit; answer in pages, as `items_of` does.

**Deposits (protocol 5, a draft)**
- Whoever signs a call leaves a deposit for what it stores, a coin for a thousand bytes, and gets it back when the entry goes. So remove what is no longer needed, and say in the description who pays for what stays.
- A call fails if the signer cannot leave the deposit. Do not count on a call that stores something for somebody who has no coins left.
- An entry that keeps its size keeps its payer. Values of a fixed size (8 bytes for a number, not text) keep a contract from moving deposits back and forth.

**Time**
- `height()` counts blocks, not seconds. A quiet chain makes one every 30 s, a busy one every second, and anybody can make it busy. A deadline of 1,000 blocks can be 17 minutes.
- `time()` (protocol 5, a draft) gives seconds, and the block's maker chooses it, up to about 15 seconds ahead, never before the block before. Good for days. Do not let anything depend on a few seconds.
- Who proposes a block chooses the order in it, and transactions are public before. An order must say the least it accepts and until when (`swap`). Do not use the height, or anything else
  on the chain, as a random number: the proposer can choose.

**What people agree to**
- A page asks one node, and that node can lie. When people agree to something that is on the chain, let them name the hash of it (`approve` of the multisig, `accept` of the escrow): then a
  lie leads to a refusal.
- Everything in the storage can be read by everybody. There are no secrets in a contract.

**Input**
- End with `done()`: an input that is too long is a mistake of the caller, and it is better to say so.
- Text from strangers goes into pages. Limit its length, and refuse characters that cannot be seen (`qchain_token::create`).
- Two keys must never be the same by accident. Give each kind its own beginning (`b:`, `a:`), and put a part of variable length last.

**The admin**
- Whoever is the admin can take everything, whatever the code says. For money of others: none, or a `multisig`. Say so where you publish the address.

## How to test it

The examples are tested like this, and it found something each time:

1. **Every refusal**, with its exact reason, and that nothing changed after it (`refused` in `src/wallet_contract_tests.rs`). This is more work than the tests of what works, and worth more.
2. **A model.** A few hundred random calls by three people, on the contract and on a few lines of ordinary code that compute the same in another way; after each call all balances are
   compared. Count how often each method succeeded, or the test may have tried nothing: the first plan for the escrow had one accepted deal in 700 calls.
3. **The money adds up**, after every call: what the contract holds is what it owes. The fuzz target `contract_exec` checks that with input nobody would think of.
4. **Plant mistakes** in a copy, one at a time, and see whether the tests notice. For the three contracts of v0.27.0, 32 of 33 were noticed at once. The last one, a payment
   that came one block late, showed a hole in a test.
5. The edges of time: the last block in which something is allowed, and the first in which it is not.
6. The numbers 0, 1 and 18,446,744,073,709,551,615.

`qchain::local` (the template uses it) runs all of this without a network.

## The examples, looked at with this list (v0.28.0, by their author)

| Example | For real use? | What to know |
|---|---|---|
| `standard_token` | as a pattern | Coins sent along are refused since v0.27.0. An owner can make more if it was made that way; the page of the token shows it |
| `multisig` | as a pattern | Too many lost keys are the end of the money. Proposals do not expire |
| `timelock` | as a pattern | Heights, not dates |
| `escrow` | as a pattern | The seller must look at the arbiter; nothing in the contract can do that |
| `exchange` | as a pattern | As good as the worse of its tokens. Whoever proposes the block sees orders before they are done |
| `collection` | as a pattern | The link of an item can stop working; its hash is what counts |
| `counter`, `counter_v2` | no | They show an upgrade. Anybody can count; coins sent along are lost |
| `token` | no, use `standard_token` | No allowances; coins sent along are lost; tokens sent to the zero address or to itself are lost |
| `piggybank` | no | Coins sent along with `withdraw` are lost; only `deposit` writes them down |
| `dripper` | no | "Once for each address" is no limit: addresses are free, and only the fee stands in the way. Coins sent along are lost |

The four older ones stay as they are, because a test pins the gas costs of the chain with their exact code.
