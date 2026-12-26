//! The reader of HTTP requests (`src/http.rs`), which strangers talk to directly.
//! Properties: never panics; what comes after a request does not change how it is read (or a proxy in front and this server could see two
//! different requests); a body in chunks is the same whether it comes at once or a few bytes at a time.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::http::{Chunks, head};

/// Reads a body that arrives in pieces of the sizes in `cuts`.
fn read(b: &[u8], mut cuts: impl Iterator<Item = usize>) -> Result<Option<(Vec<u8>, usize)>, u16> {
    let (mut c, mut have) = (Chunks::default(), 0);
    loop {
        have = (have + cuts.next().unwrap_or(b.len()).max(1)).min(b.len());
        if c.read(&b[..have])? {
            return Ok(Some((c.body, c.at)));
        }
        if have == b.len() {
            return Ok(None);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(Some((h, n))) = head(data) {
        assert!(n <= data.len());
        assert_eq!(head(&data[..n]), Ok(Some((h, n))));
        assert!(!matches!(head(&data[..n - 1]), Ok(Some(_))));
    }
    let Some((&seed, body)) = data.split_first() else {
        return;
    };
    let whole = read(body, std::iter::empty());
    if let Ok(Some((b, at))) = &whole {
        assert!(*at <= body.len() && b.len() < *at);
    }
    let mut x = seed as usize;
    let cuts = std::iter::from_fn(|| {
        x = x.wrapping_mul(1103515245).wrapping_add(12345);
        Some(x >> 16 & 31)
    });
    assert_eq!(read(body, cuts), whole);
});
