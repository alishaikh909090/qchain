//! A chain in memory for contract authors: three people, no network, no files, no waiting. What a contract does here it does on a
//! network too: the same code runs it, with the same gas, fees and limits. Signatures are left out, and blocks are only counted. `Local::new` follows protocol
//! 3, `Local::with_protocol(5)` the draft of protocol 5, where amounts count millionths of a coin and contracts know the time.
//!
//! ```no_run
//! use qchain::local::{Input, Local};
//! let mut chain = Local::new();
//! let jar = chain.deploy("alice", &std::fs::read("jar.wasm").unwrap(), Input::new()).unwrap();
//! let r = chain.call("bob", jar, "put", Input::new(), 500);
//! assert!(r.ok, "{}", r.error);
//! ```

use crate::chain::{Chain, Genesis, State, Tx, TxBody, TxKind, apply_tx_sig_checked, view_call};
use crate::client::deploy_gas;
use crate::crypto::{Address, Keypair, SCHEME_MLDSA65};
use crate::rules::rules;
use crate::vm::{self, Frame, Receipt};

/// They have 1,000,000 coins each at the start.
pub const PEOPLE: [&str; 3] = ["alice", "bob", "carol"];
/// What a call here costs its sender under protocol 3: 2 coins for 2,000,000 gas. (Under protocol 5 4,000,000 gas for 4 coins.)
pub const FEE: u64 = 2;
const CHAIN: u32 = 1;

pub struct Local {
    state: State,
    height: u64,
    people: Vec<Keypair>,
    proposer: Address,
}

/// What a method gets, one value after the other.
#[derive(Default, Clone)]
pub struct Input(pub Vec<u8>);
impl Input {
    pub fn new() -> Input {
        Input::default()
    }
    pub fn u64(self, n: u64) -> Input {
        self.bytes(&n.to_le_bytes())
    }
    pub fn address(self, a: &Address) -> Input {
        self.bytes(a)
    }
    pub fn text(self, s: &str) -> Input {
        self.bytes(s.as_bytes())
    }
    pub fn bytes(mut self, b: &[u8]) -> Input {
        self.0.extend_from_slice(b);
        self
    }
}

impl Default for Local {
    fn default() -> Self {
        Self::new()
    }
}

impl Local {
    pub fn new() -> Local {
        Local::with_protocol(3)
    }
    pub fn with_protocol(protocol: u32) -> Local {
        let coin = rules(protocol).coin;
        // the same keys, and so the same addresses, in every run
        let key = |i: u8| Keypair::from_seed(&[i; 32]);
        let people: Vec<Keypair> = (1..=3).map(key).collect();
        let validators: Vec<Keypair> = (11..=14).map(key).collect();
        let g = Genesis {
            chain_id: CHAIN,
            validators: (validators.iter())
                .map(|v| (v.pk.clone(), 100_000 * coin))
                .collect(),
            alloc: (people.iter())
                .map(|k| (k.address(), 1_000_000 * coin))
                .collect(),
        };
        let mut state = Chain::from_genesis_protocol(&g, protocol).state;
        if state.rules().knows_time {
            state.v5.time = 1_800_000_000_000;
        }
        Local {
            state,
            height: 1,
            people,
            proposer: validators[0].address(),
        }
    }
    fn key(&self, who: &str) -> &Keypair {
        let i = PEOPLE.iter().position(|p| *p == who);
        &self.people[i.unwrap_or_else(|| panic!("there is no {who:?}, only {PEOPLE:?}"))]
    }
    /// The address of one of the three.
    pub fn address(&self, who: &str) -> Address {
        self.key(who).address()
    }
    /// The coins of anybody, contracts too.
    pub fn balance(&self, a: &Address) -> u64 {
        self.state.acct(a).balance
    }
    /// The height of the block the next call is in.
    pub fn height(&self) -> u64 {
        self.height
    }
    /// The time a contract sees, in seconds since 1970 (0 before protocol 5). Each transaction here takes one second.
    pub fn time(&self) -> u64 {
        self.state.v5.time / 1000
    }
    /// So many seconds go by, without blocks.
    pub fn wait(&mut self, seconds: u64) {
        if self.state.rules().knows_time {
            self.state.v5.time += seconds * 1000;
        }
    }
    /// So many blocks go by.
    pub fn skip(&mut self, blocks: u64) {
        self.height += blocks;
    }

