// qchain browser wallet core: ML-DSA-65 keys, bincode transaction encoding, encrypted vault.
import { ml_dsa65 } from '@noble/post-quantum/ml-dsa.js';
import { sha3_256 } from '@noble/hashes/sha3.js';
import { entropyToMnemonic, mnemonicToEntropy, validateMnemonic } from '@scure/bip39';
import { wordlist } from '@scure/bip39/wordlists/english.js';

const enc = new TextEncoder();
const CTX_TX = enc.encode('qchain/tx/v1');
const SCHEME = 1;

export const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
export const unhex = (s) => {
  s = s.trim().toLowerCase();
  if (!/^([0-9a-f]{2})*$/.test(s)) throw new Error('not hex');
  return Uint8Array.from(s.match(/../g) || [], (h) => parseInt(h, 16));
};

export function newSeed() { return crypto.getRandomValues(new Uint8Array(32)); }
export const seedToWords = (seed) => entropyToMnemonic(seed, wordlist);
export function wordsToSeed(words) {
  words = words.trim().toLowerCase().split(/\s+/).join(' ');
  if (!validateMnemonic(words, wordlist)) throw new Error('invalid recovery phrase (check spelling and word count)');
  const e = mnemonicToEntropy(words, wordlist);
  if (e.length !== 32) throw new Error('recovery phrase must be 24 words');
  return e;
}

export function keysFromSeed(seed) {
  const { publicKey, secretKey } = ml_dsa65.keygen(seed);
  const pre = new Uint8Array(1 + publicKey.length); pre[0] = SCHEME; pre.set(publicKey, 1);
  return { publicKey, secretKey, address: hex(sha3_256(pre)) };
}

// ---- bincode (fixint, little endian) writer, matching the Rust serializer ----
class W {
  constructor() { this.p = []; }
  u8(n) { this.p.push(Uint8Array.of(n)); return this; }
  u32(n) { const b = new Uint8Array(4); new DataView(b.buffer).setUint32(0, n, true); this.p.push(b); return this; }
  u64(n) { const b = new Uint8Array(8); new DataView(b.buffer).setBigUint64(0, BigInt(n), true); this.p.push(b); return this; }
  raw(b) { this.p.push(b); return this; }
  vec(b) { return this.u64(b.length).raw(b); }
  done() { let n = 0; for (const a of this.p) n += a.length; const o = new Uint8Array(n); let i = 0; for (const a of this.p) { o.set(a, i); i += a.length; } return o; }
}
/** An address as it is handed out: some letters are capitals, which ones follows from the address, so that a typing mistake is seen. */
export const withCheck = (a) => { const h = hex(sha3_256(enc.encode('qchain/address/' + a))); return a.replace(/[a-f]/g, (c, i) => parseInt(h[i], 16) > 7 ? c.toUpperCase() : c); };
/** What somebody typed, in small letters. A mix of small and capital letters must be the right one: else it is given back as it is. */
export const readAddress = (t) => { t = t.trim(); const a = t.toLowerCase(); return /^[0-9a-f]{64}$/.test(a) && t !== a && t !== t.toUpperCase() && t !== withCheck(a) ? t : a; };
const addr32 = (h) => { if (readAddress(h) === h.trim() && /[A-F]/.test(h)) throw new Error('an address has a typing mistake: its capitals do not fit'); const b = unhex(h); if (b.length !== 32) throw new Error('address must be 64 hex characters'); return b; };
const amt = (n) => { if (!Number.isSafeInteger(n) || n <= 0) throw new Error('amount must be a positive whole number'); return n; };
const amt0 = (n) => { if (!Number.isSafeInteger(n) || n < 0) throw new Error('amount must be a whole number'); return n; };
const bytes = (b) => b instanceof Uint8Array ? b : unhex(b || '');
const gasOf = (g) => { if (!Number.isSafeInteger(g) || g <= 0 || g > MAX_TX_GAS) throw new Error('gas must be 1 to ' + MAX_TX_GAS); return g; };

