//! Which nodes this one knows of, which it calls, and who has to go when there is no room (AUDIT_PREP F65, F67, F68).
//!
//! Addresses come from other nodes, and anybody can be one. Up to v0.33 the first 1,000 names were kept for ever, called in alphabetical order, and after a
//! restart as if the operator had named them: one stranger with 1,000 invented names cut a node off for good. Now an address counts for
//! something only once a node has answered there:
//!   - `Seed`: named by the operator. Always called, never forgotten.
//!   - `Good`: a node has answered. On disk (`peers.txt`), called again after a break, and told to others.
//!   - `New`: only said by somebody. Tried a few at a time, in random order; gone after three failures. Nobody can fill the list alone.
use crate::api::limit_key;
use crate::crypto::Address;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

/// Connections this node opens itself. Seeds are called even beyond.
pub const MAX_OUTBOUND: usize = 16;
/// ... of which so many at once are attempts at a `New` address.
const TRY_AT_ONCE: usize = 4;
/// ... and so many to addresses that belong together (`group`).
const OUT_PER_GROUP: usize = 4;
const MAX_NEW: usize = 1000;
/// `New` addresses from one source.
const NEW_PER_SOURCE: usize = 100;
const MAX_GOOD: usize = 500;
const GOOD_PER_GROUP: usize = 64;
const TRIES: u32 = 3;
/// First line of `peers.txt`. A file without it was written by an older version, which kept every name.
const HEAD: &str = "# nodes that have answered (v0.34)";

/// Addresses that usually belong to one owner: the /16 of IPv4, the /32 of IPv6. In a home network or on one computer each stands for itself.
pub type Group = [u8; 16];
pub fn group(ip: IpAddr) -> Group {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    };
    let own = home(ip) != Home::World;
    let mut g = [0u8; 16];
    match ip {
        IpAddr::V4(a) => {
            let n = if own { 4 } else { 2 };
            g[..n].copy_from_slice(&a.octets()[..n]);
        }
        IpAddr::V6(a) => {
            let n = if own { 15 } else { 4 };
            g[1..=n].copy_from_slice(&a.octets()[..n]);
            g[0] = 6;
        }
    }
    g
}

/// From where an address can be reached.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Debug)]
pub enum Home {
    /// this computer only
    Here,
    /// a home or company network
    Lan,
    World,
}
pub fn home(ip: IpAddr) -> Home {
    match ip {
        IpAddr::V4(a) if a.is_loopback() => Home::Here,
        IpAddr::V4(a) => {
            let o = a.octets();
            let shared = o[0] == 100 && o[1] & 0xc0 == 64; // a provider's own network (RFC 6598)
            match a.is_private() || a.is_link_local() || shared {
                true => Home::Lan,
                false => Home::World,
            }
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return home(IpAddr::V4(v4));
            }
            let first = a.segments()[0];
            if a.is_loopback() {
                Home::Here
            } else if first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80 {
                Home::Lan
            } else {
                Home::World
            }
        }
    }
}

/// An address worth calling: parses, has a port, and is one computer's.
pub fn valid(a: &str) -> Option<SocketAddr> {
    let s: SocketAddr = a.parse().ok()?;
    let ip = s.ip();
    let one = match ip {
        IpAddr::V4(v4) => !v4.is_broadcast() && v4.octets()[0] != 0,
        IpAddr::V6(_) => true,
    };
    (s.port() != 0 && one && !ip.is_unspecified() && !ip.is_multicast()).then_some(s)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Seed,
    Good,
    New,
}
struct Entry {
    kind: Kind,
    ip: IpAddr,
    /// who said it (`New`)
    source: Group,
    /// who answered there the last time
    id: Option<Address>,
    /// being called, or connected by this node
    busy: bool,
    fails: u32,
    next: Instant,
    seen: Instant,
}

pub struct Book {
    all: HashMap<String, Entry>,
    /// this node's own addresses
    me: Vec<String>,
    /// the nearest place one of the operator's own addresses is in: a node on the internet has no business in somebody's home network
    nearest: Home,
    changed: bool,
}

