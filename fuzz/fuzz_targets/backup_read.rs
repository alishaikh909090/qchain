//! Untrusted bytes as a backup file (`qchain db check-backup`, `db restore`).
//! Properties: never panics or allocates much more than it is given; a file that is accepted has linked blocks 1, 2, … and,
//! written again from what was read (`again`), gives the same bytes.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::backup::{Reader, Writer};

/// Read `data` to its end and write the same again.
fn again(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut r = Reader::new(data)?;
    let mut w = Writer::new(vec![], &r.head).unwrap();
    while let Some(b) = r.next()? {
        w.block(&b).unwrap();
    }
    let x = w.finish().unwrap().0;
    // the name of the program that made it is free text: what is no UTF-8 is read as U+FFFD
    if !r.head.made_by.contains('\u{fffd}') {
        assert!(x == data, "an accepted backup is written differently");
    }
    Ok(x)
}

fuzz_target!(|data: &[u8]| {
    let _ = again(data);
    // a digest over the changed bytes, so that more than the digest check is reached
    if data.len() > 32 {
        use sha3::Digest;
        let n = data.len() - 32;
        let mut v = data.to_vec();
        v[n..].copy_from_slice(&sha3::Sha3_256::digest(&data[..n]));
        let _ = again(&v);
    }
});
