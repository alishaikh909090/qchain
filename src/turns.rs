//! Whose turn it is, under protocol 5 (docs/PROTOCOL_SPEC.md §17.8).
//!
//! Up to protocol 3 the hash of the last block chooses the next leader (`chain::pick_proposer`). Whoever makes that block chooses its hash: another
//! millisecond in the header is another hash, and a million of them take a second. So a leader could make itself the next one, again and again, whatever
//! its stake (AUDIT_PREP F62). Here nothing in a block has an influence: every validator collects its stake as credit with each block, the one with the most
//! credit is the leader and pays the stake of all for it. In the long run each one leads as often as its share of the stake says, and in the short run too.
//! It is Tendermint's proposer priority. The price: the order is known in advance to everybody.

use crate::crypto::Address;
use std::collections::BTreeMap;

/// The credit of each active validator, in address order.
pub type Turns = Vec<(Address, i128)>;

/// The credits after one more block, and the leader of its round 0. `active`: the active set before the block, in address order; `had`: the credits
/// after the block before (at the start none).
pub fn next(active: &[(Address, u64)], had: &Turns) -> (Turns, Address) {
    if active.is_empty() {
        return (vec![], [0; 32]);
    }
    let had: BTreeMap<Address, i128> = had.iter().copied().collect();
    let total: i128 = active.iter().map(|(_, s)| *s as i128).sum();
    let n = active.len() as i128;
    // Who comes in starts below everybody who was there, so that leaving and coming back never pays.
    let newcomer = -(total + total / 8);
    let mut now: Turns = (active.iter())
        .map(|(a, _)| (*a, had.get(a).copied().unwrap_or(newcomer)))
        .collect();
    // Credit gathered while the stakes were larger must not decide for ever.
    let most = now.iter().map(|x| x.1).max().unwrap();
    let least = now.iter().map(|x| x.1).min().unwrap();
    let ratio = (most - least + 2 * total - 1) / (2 * total);
    if ratio > 1 {
        now.iter_mut().for_each(|x| x.1 /= ratio);
    }
    let middle = now.iter().map(|x| x.1).sum::<i128>().div_euclid(n);
    for (x, (_, stake)) in now.iter_mut().zip(active) {
        x.1 += *stake as i128 - middle;
    }
    // the most credit; of several the lowest address
    let mut lead = 0;
    for i in 1..now.len() {
        if now[i].1 > now[lead].1 {
            lead = i;
        }
    }
    now[lead].1 -= total;
    let leader = now[lead].0;
    (now, leader)
}

