//! qchain — post-quantum L1 blockchain prototype (library: everything the `qchain` binary and the fuzz
//! targets in `fuzz/` use).
#![allow(dead_code)]

pub mod anchor;
pub mod api;
pub mod chain;
pub mod client;
pub mod codec;
pub mod consensus;
#[cfg(test)]
mod contract_tests;
pub mod crypto;
pub mod demo;
#[cfg(test)]
mod kat;
pub mod keystore;
pub mod node;
pub mod p2p;
pub mod smt;
pub mod spv;
#[cfg(test)]
mod vectors;
pub mod vm;
