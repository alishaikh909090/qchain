//! What differs between the protocols, as numbers. A chain has one protocol from its genesis on (`State::protocol`), and nothing else
//! chooses between these: no option of a node, no version of the program. docs/PROTOCOL_SPEC.md §14 and §17.
//!
//! Protocols 1 to 3 can never change: chains exist that were made with them, and they are executed again block by block.

/// Units in a coin from protocol 5 on. Before, a unit was a coin.
pub const COIN: u64 = 1_000_000;
/// In milliseconds.
pub const DAY: u64 = 86_400_000;

#[derive(Debug, PartialEq)]
pub struct Rules {
    /// What people call one coin, in the units the chain counts.
    pub coin: u64,
    /// Digits after the point when units are written as coins (10^decimals = coin).
    pub decimals: u32,
    pub min_stake: u64,
    pub min_self_stake: u64,
    pub min_delegation: u64,
    /// The lowest fee a block may carry (0: no rule about it; nodes still ask for `relay_fee`).
    pub min_fee: u64,
    /// What nodes ask for before they pass a transaction on.
    pub relay_fee: u64,
    /// Gas that one unit of fee buys.
    pub gas_per_unit: u64,
    /// New units for each block ...
    pub block_reward: u64,
    /// ... and for each millisecond, of which at most `max_paid_ms` count for one block.
    pub reward_per_ms: u64,
    pub max_paid_ms: u64,
    /// The block's time is in the state, contracts can ask for it, and the reward counts it.
    pub knows_time: bool,
    /// A contract learns why the one it called failed.
    pub tells_why: bool,
    pub fuel_call: u8,
    pub fuel_call_indirect: u8,
    pub gas_call_code_byte: u64,
    pub gas_storage_read: u64,
    /// For each byte of the stored value; None: for each byte copied, `vm::GAS_BYTE`.
    pub gas_storage_read_byte: Option<u64>,
    /// Units kept for each byte a contract stores, until the entry is gone (`vm::World::deposits`).
    pub deposit_per_byte: u64,
    /// How long coins taken out of stake can still be slashed, how long a raised commission waits, and how long jail is, in milliseconds. 0: counted
    /// in blocks (`chain::UNBOND_BLOCKS` and the ones beside it).
    pub unbond_ms: u64,
    pub commission_ms: u64,
    pub jail_ms: u64,
    /// No rule: the gas a command buys for a call if nobody says how much. Enough for a contract that calls two others.
    pub usual_gas: u64,
}

const UP_TO_3: Rules = Rules {
    coin: 1,
    decimals: 0,
    min_stake: crate::chain::MIN_STAKE,
    min_self_stake: crate::chain::MIN_SELF_STAKE,
    min_delegation: crate::chain::MIN_DELEGATION,
    min_fee: 0,
    relay_fee: 1,
    gas_per_unit: crate::vm::GAS_PER_COIN,
    block_reward: crate::chain::BLOCK_REWARD,
    reward_per_ms: 0,
    max_paid_ms: 0,
    knows_time: false,
    tells_why: false,
    fuel_call: crate::vm::FUEL_CALL,
    fuel_call_indirect: crate::vm::FUEL_CALL_INDIRECT,
    gas_call_code_byte: crate::vm::GAS_CALL_CODE_BYTE,
    gas_storage_read: crate::vm::GAS_STORAGE_READ,
    gas_storage_read_byte: None,
    deposit_per_byte: 0,
    unbond_ms: 0,
    commission_ms: 0,
    jail_ms: 0,
    usual_gas: 2_000_000,
};