// ---- contracts (protocol 3) ----
export const MAX_TX_GAS = 20000000, GAS_PER_COIN = 1000000;
/** Smallest fee that buys `gas` (the chain refuses less). */
export const gasFee = (gas) => Math.ceil(gas / GAS_PER_COIN);
/** Address of the contract `deployer` (hex) creates with its transaction number `nonce`. */
/** SHA3-256, as hex, of hex. */
export const sha3 = (h) => hex(sha3_256(unhex(h)));
/** SHA3-256, as hex, of bytes (a whole file). */
export const sha3Bytes = (b) => hex(sha3_256(b));
export function contractAddress(deployer, nonce) {
  return hex(sha3_256(new W().raw(enc.encode('qchain/contract/v1')).raw(addr32(deployer)).u64(nonce).done()));
}
/** Contract input from argument lines, as the CLI's --arg: u64:N, addr:HEX, str:TEXT or hex:BYTES. */
export function encodeArgs(lines) {
  const w = new W();
  for (const raw of lines.map((l) => l.trim()).filter(Boolean)) {
    const i = raw.indexOf(':'), kind = raw.slice(0, i), v = raw.slice(i + 1);
    if (i < 0) throw new Error('argument "' + raw + '": use u64:N, addr:HEX, str:TEXT or hex:BYTES');
    if (kind === 'u64') { if (!/^[0-9]+$/.test(v) || BigInt(v) >= 2n ** 64n) throw new Error('bad number in "' + raw + '"'); w.u64(BigInt(v)); }
    else if (kind === 'addr') w.raw(addr32(v));
    else if (kind === 'str') w.raw(enc.encode(v));
    else if (kind === 'hex') w.raw(unhex(v.replace(/^0x/, '')));
    else throw new Error('argument "' + raw + '": use u64:N, addr:HEX, str:TEXT or hex:BYTES');
  }
  return w.done();
}

function writeKind(w, k) {
  switch (k.type) {
    case 'transfer': return w.u32(0).raw(addr32(k.to)).u64(amt(k.amount));
    case 'stake': return w.u32(1).u64(amt(k.amount));
    case 'unstake': return w.u32(2).u64(amt(k.amount));
    case 'unjail': return w.u32(3);
    case 'delegate': return w.u32(4).raw(addr32(k.validator)).u64(amt(k.amount));
    case 'undelegate': return w.u32(5).raw(addr32(k.validator)).u64(amt(k.amount));
    case 'commission': return w.u32(6).u64(k.bps);
    case 'claim': return w.u32(9).raw(addr32(k.validator));
    case 'deploy': w.u32(10).vec(bytes(k.code)).vec(bytes(k.input)).u64(gasOf(k.gas)); return k.admin ? w.u8(1).raw(addr32(k.admin)) : w.u8(0);
    case 'upgrade': return w.u32(12).raw(addr32(k.contract)).vec(bytes(k.code)).vec(bytes(k.input)).u64(gasOf(k.gas));
    case 'set_admin': w.u32(13).raw(addr32(k.contract)); return k.admin ? w.u8(1).raw(addr32(k.admin)) : w.u8(0);
    case 'call': return w.u32(11).raw(addr32(k.contract)).vec(enc.encode(k.method)).vec(bytes(k.input)).u64(amt0(k.amount || 0)).u64(gasOf(k.gas));
    default: throw new Error('unknown transaction type');
  }
}

/** Encoding of a transaction kind alone (for conformance checks). */
export function kindBytes(k) { const w = new W(); writeKind(w, k); return w.done(); }

/** Build + sign a transaction. Returns { hex, id }. First spend of an account must carry the public key. */
export function buildTx(seed, kind, { fee, nonce, chainId, includePk }) {
  const { publicKey, secretKey, address } = keysFromSeed(seed);
  const body = new W().u8(SCHEME).raw(unhex(address));
  writeKind(body, kind);
  body.u64(fee).u64(nonce).u32(chainId);
  const bodyBytes = body.done();
  const sig = ml_dsa65.sign(bodyBytes, secretKey, { context: CTX_TX });
  const tx = new W().raw(bodyBytes).vec(sig);
  if (includePk) tx.u8(1).vec(publicKey); else tx.u8(0);
  const bytes = tx.done();
  // id = SHA3("qchain/txid/v2" || body || signature): the optional public key is unsigned, so it is
  // not part of the id (otherwise a relay could change a pending transaction's id)
  const id = hex(sha3_256(new W().raw(enc.encode('qchain/txid/v2')).raw(bodyBytes).raw(sig).done()));
  return { hex: hex(bytes), id };
}

// ---- encrypted vault (PBKDF2-SHA256 + AES-256-GCM) ----
const ITER = 600000;
async function aesKey(pw, salt) {
  const base = await crypto.subtle.importKey('raw', enc.encode(pw), 'PBKDF2', false, ['deriveKey']);
  return crypto.subtle.deriveKey({ name: 'PBKDF2', salt, iterations: ITER, hash: 'SHA-256' }, base, { name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);
}
export async function sealSeed(seed, pw) {
  const salt = crypto.getRandomValues(new Uint8Array(16)), iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, await aesKey(pw, salt), seed));
  return { v: 1, salt: hex(salt), iv: hex(iv), ct: hex(ct), address: keysFromSeed(seed).address };
}
export async function openSeed(vault, pw) {
  try {
    const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: unhex(vault.iv) }, await aesKey(pw, unhex(vault.salt)), unhex(vault.ct));
    return new Uint8Array(pt);
  } catch { throw new Error('wrong password'); }
}