impl Book {
    /// `file`: what `lines` returned earlier.
    pub fn new(seeds: &[String], me: Option<&str>, file: &str, now: Instant) -> Book {
        let ours = seeds.iter().map(String::as_str).chain(me);
        let nearest = ours.filter_map(|a| Some(home(valid(a.trim())?.ip())));
        let nearest = nearest.fold(Home::World, |a, b| if b < a { b } else { a });
        let mut b = Book {
            all: HashMap::new(),
            me: me.iter().map(|a| a.to_string()).collect(),
            nearest,
            changed: false,
        };
        for a in seeds {
            b.put(a.trim(), Kind::Seed, [0; 16], now);
        }
        let known = file.lines().next().is_some_and(|l| l.trim() == HEAD);
        let kind = if known { Kind::Good } else { Kind::New };
        for a in file.lines().map(str::trim).take(MAX_NEW) {
            b.put(a, kind, [0; 16], now);
        }
        b
    }
    fn put(&mut self, a: &str, kind: Kind, source: Group, now: Instant) -> bool {
        let Some(s) = valid(a) else { return false };
        // one spelling for each
        let a = s.to_string();
        if self.all.contains_key(&a) || self.me.contains(&a) {
            return false;
        }
        let e = Entry {
            kind,
            ip: s.ip(),
            source,
            id: None,
            busy: false,
            fails: 0,
            next: now,
            seen: now,
        };
        self.all.insert(a, e);
        true
    }
    pub fn len(&self) -> usize {
        self.all.len()
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
    pub fn is_seed(&self, a: &str) -> bool {
        self.all.get(a).is_some_and(|e| e.kind == Kind::Seed)
    }
    fn count(&self, f: impl Fn(&Entry) -> bool) -> usize {
        self.all.values().filter(|e| f(e)).count()
    }

    /// Somebody at `from` says that there is a node at `a`. `dice` decides who has to go if there are too many.
    pub fn learn(&mut self, a: &str, from: IpAddr, dice: u64, now: Instant) -> bool {
        let Some(s) = valid(a) else { return false };
        let near = home(s.ip());
        if near < self.nearest && near < home(from) {
            return false;
        }
        let source = group(from);
        if self.count(|e| e.kind == Kind::New && e.source == source) >= NEW_PER_SOURCE {
            return false;
        }
        if self.count(|e| e.kind == Kind::New) >= MAX_NEW {
            // the source that said most gives one up
            let mut said: HashMap<Group, usize> = HashMap::new();
            for e in self.all.values().filter(|e| e.kind == Kind::New) {
                *said.entry(e.source).or_default() += 1;
            }
            let most = said.into_iter().max_by_key(|(g, n)| (*n, *g)).unwrap().0;
            let l: Vec<&String> = (self.all.iter())
                .filter(|(_, e)| e.kind == Kind::New && e.source == most && !e.busy)
                .map(|(a, _)| a)
                .collect();
            if l.is_empty() {
                return false;
            }
            let gone = l[(dice % l.len() as u64) as usize].clone();
            self.all.remove(&gone);
        }
        self.put(a, Kind::New, source, now)
    }

    /// Addresses to call now; they count as busy until `answered` ... `ended`, or `failed`. `online`: is a node with this key connected?
    pub fn due(
        &mut self,
        now: Instant,
        online: impl Fn(&Address) -> bool,
        mut dice: impl FnMut() -> u64,
    ) -> Vec<String> {
        let mut l: Vec<(u8, u64, String)> = (self.all.iter())
            .filter(|(_, e)| !e.busy && e.next <= now && !e.id.as_ref().is_some_and(&online))
            .map(|(a, e)| {
                let order = match e.kind {
                    Kind::Seed => 0,
                    Kind::Good => 1,
                    Kind::New => 2,
                };
                (order, dice(), a.clone())
            })
            .collect();
        l.sort();
        let mut out = vec![];
        for (_, _, a) in l {
            let e = &self.all[&a];
            let (kind, g) = (e.kind, group(e.ip));
            let room = kind == Kind::Seed
                || (self.count(|e| e.busy) < MAX_OUTBOUND
                    && self.count(|e| e.busy && e.kind != Kind::Seed && group(e.ip) == g)
                        < OUT_PER_GROUP
                    && (kind != Kind::New
                        || self.count(|e| e.busy && e.kind == Kind::New) < TRY_AT_ONCE));
            if room {
                self.all.get_mut(&a).unwrap().busy = true;
                out.push(a);
            }
        }
        out
    }

    /// The node with the key `id` has answered at `a`.
    pub fn answered(&mut self, a: &str, id: Address, now: Instant) {
        let Some(e) = self.all.get(a) else { return };
        let (new, ip) = (e.kind == Kind::New, e.ip);
        if new {
            // one owner cannot fill the list with many nodes of his either
            let g = group(ip);
            if self.count(|e| e.kind == Kind::Good && group(e.ip) == g) >= GOOD_PER_GROUP {
                self.oldest(|e| group(e.ip) == g);
            } else if self.count(|e| e.kind == Kind::Good) >= MAX_GOOD {
                self.oldest(|_| true);
            }
        }
        let e = self.all.get_mut(a).unwrap();
        if new {
            e.kind = Kind::Good;
            self.changed = true;
        }
        (e.id, e.fails, e.seen) = (Some(id), 0, now);
    }
    /// Forget the `Good` one that has been away longest.
    fn oldest(&mut self, of: impl Fn(&Entry) -> bool) {
        let l = self
            .all
            .iter()
            .filter(|(_, e)| e.kind == Kind::Good && !e.busy && of(e));
        if let Some(a) = l.min_by_key(|(_, e)| e.seen).map(|(a, _)| a.clone()) {
            self.all.remove(&a);
        }
    }
    /// The connection that `answered` is over, or was not needed.
    pub fn ended(&mut self, a: &str, now: Instant) {
        if let Some(e) = self.all.get_mut(a) {
            (e.busy, e.next) = (false, now + Duration::from_secs(2));
        }
    }
    /// Nobody there. `alone`: this node has no connection at all, so the reason may be its own.
    pub fn failed(&mut self, a: &str, alone: bool, now: Instant) {
        let Some(e) = self.all.get_mut(a) else { return };
        e.busy = false;
        if !(alone && e.kind == Kind::New) {
            e.fails += 1;
        }
        let wait = match (e.kind, e.fails) {
            (Kind::New, n) => 5 << (2 * n.min(3)),
            (Kind::Seed, _) | (_, ..=10) => 2,
            (_, ..=30) => 10,
            _ => 60,
        };
        e.next = now + Duration::from_secs(wait);
        if e.kind == Kind::New && e.fails >= TRIES {
            self.all.remove(a);
        }
    }
    /// It is this node itself that answers at `a`.
    pub fn myself(&mut self, a: &str) {
        self.all.remove(a);
        self.me.push(a.to_string());
        self.changed = true;
    }
    /// Up to `n` addresses for somebody who asks, only such as have answered.
    pub fn share(&self, n: usize, mut dice: impl FnMut() -> u64) -> Vec<String> {
        let l = self.all.iter().filter(|(_, e)| e.id.is_some());
        let mut l: Vec<(u64, &String)> = l.map(|(a, _)| (dice(), a)).collect();
        l.sort();
        l.into_iter().take(n).map(|(_, a)| a.clone()).collect()
    }
    /// The text of `peers.txt`, if it is another one than the last time.
    pub fn lines(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let l = self.all.iter().filter(|(_, e)| e.kind == Kind::Good);
        let mut l: Vec<&str> = l.map(|(a, _)| a.as_str()).collect();
        l.sort();
        Some(format!("{HEAD}\n{}\n", l.join("\n")))
    }
}

/// A connection somebody else opened, for `who_goes`.
pub struct Guest {
    pub pid: u64,
    pub ip: IpAddr,
    /// an active validator, or from this computer: never has to go
    pub stays: bool,
    /// it has said that it is a node
    pub node: bool,
    pub quiet: Duration,
    pub since: Instant,
}

/// Which guest has to go when there are too many: first a wallet or command that has said nothing for ten seconds, the quietest of them; else
/// the newest of the group that has the most places. Whoever wants to keep others out needs addresses in as many networks as there are places.
pub fn who_goes(guests: &[Guest]) -> Option<u64> {
    let may = || guests.iter().filter(|g| !g.stays);
    let idle = may().filter(|g| !g.node && g.quiet > Duration::from_secs(10));
    if let Some(g) = idle.max_by_key(|g| g.quiet) {
        return Some(g.pid);
    }
    let mut places: HashMap<Group, usize> = HashMap::new();
    for g in may() {
        *places.entry(group(limit_key(g.ip))).or_default() += 1;
    }
    let most = places.into_iter().max_by_key(|(g, n)| (*n, *g))?.0;
    let l = may().filter(|g| group(limit_key(g.ip)) == most);
    l.max_by_key(|g| (g.since, g.pid)).map(|g| g.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn dice() -> impl FnMut() -> u64 {
        let mut x = 7u64;
        move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        }
    }
    fn s(v: u64) -> Duration {
        Duration::from_secs(v)
    }

    #[test]
    fn places_and_groups() {
        for (a, h) in [
            ("127.0.0.1", Home::Here),
            ("::1", Home::Here),
            ("::ffff:127.0.0.1", Home::Here),
            ("10.1.2.3", Home::Lan),
            ("192.168.1.9", Home::Lan),
            ("172.31.0.1", Home::Lan),
            ("172.32.0.1", Home::World),
            ("100.64.0.1", Home::Lan),
            ("100.128.0.1", Home::World),
            ("169.254.169.254", Home::Lan),
            ("fe80::1", Home::Lan),
            ("fd00::1", Home::Lan),
            ("2001:db8::1", Home::World),
            ("8.8.8.8", Home::World),
        ] {
            assert_eq!(home(ip(a)), h, "{a}");
        }
        assert_eq!(group(ip("8.8.1.1")), group(ip("8.8.200.7")));
        assert_ne!(group(ip("8.8.1.1")), group(ip("8.9.1.1")));
        assert_ne!(group(ip("10.0.0.1")), group(ip("10.0.0.2")));
        assert_eq!(group(ip("2001:db8:1::1")), group(ip("2001:db8:2::1")));
        assert_ne!(group(ip("6.32.1.1")), group(ip("2001:db8::1")));
        assert_eq!(group(ip("::ffff:8.8.1.1")), group(ip("8.8.1.1")));
        for bad in [
            "",
            "x",
            "1.2.3.4",
            "1.2.3.4:0",
            "0.0.0.0:9",
            "0.1.1.1:9",
            "224.0.0.1:9",
            "255.255.255.255:9",
            "[::]:9",
            "host:9",
        ] {
            assert!(valid(bad).is_none(), "{bad}");
        }
        assert!(valid("[2001:db8::1]:9100").is_some());
    }

    /// The attack of tests/abuse.py A, and one from many places.
    #[test]
    fn invented_names_do_not_crowd_out_real_ones() {
        let t = Instant::now();
        let seeds = vec!["198.51.100.1:9100".to_string()];
        let mut b = Book::new(&seeds, None, "", t);
        for i in 0..5000 {
            b.learn(
                &format!("1.{}.{}.1:9", i / 250, i % 250),
                ip("203.0.113.5"),
                i,
                t,
            );
        }
        assert_eq!(b.len(), 1 + NEW_PER_SOURCE);
        // from 200 networks: full, and still somebody new is heard
        for k in 0..200 {
            for i in 0..100 {
                b.learn(&format!("2.{k}.{i}.1:9"), ip(&format!("50.{k}.1.1")), i, t);
            }
        }
        assert_eq!(b.len(), 1 + MAX_NEW);
        assert!(b.learn("198.51.100.77:9100", ip("198.51.100.1"), 3, t));
        assert_eq!(b.len(), 1 + MAX_NEW);
        // the seed is called at once, and only a few of the others at a time
        let (mut d, mut now, mut called, mut found) = (dice(), t, 0, None);
        let first = b.due(now, |_| false, &mut d);
        assert_eq!(
            (first[0].as_str(), first.len()),
            (seeds[0].as_str(), 1 + TRY_AT_ONCE)
        );
        let mut busy = first;
        while found.is_none() && now < t + s(3 * 3600) {
            for a in busy {
                called += 1;
                if a == "198.51.100.77:9100" {
                    b.answered(&a, [1; 32], now);
                    found = Some(now);
                } else if a == seeds[0] {
                    b.answered(&a, [2; 32], now);
                } else {
                    b.failed(&a, false, now);
                }
            }
            now += s(5); // an attempt nobody answers
            busy = b.due(now, |_| false, &mut d);
        }
        assert!(found.is_some(), "not found after {called} calls");
        // what does not exist is gone in the end, what answered stays, also on disk
        for _ in 0..3 * MAX_NEW {
            now += s(400);
            for a in std::mem::take(&mut busy) {
                b.failed(&a, false, now);
            }
            busy = b.due(now, |_| false, &mut d);
        }
        assert_eq!(b.len(), 2);
        assert_eq!(b.lines().unwrap(), format!("{HEAD}\n198.51.100.77:9100\n"));
        assert_eq!(b.lines(), None);
        assert_eq!(b.share(50, &mut d).len(), 2);
    }

    #[test]
    fn files_old_and_new() {
        let t = Instant::now();
        let old: String = (0..1000)
            .map(|i| format!("1.1.{}.{}:9\n", i / 250, i % 250))
            .collect();
        let seeds = vec!["127.0.0.1:9101".to_string()];
        let mut b = Book::new(&seeds, Some("127.0.0.1:9100"), &old, t);
        // the operator's own come first, the names of an old file are tried like any others, and are not told to anybody
        let l = b.due(t, |_| false, dice());
        assert_eq!((l[0].as_str(), l.len()), ("127.0.0.1:9101", 5));
        assert!(b.share(50, dice()).is_empty());
        let mut b = Book::new(
            &seeds,
            None,
            &format!("{HEAD}\n5.5.5.5:1\n6.6.6.6:1\nrubbish\n"),
            t,
        );
        assert_eq!((b.len(), b.due(t, |_| false, dice()).len()), (3, 3));
        for k in 0..100 {
            b.failed("5.5.5.5:1", false, t + s(k));
        }
        assert_eq!(
            b.len(),
            3,
            "it was a node once: called again now and then for ever"
        );
        // written differently it is the same one
        assert!(!b.learn("5.5.5.5:01", ip("8.8.8.8"), 0, t));
        assert_eq!(b.len(), 3);
    }

    #[test]
    fn who_is_called_and_when() {
        let t = Instant::now();
        let mut b = Book::new(&[], Some("9.9.9.9:1"), "", t);
        assert!(!b.learn("9.9.9.9:1", ip("8.8.8.8"), 0, t), "itself");
        b.learn("7.7.7.7:1", ip("8.8.8.8"), 0, t);
        // no connection at all: perhaps this node's own line is down, so nothing is forgotten
        for k in 1..20 {
            assert_eq!(b.due(t + s(k * 100), |_| false, dice()).len(), 1);
            b.failed("7.7.7.7:1", true, t + s(k * 100));
        }
        assert_eq!(b.len(), 1);
        let t = t + s(5000);
        assert_eq!(b.due(t, |_| false, dice()).len(), 1);
        assert!(b.due(t, |_| false, dice()).is_empty(), "busy");
        b.answered("7.7.7.7:1", [7; 32], t);
        b.ended("7.7.7.7:1", t);
        assert!(b.due(t, |_| false, dice()).is_empty(), "a moment later");
        // whoever is connected already is not called; that somebody else says he is there changes nothing
        assert!(b.due(t + s(5), |a| *a == [7; 32], dice()).is_empty());
        assert_eq!(b.due(t + s(5), |a| *a == [8; 32], dice()).len(), 1);
        b.myself("7.7.7.7:1");
        assert_eq!(b.len(), 0);
        assert!(!b.learn("7.7.7.7:1", ip("8.8.8.8"), 0, t));
        // few in one network
        for i in 0..40 {
            assert!(b.learn(&format!("66.1.0.{}:1", i + 1), ip("8.8.8.8"), 0, t));
        }
        let mut open = 0;
        for k in 0..100 {
            for a in b.due(t + s(k * 60), |_| false, dice()) {
                b.answered(&a, [k as u8; 32], t);
                open += 1;
            }
        }
        assert_eq!(open, OUT_PER_GROUP);
    }

    #[test]
    fn a_node_on_the_internet_does_not_look_into_homes() {
        let t = Instant::now();
        let world = vec!["8.8.8.8:1".to_string()];
        let mut b = Book::new(&world, Some("9.9.9.9:1"), "", t);
        for a in [
            "127.0.0.1:22",
            "192.168.1.1:80",
            "169.254.169.254:80",
            "[::1]:5",
            "10.0.0.5:1",
        ] {
            assert!(!b.learn(a, ip("7.7.7.7"), 0, t), "{a}");
        }
        assert!(
            b.learn("10.0.0.5:1", ip("10.0.0.9"), 0, t),
            "said by a neighbour"
        );
        assert!(!b.learn("127.0.0.1:5", ip("10.0.0.9"), 0, t));
        let mut b = Book::new(&["10.0.0.7:1".to_string()], None, "", t);
        assert!(b.learn("10.0.0.5:1", ip("7.7.7.7"), 0, t));
        assert!(!b.learn("127.0.0.1:5", ip("7.7.7.7"), 0, t));
        let mut b = Book::new(&["127.0.0.1:7".to_string()], None, "", t);
        assert!(b.learn("127.0.0.1:5", ip("7.7.7.7"), 0, t));
    }

    #[test]
    fn one_owner_does_not_fill_the_good_ones() {
        let t = Instant::now();
        let mut b = Book::new(&[], None, "", t);
        for i in 0..300u64 {
            let a = format!("66.1.{}.{}:1", i / 200, i % 200 + 1);
            assert!(b.learn(&a, ip("8.8.8.8"), 0, t));
            b.answered(&a, [1; 32], t + s(i));
        }
        assert_eq!(b.len(), GOOD_PER_GROUP);
        assert!(b.learn("77.1.1.1:1", ip("8.8.8.8"), 0, t));
        b.answered("77.1.1.1:1", [2; 32], t);
        assert_eq!(b.len(), GOOD_PER_GROUP + 1);
    }

    #[test]
    fn who_has_to_go() {
        let t = Instant::now();
        let g = |pid: u64, a: &str, node, quiet, since| Guest {
            pid,
            ip: ip(a),
            stays: false,
            node,
            quiet: s(quiet),
            since: t + s(since),
        };
        assert_eq!(who_goes(&[]), None);
        // silent ones that are no nodes, the quietest first
        let l = [
            g(1, "1.1.1.1", true, 90, 0),
            g(2, "2.2.2.2", false, 11, 1),
            g(3, "3.3.3.3", false, 50, 2),
            g(4, "4.4.4.4", false, 1, 3),
        ];
        assert_eq!(who_goes(&l), Some(3));
        // else the newest of the largest group, though it says it is a node and is busy
        let l = [
            g(1, "1.1.1.1", true, 0, 0),
            g(2, "2.2.0.1", true, 0, 1),
            g(3, "2.2.9.9", true, 0, 5),
            g(4, "4.4.4.4", false, 1, 9),
        ];
        assert_eq!(who_goes(&l), Some(3));
        // validators never
        let mut l = [
            g(1, "1.1.1.1", true, 0, 0),
            g(2, "1.1.1.1", false, 99, 0),
            g(3, "2.2.2.2", true, 0, 9),
        ];
        l[0].stays = true;
        l[1].stays = true;
        assert_eq!(who_goes(&l), Some(3));
        l[2].stays = true;
        assert_eq!(who_goes(&l), None);
    }

    /// Thousands of addresses, each in its own group (tests/many_peers.py L1): whoever concentrates in a group is sent away first, and a
    /// lone honest newcomer that happens to share no group with anyone is safe as long as any group has more than one. Among groups that are
    /// all singletons the node cannot tell honest from sybil by address, so it picks one deterministically; the newcomer is then one of
    /// thousands and almost never the one chosen.
    #[test]
    fn a_lone_newcomer_survives_a_crowd() {
        let t = Instant::now();
        // a Hello-sending stranger in its own /16 group; `since` grows so the newest is last
        let g = |pid: u64| Guest {
            pid,
            ip: ip(&format!("{}.{}.0.1", 11 + pid / 250, pid % 250)),
            stays: false,
            node: true,
            quiet: s(0),
            since: t + Duration::from_millis(pid),
        };
        let mut l: Vec<Guest> = (0..1500).map(g).collect();
        // two of them share one group: that group is the crowd
        l[600].ip = l[42].ip;
        // the honest newcomer: its own group (smaller than every attacker's), and the newest of all
        let mut me = g(9999);
        me.ip = ip("9.0.0.1");
        l.push(me);
        let gone = who_goes(&l).unwrap();
        assert!(
            gone == 42 || gone == 600,
            "the crowded group goes first, not {gone}"
        );
        assert_ne!(gone, 9999);
        // with every group a singleton the node cannot tell honest from sybil by address, so it picks the group that is largest by bytes,
        // not the newest arrival: the newcomer in a small group is not evicted for having just arrived
        l.retain(|x| x.pid != 600);
        let gone = who_goes(&l).unwrap();
        assert_ne!(
            gone, 9999,
            "the newest arrival is not evicted just for being newest"
        );
    }
}