const FIVE: Rules = Rules {
    coin: COIN,
    decimals: 6,
    min_stake: 10_000 * COIN,
    min_self_stake: 5_000 * COIN,
    min_delegation: 1_000 * COIN,
    // about what checking a signature costs, at the price of gas (0.15 ms)
    min_fee: COIN / 10,
    relay_fee: COIN / 10,
    // a million gas is one coin, as before
    gas_per_unit: 1,
    block_reward: 0,
    // 30 coins a second: what a quiet chain pays under protocol 3 (1,000 for a block every 30 s)
    reward_per_ms: 30 * COIN / 1000,
    max_paid_ms: 60_000,
    knows_time: true,
    tells_why: true,
    fuel_call: 6,
    fuel_call_indirect: 12,
    gas_call_code_byte: 32,
    gas_storage_read: 12_000,
    gas_storage_read_byte: Some(2),
    // a coin for a thousand bytes. Never more than ten times what the gas for writing them costs, so the fee a sender signs is also a limit for this
    deposit_per_byte: COIN / 1000,
    unbond_ms: 7 * DAY,
    commission_ms: DAY,
    jail_ms: DAY / 144,
    usual_gas: 4_000_000,
};

static OLD: Rules = UP_TO_3;
static NEW: Rules = FIVE;

/// The protocols this version knows. 4 was the first draft of protocol 5, only in v0.29.0; its rules are gone.
pub fn known(protocol: u32) -> bool {
    matches!(protocol, 1 | 2 | 3 | 5)
}

/// The numbers of this protocol.
pub fn rules(protocol: u32) -> &'static Rules {
    if protocol >= 5 { &NEW } else { &OLD }
}

impl Rules {
    /// Smallest fee that buys `gas`, the lowest fee of any transaction included.
    pub fn gas_fee(&self, gas: u64) -> u64 {
        gas.div_ceil(self.gas_per_unit).max(self.min_fee)
    }

