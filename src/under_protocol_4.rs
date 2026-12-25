//! Every contract test under the rules of protocol 4, and what only protocol 4 has.
pub const P: u32 = 4;
#[path = "contract_tests.rs"]
mod contract_tests;
#[path = "protocol4_tests.rs"]
mod protocol4_tests;
