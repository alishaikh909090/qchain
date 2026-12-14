// Known-answer tests for the BROWSER WALLET's cryptography (@noble/post-quantum ML-DSA-65 and
// @noble/hashes SHA3-256, the libraries bundled into src/wallet.js) against the same NIST ACVP vectors.
// Run from wallet-src/ after `npm install`:  node wallet_kat.mjs
import { readFileSync } from 'node:fs';
import { ml_dsa65 } from '@noble/post-quantum/ml-dsa.js';
import { sha3_256 } from '@noble/hashes/sha3.js';
import * as W from './core.mjs';

const v = JSON.parse(readFileSync(new URL('../tests/vectors/nist-acvp-subset.json', import.meta.url)));
const u = (s) => Uint8Array.from(Buffer.from(s, 'hex'));
const hx = (b) => Buffer.from(b).toString('hex');
let fail = 0;
const eq = (a, b, what) => { if (a !== b) { fail++; console.log('MISMATCH', what); } };

let n = 0;
for (const g of v.mldsa_keygen) for (const t of g.tests) {
  eq(hx(W.keysFromSeed(u(t.seed)).publicKey), t.pk.toLowerCase(), `keygen pk tc ${t.tcId}`);   // the wallet's own function
  eq(hx(ml_dsa65.keygen(u(t.seed)).secretKey), t.sk.toLowerCase(), `keygen sk tc ${t.tcId}`);
  n++;
}
console.log(`wallet ML-DSA-65 keyGen: ${n} NIST vectors checked`);
let det = 0, hed = 0;
for (const g of v.mldsa_siggen) for (const t of g.tests) {
  const opts = { context: u(t.context), extraEntropy: g.deterministic ? false : u(t.rnd) };
  eq(hx(ml_dsa65.sign(u(t.message), u(t.sk), opts)), t.signature.toLowerCase(), `sigGen tc ${t.tcId}`);
  g.deterministic ? det++ : hed++;
}
console.log(`wallet ML-DSA-65 sigGen: ${det} deterministic + ${hed} hedged NIST vectors checked`);
let ok = 0, bad = 0;
for (const g of v.mldsa_sigver) for (const t of g.tests) {
  const r = ml_dsa65.verify(u(t.signature), u(t.message), u(t.pk), { context: u(t.context) });
  eq(r, t.testPassed, `sigVer tc ${t.tcId} (${t.reason})`);
  r ? ok++ : bad++;
}
console.log(`wallet ML-DSA-65 sigVer: ${ok} accepted, ${bad} rejected`);
let s = 0;
for (const t of v.sha3_256[0].tests) if (t.len % 8 === 0) { eq(hx(sha3_256(u(t.msg))), t.md.toLowerCase(), `sha3 tc ${t.tcId}`); s++; }
let md = u(v.sha3_256[1].tests[0].msg);
for (const r of v.sha3_256[1].tests[0].resultsArray) { for (let i = 0; i < 1000; i++) md = sha3_256(md); eq(hx(md), r.md.toLowerCase(), 'sha3 MCT'); }
console.log(`wallet SHA3-256: ${s} byte-oriented vectors + Monte Carlo checked`);
console.log(fail === 0 ? 'WALLET KAT: ALL MATCH NIST' : `WALLET KAT: ${fail} MISMATCHES`);
process.exit(fail ? 1 : 0);
