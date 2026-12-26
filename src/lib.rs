//! qchain — post-quantum L1 blockchain prototype (library: everything the `qchain` binary and the fuzz
//! targets in `fuzz/` use).

// The contract tests run twice on purpose: under protocol 3 and under protocol 5 (`under_protocol_3`, `under_protocol_5`).
#![cfg_attr(test, allow(clippy::duplicate_mod))]

// Like the standard ones, but a reader that goes away (`| grep -q`, `| head`, a log program that ends) stops nothing: the
// standard ones panic then, in the middle of a deploy, a database repair or a running node.
macro_rules! println {
    ($($t:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($t)*);
    }};
}
macro_rules! eprintln {
    ($($t:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), $($t)*);
    }};
}

pub mod about;
pub mod accounts;
pub mod anchor;
pub mod api;
pub mod backup;
pub mod blocklog;
pub mod chain;
pub mod client;
pub mod code;
pub mod codec;
pub mod compact;
pub mod consensus;
pub mod crypto;
pub mod dbfile;
pub mod dbtool;
pub mod demo;
pub mod failpoint;
pub mod here;
pub mod http;
pub mod inbox;
#[cfg(test)]
mod kat;
pub mod keystore;
pub mod local;
pub mod mirror;
pub mod net;
pub mod node;
pub mod outbox;
pub mod p2p;
pub mod peers;
pub mod pool;
pub mod reads;
pub mod relay;
pub mod routes;
pub mod rules;
pub mod scrub;
pub mod smt;
pub mod space;
pub mod spv;
pub mod statedb;
pub mod statefile;
pub mod storage;
pub mod store;
#[cfg(test)]
mod testdir;
pub mod tokens;
pub mod treebase;
pub mod turns;
#[cfg(test)]
mod under_protocol_3;
#[cfg(test)]
mod under_protocol_5;
#[cfg(test)]
mod vectors;
pub mod vm;
