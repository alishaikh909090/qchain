//! Bitcoin transaction / OP_RETURN / checkpoint-file parsing on untrusted input. Never panics; a
//! parsed anchor payload round-trips.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::anchor;

fuzz_target!(|data: &[u8]| {
    let _ = anchor::op_returns(data);
    let _ = anchor::anchors_in_tx(data, 20261214);
    if let Some(a) = anchor::parse_payload(data) {
        assert_eq!(anchor::payload(a.chain_id, a.height, &a.hash), data);
    }
    let _ = anchor::parse_checkpoints(&String::from_utf8_lossy(data));
});