/// Leader of `round` when `first` leads round 0: the next ones in address order, so that n rounds in a row have n leaders.
pub fn after(active: &[(Address, u64)], first: &Address, round: u32) -> Address {
    match active.iter().position(|(a, _)| a == first) {
        Some(i) => active[(i + round as usize % active.len()) % active.len()].0,
        None => [0; 32],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(stakes: &[u64]) -> Vec<(Address, u64)> {
        (stakes.iter().enumerate())
            .map(|(i, s)| ([i as u8 + 1; 32], *s))
            .collect()
    }
    fn run(active: &[(Address, u64)], turns: &mut Turns, blocks: usize) -> Vec<Address> {
        (0..blocks)
            .map(|_| {
                let (t, l) = next(active, turns);
                *turns = t;
                l
            })
            .collect()
    }

    /// Each leads as often as its stake says, at any moment to within about a turn or two, not only on average.
    #[test]
    fn as_often_as_the_stake_says() {
        for stakes in [
            vec![100, 100, 100, 700],
            vec![1, 1, 1, 1],
            vec![10_000_000_000; 100],
            vec![5, 3, 2],
            vec![1 << 60, 1 << 58, 10_000],
        ] {
            let v = set(&stakes);
            let total: u128 = stakes.iter().map(|s| *s as u128).sum();
            let mut t = vec![];
            let mut led = vec![0u128; v.len()];
            for block in 1..=4000u128 {
                let l = run(&v, &mut t, 1)[0];
                led[v.iter().position(|(a, _)| *a == l).unwrap()] += 1;
                for (n, s) in led.iter().zip(&stakes) {
                    let due = block as f64 * *s as f64 / total as f64;
                    assert!(
                        (*n as f64 - due).abs() < 2.0,
                        "{stakes:?} block {block}: {led:?}"
                    );
                }
                let sum: i128 = t.iter().map(|x| x.1).sum();
                assert!(
                    sum.unsigned_abs() < 2 * v.len() as u128,
                    "credits drift: {sum}"
                );
            }
        }
    }

    /// Leaving and coming back, or moving the stake up and down, brings no more turns.
    #[test]
    fn no_turns_for_coming_and_going() {
        let all = set(&[100, 100, 100, 100]);
        let without: Vec<_> = all[1..].to_vec();
        let (mut t, mut led, mut there) = (vec![], 0, 0);
        for i in 0..4000 {
            // away for one block in every five
            let active = if i % 5 == 4 { &without } else { &all };
            there += (active.len() == 4) as usize;
            led += (run(active, &mut t, 1)[0] == all[0].0) as usize;
        }
        assert!(led <= there / 4, "{led} of {there}");
        // whatever stake it takes for each block (up to 100), it never leads more often than with all of it
        let mut rng = 7u64;
        let (mut t, mut led) = (vec![], 0);
        for _ in 0..4000 {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let try_all =
                (50..=100u64).find(|s| next(&set(&[*s, 100, 100, 100]), &t).1 == all[0].0);
            let s = try_all.unwrap_or(50 + (rng >> 33) % 51);
            led += (run(&set(&[s, 100, 100, 100]), &mut t, 1)[0] == all[0].0) as usize;
        }
        assert!(led <= 1001, "{led}");
    }

    /// Nor does leaving right after each turn, when there is most debt to leave behind.
    #[test]
    fn debt_is_not_left_behind() {
        let all = set(&[100, 100, 100, 100]);
        let (mut t, mut led, mut there, mut away) = (vec![], 0, 0, false);
        for _ in 0..4000 {
            let active = if away { &all[1..] } else { &all[..] };
            there += !away as usize;
            let mine = run(active, &mut t, 1)[0] == all[0].0;
            led += mine as usize;
            away = mine;
        }
        assert!(led <= there / 4, "{led} of {there}");
    }

    /// The steps of §17.8 with numbers done by hand.
    #[test]
    fn by_hand() {
        let c = |credits: &[i128]| -> Turns {
            (credits.iter().enumerate())
                .map(|(i, x)| ([i as u8 + 1; 32], *x))
                .collect()
        };
        // the third is new: -450, so the middle is -150; a tie goes to the lowest address, which pays 400
        let (t, l) = next(&set(&[100, 100, 200]), &c(&[0, 0]));
        assert_eq!((t, l[0]), (c(&[-150, 250, -100]), 1));
        // 1700 apart with a total of 200: everything is divided by 5; the one who has left is forgotten
        let (t, l) = next(&set(&[100, 100]), &c(&[1700, 0, 99]));
        assert_eq!((t, l[0]), (c(&[70, -70]), 1));
        // -7 / 2 is -3 (towards zero), the middle of -3 and 0 is -2 (downwards)
        let (t, l) = next(&set(&[1, 1]), &c(&[-7, 0]));
        assert_eq!((t, l[0]), (c(&[0, 1]), 2));
    }

    #[test]
    fn rounds_go_round() {
        let v = set(&[1, 2, 3]);
        let who: Vec<_> = (0..5).map(|r| after(&v, &v[1].0, r)[0]).collect();
        assert_eq!(who, [2, 3, 1, 2, 3]);
        assert_eq!(after(&v, &[9; 32], 0), [0; 32]);
        assert_eq!(after(&[], &[9; 32], 3), [0; 32]);
        assert_eq!(next(&[], &vec![]), (vec![], [0; 32]));
    }
}
