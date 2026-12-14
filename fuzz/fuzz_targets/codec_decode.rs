//! Untrusted bytes -> every type qchain decodes from the network, disk or HTTP.
//! Properties: never panics or over-allocates; anything that decodes re-encodes to the SAME bytes
//! (canonical encoding: one value, one byte string), or for map-bearing types re-decodes stably.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::chain::{Block, Evidence, Genesis, Header, State, Tx, TxBody, Vote};
use qchain::codec::{from_slice, to_vec};
use qchain::p2p::Msg;
use serde::{Serialize, de::DeserializeOwned};

fn canonical<T: Serialize + DeserializeOwned>(d: &[u8]) {
    if let Ok(v) = from_slice::<T>(d) {
        assert_eq!(to_vec(&v).unwrap(), d, "decoded value re-encodes differently");
    }
}
fn stable<T: Serialize + DeserializeOwned>(d: &[u8]) {
    if let Ok(v) = from_slice::<T>(d) {
        let e = to_vec(&v).unwrap();
        let v2: T = from_slice(&e).expect("own encoding must decode");
        assert_eq!(to_vec(&v2).unwrap(), e);
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&sel, d)) = data.split_first() else { return };
    match sel % 9 {
        0 => canonical::<Msg>(d),
        1 => canonical::<Block>(d),
        2 => canonical::<Tx>(d),
        3 => canonical::<TxBody>(d),
        4 => canonical::<Header>(d),
        5 => canonical::<Vote>(d),
        6 => canonical::<Evidence>(d),
        7 => canonical::<Genesis>(d),
        _ => stable::<State>(d),
    }
});
