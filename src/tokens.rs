//! What a node tells wallets and the explorer about tokens (QTS-1, contracts/TOKEN_STANDARD.md). Not consensus: a token is
//! a contract like any other. Contracts say in events which tokens moved, and any contract can emit any event. So the
//! index over those events (store.rs) only says where to look; what an address holds is asked of the contract itself.

use crate::chain::ViewSnapshot;
use crate::crypto::Address;
use crate::vm::{Event, Receipt};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const STANDARD: &str = "QTS-1";
/// Gas for one question to a token. The questions of the standard need about 0.2 million; a contract of the largest
/// size costs 1.1 million before its code runs.
const ASK_GAS: u64 = 2_000_000;
/// Tokens described in one answer, and the time for all of them: contracts that are slow on purpose get no more.
pub const MOST: usize = 25;
const TIME: Duration = Duration::from_millis(1_500);

/// One movement of tokens as an event tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub token: Address,
    /// zeros: the tokens are new
    pub from: Address,
    /// zeros: the tokens were destroyed
    pub to: Address,
    pub amount: u64,
}

impl Move {
    pub fn of(e: &Event) -> Option<Move> {
        if e.topic != b"Transfer" || e.data.len() != 72 {
            return None;
        }
        Some(Move {
            token: e.contract,
            from: e.data[..32].try_into().unwrap(),
            to: e.data[32..64].try_into().unwrap(),
            amount: u64::from_le_bytes(e.data[64..].try_into().unwrap()),
        })
    }
    /// The addresses it is about, each once.
    pub fn holders(&self) -> impl Iterator<Item = Address> {
        let (a, b) = (self.from, self.to);
        [a, b]
            .into_iter()
            .enumerate()
            .filter(move |(i, x)| *x != [0; 32] && (*i == 0 || a != b))
            .map(|(_, x)| x)
    }
}

/// The movements in a receipt, each with the number of its event.
pub fn moves(r: &Receipt) -> impl Iterator<Item = (u32, Move)> + '_ {
    (r.events.iter().enumerate()).filter_map(|(i, e)| Some((i as u32, Move::of(e)?)))
}

/// Characters that are not seen or turn the text around: two names could look the same with them.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}
fn name(b: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(b).ok()?;
    ((1..=32).contains(&b.len()) && !s.chars().any(hidden)).then(|| s.to_string())
}
fn symbol(b: &[u8]) -> Option<String> {
    let ok = |c: &u8| c.is_ascii_uppercase() || c.is_ascii_digit();
    ((1..=10).contains(&b.len()) && b.iter().all(ok)).then(|| String::from_utf8_lossy(b).into())
}
fn number(b: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(b.try_into().ok()?))
}

/// Everything a page needs to show a token, asked of its contract. What the contract does not answer, or answers with
/// something that is not of the kind, is null. Amounts are text: JavaScript has no whole numbers of 64 bits.
pub fn describe(s: &ViewSnapshot, token: &Address, holder: Option<&Address>) -> Option<Value> {
    let c = s.contract(token)?;
    let ask = |method: &str, input: &[u8]| {
        let r = (s.clone()).call_with(token, method, input.to_vec(), [0; 32], ASK_GAS);
        r.ok().filter(|r| r.ok).map(|r| r.ret)
    };
    let n = |v: Option<Vec<u8>>| v.and_then(|b| number(&b)).map(|x| x.to_string());
    let standard = ask("standard", b"").is_some_and(|b| b == STANDARD.as_bytes());
    let owner = ask("owner", b"").and_then(|b| Address::try_from(b).ok());
    Some(json!({
        "address": hex::encode(token),
        "standard": standard.then_some(STANDARD),
        "name": ask("name", b"").and_then(|b| name(&b)),
        "symbol": ask("symbol", b"").and_then(|b| symbol(&b)),
        "decimals": ask("decimals", b"").filter(|b| b.len() == 1 && b[0] <= 9).map(|b| b[0]),
        "supply": n(ask("total_supply", b"")),
        "balance": holder.map(|h| n(ask("balance_of", h))),
        "owner": owner.map(hex::encode),
        "admin": c.admin.map(hex::encode),
        "deployer": hex::encode(c.deployer),
        "deployed_at": c.height,
        "code_bytes": s.code_bytes(&c.code_hash),
    }))
}

/// `describe` for a list. Tokens there was no time for are named by address only, with `"unread": true`.
pub fn describe_all(s: &ViewSnapshot, tokens: &[Address], holder: Option<&Address>) -> Vec<Value> {
    let end = Instant::now() + TIME;
    let one = |t: &Address| {
        if Instant::now() < end {
            describe(s, t, holder)
        } else {
            Some(json!({"address": hex::encode(t), "unread": true}))
        }
    };
    tokens.iter().filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_well_formed_events_count() {
        let mut data = [[1u8; 32], [2; 32]].concat();
        data.extend(7u64.to_le_bytes());
        let e = |topic: &[u8], data: &[u8]| Event {
            contract: [9; 32],
            topic: topic.to_vec(),
            data: data.to_vec(),
        };
        let m = Move::of(&e(b"Transfer", &data)).unwrap();
        assert_eq!(
            (m.token, m.from, m.to, m.amount),
            ([9; 32], [1; 32], [2; 32], 7)
        );
        assert_eq!(m.holders().collect::<Vec<_>>(), [[1; 32], [2; 32]]);
        assert!(Move::of(&e(b"transfer", &data)).is_none());
        assert!(Move::of(&e(b"Transfer", &data[..71])).is_none());
        let own = Move { to: m.from, ..m };
        assert_eq!(own.holders().count(), 1);
        let new = Move { from: [0; 32], ..m };
        assert_eq!(new.holders().collect::<Vec<_>>(), [[2; 32]]);
    }

    #[test]
    fn names_that_deceive_the_eye_are_not_passed_on() {
        assert_eq!(name("Café ٹوکن".as_bytes()).unwrap(), "Café ٹوکن");
        for bad in [
            "",
            "a\nb",
            "a\u{200b}b",
            "\u{202e}abc",
            "\u{feff}x",
            &"x".repeat(33),
        ] {
            assert!(name(bad.as_bytes()).is_none(), "{bad:?}");
        }
        assert!(name(&[0xff]).is_none());
        assert_eq!(symbol(b"QTK").unwrap(), "QTK");
        for bad in ["", "qtk", "Q K", "QTKQTKQTKQT"] {
            assert!(symbol(bad.as_bytes()).is_none());
        }
    }
}
