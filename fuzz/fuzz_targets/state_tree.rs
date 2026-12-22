//! Arbitrary batches of puts and deletes on the on-disk state tree (`statedb`, Phase 2), against the
//! in-memory tree the node uses (`smt::Smt`). Properties: after every batch, applied on top of the
//! unwritten ones before it, root and entry count are equal and every key reads back as the model says;
//! never panics. Keys come from few bytes, so prefixes of every length are shared.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::smt::Smt;
use qchain::statedb::{Bucket, Changes, INLINE, Layer, Ref, Source, StateErr, apply, get};
use std::collections::BTreeMap;

struct Empty;
impl Source for Empty {
    fn root(&self) -> Result<Option<Ref>, StateErr> {
        Ok(None)
    }
    fn node(&self, _: &([u8; 32], u16)) -> Result<Option<(Ref, Ref)>, StateErr> {
        Ok(None)
    }
    fn bucket(&self, _: &([u8; 32], u16)) -> Result<Option<Bucket>, StateErr> {
        Ok(None)
    }
    fn blob(&self, _: &[u8; 32]) -> Result<Option<Vec<u8>>, StateErr> {
        Ok(None)
    }
}

fuzz_target!(|data: &[u8]| {
    let (mut mem, mut model) = (Smt::default(), BTreeMap::new());
    let mut all = Changes::default();
    // 4 bytes per update: position in the key, byte there, last byte, operation
    for batch in data.chunks(4 * 12) {
        let mut ups = BTreeMap::new();
        for u in batch.chunks_exact(4) {
            let mut k = [0u8; 32];
            k[(u[0] % 32) as usize] = u[1];
            k[31] ^= u[2];
            ups.insert(k, (u[3] % 3 != 0).then(|| ([u[3]; 32], vec![u[3]; if u[3] & 64 == 0 { 1 } else { INLINE + 1 }])));
        }
        for (k, u) in &ups {
            match u {
                Some(e) => {
                    mem.insert(*k, e.0);
                    model.insert(*k, e.clone());
                }
                None => {
                    mem.remove(k);
                    model.remove(k);
                }
            }
        }
        let c = apply(&Layer { under: &Empty, changes: &all }, &ups).unwrap();
        assert_eq!((c.root(), c.len()), (mem.root(), mem.len() as u64));
        all.merge(c);
        let now = Layer { under: &Empty, changes: &all };
        for k in ups.keys().chain(model.keys()) {
            assert_eq!(get(&now, k).unwrap().as_ref(), model.get(k));
        }
    }
});