    /// How long coins taken out of stake are held.
    pub fn unbonding(&self) -> String {
        match self.unbond_ms / DAY {
            0 => format!("{} blocks", crate::chain::UNBOND_BLOCKS),
            days => format!("{days} days"),
        }
    }
    /// How long a raised commission waits.
    pub fn commission_wait(&self) -> String {
        match self.commission_ms / 3_600_000 {
            0 => format!("{} blocks", crate::chain::COMMISSION_DELAY),
            hours => format!("{hours} hours"),
        }
    }
    /// The end of a wait, as the state counts it, for people.
    pub fn when(&self, at: u64) -> String {
        if !self.knows_time {
            return format!("#{at}");
        }
        // the date from the days since 1970 (Howard Hinnant, "chrono-compatible low-level date algorithms")
        let (days, ms) = (at / DAY + 719_468, at % DAY);
        let (era, doe) = (days / 146_097, days % 146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let (d, m) = (
            doy - (153 * mp + 2) / 5 + 1,
            if mp < 10 { mp + 3 } else { mp - 9 },
        );
        let y = yoe + era * 400 + (m <= 2) as u64;
        let min = ms / 60_000;
        format!("{y}-{m:02}-{d:02} {:02}:{:02} UTC", min / 60, min % 60)
    }

    /// Units as coins, the way people read them: "1.5", "0.000001", "20,000" is written without the comma.
    pub fn show(&self, units: u64) -> String {
        let (whole, part) = (units / self.coin, units % self.coin);
        if part == 0 {
            return whole.to_string();
        }
        let digits = format!("{part:0width$}", width = self.decimals as usize);
        format!("{whole}.{}", digits.trim_end_matches('0'))
    }

    /// The other way round. Exact or not at all: an amount is never rounded.
    pub fn parse(&self, coins: &str) -> Result<u64, String> {
        let (whole, part) = coins.split_once('.').unwrap_or((coins, ""));
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty() || !digits(whole) || !digits(part) || coins.ends_with('.') {
            return Err(format!("\"{coins}\" is not an amount of coins"));
        }
        if part.len() > self.decimals as usize {
            return Err(match self.decimals {
                0 => format!("\"{coins}\": this chain has whole coins only"),
                n => format!("\"{coins}\": a coin has at most {n} decimals"),
            });
        }
        let part = format!("{part:0<width$}", width = self.decimals as usize);
        let too_much = || format!("\"{coins}\" is more than there can be");
        let whole: u64 = whole.parse().map_err(|_| too_much())?;
        let part: u64 = if part.is_empty() {
            0
        } else {
            part.parse().unwrap()
        };
        (whole.checked_mul(self.coin))
            .and_then(|w| w.checked_add(part))
            .ok_or_else(too_much)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_protocol_has_its_numbers() {
        for p in 1..=3 {
            assert_eq!(rules(p), &UP_TO_3);
        }
        assert_eq!(rules(5), &FIVE);
        let all: Vec<u32> = (0..10).filter(|p| known(*p)).collect();
        assert_eq!(all, [1, 2, 3, 5]);
        for r in [&UP_TO_3, &FIVE] {
            assert_eq!(10u64.pow(r.decimals), r.coin);
            // paid for each block or for time, not both
            assert!((r.block_reward == 0) != (r.reward_per_ms == 0));
            assert_eq!(r.knows_time, r.reward_per_ms > 0);
            for ms in [r.unbond_ms, r.commission_ms, r.jail_ms] {
                assert_eq!(r.knows_time, ms > 0);
            }
        }
        // the numbers of the protocols that exist, written out: a change of a constant must not change them unseen
        let r = rules(3);
        assert_eq!(
            (r.min_stake, r.min_self_stake, r.min_delegation),
            (10_000, 5_000, 1_000)
        );
        assert_eq!(
            (r.gas_per_unit, r.block_reward, r.min_fee),
            (1_000_000, 1_000, 0)
        );
        assert_eq!((r.fuel_call, r.fuel_call_indirect), (3, 6));
        assert_eq!((r.gas_call_code_byte, r.gas_storage_read), (16, 2_000));
        let r = rules(5);
        assert_eq!(r.reward_per_ms * 1000, 30 * r.coin);
        assert_eq!(r.gas_fee(1_000_000), r.coin); // as before: a coin for a million
        assert_eq!(
            (r.gas_fee(0), r.gas_fee(99_999), r.gas_fee(100_001)),
            (100_000, 100_000, 100_001)
        );
    }

    #[test]
    fn waits_for_people() {
        let (old, new) = (rules(3), rules(5));
        assert_eq!(
            (old.unbonding(), new.unbonding()),
            ("20 blocks".into(), "7 days".into())
        );
        assert_eq!(
            (old.commission_wait(), new.commission_wait()),
            ("20 blocks".into(), "24 hours".into())
        );
        assert_eq!(old.when(77), "#77");
        for (at, date) in [
            (0, "1970-01-01 00:00 UTC"),
            (951_782_400_000, "2000-02-29 00:00 UTC"),
            (951_868_800_000, "2000-03-01 00:00 UTC"),
            (1_798_195_620_000, "2026-12-25 10:47 UTC"),
            (1_798_761_599_999, "2026-12-31 23:59 UTC"),
            (4_107_542_400_000, "2100-03-01 00:00 UTC"),
        ] {
            assert_eq!(new.when(at), date);
        }
    }

    #[test]
    fn coins_are_written_and_read_exactly() {
        let r = rules(5);
        for (u, s) in [
            (0, "0"),
            (1, "0.000001"),
            (100_000, "0.1"),
            (1_000_000, "1"),
            (1_500_000, "1.5"),
            (20_000_000_010, "20000.00001"),
            (u64::MAX, "18446744073709.551615"),
        ] {
            assert_eq!(r.show(u), s);
            assert_eq!(r.parse(s), Ok(u));
        }
        assert_eq!(r.parse("1.50"), Ok(1_500_000));
        assert_eq!(r.parse("007"), Ok(7_000_000));
        for bad in [
            "",
            ".",
            "1.",
            ".5",
            "-1",
            "+1",
            "1,5",
            "1e3",
            " 1",
            "1 ",
            "1.0000001",
            "0x1",
            "1.2.3",
            "١",
            "18446744073709.551616",
            "18446744073710",
            "99999999999999999999999",
        ] {
            assert!(r.parse(bad).is_err(), "{bad:?}");
        }
        let old = rules(3);
        assert_eq!(old.show(1_500), "1500");
        assert_eq!(old.parse("1500"), Ok(1_500));
        assert!(old.parse("1.5").is_err() && old.parse("1.0").is_err());
    }
}