    fn run(&mut self, who: &str, kind: TxKind, gas: u64) -> Receipt {
        let k = self.key(who);
        let tx = Tx {
            body: TxBody {
                scheme: SCHEME_MLDSA65,
                from: k.address(),
                kind,
                fee: self.state.rules().gas_fee(gas),
                nonce: self.state.acct(&k.address()).nonce,
                chain_id: CHAIN,
            },
            sig: vec![],
            pk: Some(k.pk.clone()),
        };
        let done = apply_tx_sig_checked(&mut self.state, &tx, CHAIN, &self.proposer, self.height);
        if let Err(e) = done {
            // it would not get into a block at all: not enough coins, no such contract, code that is not allowed
            return Receipt {
                tx: tx.id(),
                ok: false,
                gas_used: 0,
                ret: vec![],
                events: vec![],
                error: format!("refused by the network: {e:?}"),
                contract: None,
            };
        }
        self.height += 1;
        self.wait(1);
        self.state.v3.receipts.last().cloned().unwrap()
    }
    /// Puts a contract on the chain. Nobody can replace it later.
    pub fn deploy(&mut self, who: &str, code: &[u8], input: Input) -> Result<Address, String> {
        let from = self.address(who);
        let address = vm::contract_address(&from, self.state.acct(&from).nonce);
        let gas = deploy_gas(code.len());
        let kind = TxKind::Deploy {
            code: code.to_vec(),
            input: input.0,
            gas,
            admin: None,
        };
        let r = self.run(who, kind, gas);
        if r.ok { Ok(address) } else { Err(r.error) }
    }
    /// One transaction in a block of its own. `coins` go along with it.
    pub fn call(
        &mut self,
        who: &str,
        contract: Address,
        method: &str,
        input: Input,
        coins: u64,
    ) -> Receipt {
        let gas = self.state.rules().usual_gas;
        let kind = TxKind::Call {
            contract,
            method: method.into(),
            input: input.0,
            amount: coins,
            gas,
        };
        self.run(who, kind, gas)
    }
    /// Only reads, free of charge.
    pub fn view(&self, contract: Address, method: &str, input: Input) -> Frame {
        view_call(
            &self.state,
            &contract,
            method,
            input.0,
            [0; 32],
            self.height,
        )
        .unwrap_or_else(|e| panic!("{method}: {e}"))
    }
    /// A view that answers with one number.
    pub fn number(&self, contract: Address, method: &str, input: Input) -> u64 {
        let f = self.view(contract, method, input);
        assert!(f.ok, "{method}: {}", f.error);
        let n = f.ret.as_slice().try_into();
        u64::from_le_bytes(n.unwrap_or_else(|_| panic!("{method} did not answer with a number")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contract_without_a_network() {
        let token = include_bytes!("../contracts/build/standard_token.wasm");
        let mut c = Local::new();
        let (alice, bob) = (c.address("alice"), c.address("bob"));
        let init = Input::new().u64(500).u64(0).u64(0).text("TOK Token");
        let t = c.deploy("alice", token, init).unwrap();
        let of = |a: &Address| Input::new().address(a);
        assert_eq!(c.number(t, "balance_of", of(&alice)), 500);
        let r = c.call("alice", t, "transfer", of(&bob).u64(200), 0);
        assert!(r.ok, "{}", r.error);
        assert_eq!(r.events[0].topic, b"Transfer");
        assert_eq!(c.number(t, "balance_of", of(&bob)), 200);
        let r = c.call("bob", t, "transfer", of(&alice).u64(201), 0);
        assert_eq!(r.error, "abort: insufficient token balance");
        // fees are paid as on a network, also for what failed
        assert_eq!(c.balance(&bob), 1_000_000 - FEE);
        assert_eq!(c.height(), 4);
        // what would not even get into a block
        let r = c.call("bob", t, "transfer", Input::new(), 2_000_000);
        assert!(
            !r.ok && r.error.starts_with("refused by the network"),
            "{}",
            r.error
        );
        assert!(c.deploy("bob", b"no code", Input::new()).is_err());
        assert_eq!(c.height(), 5); // that was a transaction, and it cost its fee
        let bad = Input::new().u64(500).u64(10).u64(0).text("TOK Token");
        assert_eq!(
            c.deploy("bob", token, bad).unwrap_err(),
            "abort: at most 9 decimals"
        );
    }

    /// The same under the draft of protocol 5: millionths, and time.
    #[test]
    fn the_draft_of_protocol_5() {
        let code = wat::parse_str(
            r#"(module (import "env" "time" (func $t (result i64))) (import "env" "set_return" (func $r (param i32 i32))) (memory (export "memory") 1)
            (func (export "now") (i64.store (i32.const 0) (call $t)) (call $r (i32.const 0) (i32.const 8))))"#,
        )
        .unwrap();
        assert!(Local::new().deploy("alice", &code, Input::new()).is_err());
        let mut c = Local::with_protocol(5);
        let clock = c.deploy("alice", &code, Input::new()).unwrap();
        let t = c.time();
        assert_eq!(c.number(clock, "now", Input::new()), t);
        c.wait(86_400);
        let r = c.call("bob", clock, "now", Input::new(), 0);
        assert_eq!(r.ret, (t + 86_400).to_le_bytes());
        assert_eq!(c.time(), t + 86_401);
        assert_eq!(c.balance(&c.address("bob")), (1_000_000 - 4) * 1_000_000);
    }

    /// Blocks can go by, coins can go along, and a contract pays out.
    #[test]
    fn time_and_coins() {
        let mut c = Local::new();
        let lock = include_bytes!("../contracts/build/timelock.wasm");
        let l = c.deploy("alice", lock, Input::new()).unwrap();
        let (bob, end) = (c.address("bob"), c.height() + 100);
        let input = Input::new().address(&bob).u64(end).u64(end).u64(end).u64(0);
        assert!(c.call("alice", l, "lock_coins", input, 700).ok);
        assert_eq!(c.balance(&l), 700);
        assert!(!c.call("bob", l, "claim", Input::new().u64(0), 0).ok);
        c.skip(100);
        assert!(c.call("bob", l, "claim", Input::new().u64(0), 0).ok);
        assert_eq!(c.balance(&bob), 1_000_000 + 700 - 2 * FEE);
    }
}
