//! Bitcoin SPV proof checking on attacker-supplied transaction, merkle proof and headers.
//! Properties: never panics; a merkle block that parses serializes back to the same bytes.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::spv::{self, Header, MerkleBlock, Network};

fn take<'a>(d: &mut &'a [u8]) -> &'a [u8] {
    if d.len() < 2 {
        let r = *d;
        *d = &[];
        return r;
    }
    let n = (u16::from_le_bytes([d[0], d[1]]) as usize).min(d.len() - 2);
    let r = &d[2..2 + n];
    *d = &d[2 + n..];
    r
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let (ctl, mut d) = (data[0], &data[1..]);
    let tx = take(&mut d);
    let mb = take(&mut d);
    let headers: Vec<Header> = d.chunks_exact(80).filter_map(Header::from_bytes).collect();
    let net = [Network::Mainnet, Network::Testnet, Network::Signet, Network::Regtest][(ctl & 3) as usize];
    let _ = spv::txid(tx);
    let _ = spv::strip_witness(tx);
    if let Ok(m) = MerkleBlock::parse(mb) {
        assert_eq!(m.serialize(), mb, "merkle block re-serializes differently");
        let _ = m.extract();
    }
    for h in &headers {
        let _ = h.check_pow(net);
    }
    let _ = spv::verify(tx, mb, &headers, net, (ctl >> 2) as usize % 8, 0.0);
    // the text form used by --headers
    let _ = spv::parse_headers(&String::from_utf8_lossy(d));
});
