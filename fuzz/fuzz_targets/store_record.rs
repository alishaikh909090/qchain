//! Untrusted bytes as a block-log record (v0.21 segments on disk can be damaged or tampered with).
//! Properties: never panics or over-allocates; a record that is accepted is exactly its own
//! encoding (`store::record` of the decoded block gives the same bytes), so a flipped byte can never
//! yield a different block.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::store::{parse_record, record};

fuzz_target!(|data: &[u8]| {
    if let Ok((b, n)) = parse_record(data) {
        let n = n as usize;
        assert!(n <= data.len());
        assert_eq!(record(&b), data[..n], "accepted record is not its block's own encoding");
    }
});
