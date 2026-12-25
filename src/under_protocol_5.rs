//! Every contract test under the rules of protocol 5, and what only protocol 5 has.
pub const P: u32 = 5;
#[path = "contract_tests.rs"]
mod contract_tests;
#[path = "protocol5_tests.rs"]
mod protocol5_tests;
