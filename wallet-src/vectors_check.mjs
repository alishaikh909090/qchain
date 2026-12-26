// Check docs/test-vectors.json with the browser wallet's own JavaScript implementation
// (@noble/post-quantum ML-DSA-65, @noble/hashes SHA3, the wallet's encoder): an implementation
// independent of the Rust node.  Run: node vectors_check.mjs
import { readFileSync } from 'node:fs';
import { ml_dsa65 } from '@noble/post-quantum/ml-dsa.js';
import { sha3_256 } from '@noble/hashes/sha3.js';
import { keysFromSeed, hex, unhex, kindBytes, contractAddress, gasFee, withCheck, readAddress, encodeArgs } from './core.mjs';

const V = JSON.parse(readFileSync(new URL('../docs/test-vectors.json', import.meta.url)));
const enc = new TextEncoder();
let bad = 0;
const check = (name, got, want) => {
  const ok = got === want;
  if (!ok) bad++;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${ok ? '' : `\n     got  ${got}\n     want ${want}`}`);
};
const cat = (...a) => { const n = a.reduce((s, x) => s + x.length, 0); const o = new Uint8Array(n); let i = 0; for (const x of a) { o.set(x, i); i += x.length; } return o; };
const u32 = (n) => { const b = new Uint8Array(4); new DataView(b.buffer).setUint32(0, n, true); return b; };
const u64 = (n) => { const b = new Uint8Array(8); new DataView(b.buffer).setBigUint64(0, BigInt(n), true); return b; };

// keys and addresses
for (const k of V.keys) {
  const kp = keysFromSeed(new Uint8Array(32).fill(k.seed_byte));
  check(`key ${k.seed_byte} public key`, hex(kp.publicKey), k.public_key);
  check(`key ${k.seed_byte} address = SHA3(0x01 || pk)`, kp.address, k.address);
  const c = k.address_checked, i = [...c].findIndex((x) => /[A-Z]/.test(x)), wrong = c.slice(0, i) + c[i].toLowerCase() + c.slice(i + 1);
  check(`key ${k.seed_byte} address with capitals`, withCheck(k.address), c);
  check(`key ${k.seed_byte} address is read in all three forms, not with a wrong capital`, [c, k.address, k.address.toUpperCase(), wrong].map(readAddress).join(), [k.address, k.address, k.address, wrong].join());
  let threw = ''; try { encodeArgs(['addr:' + wrong]); } catch (e) { threw = e.message; }
  check(`key ${k.seed_byte} a wrong capital is no argument`, threw, 'an address has a typing mistake: its capitals do not fit');
}
// transaction body encoding, signature, id
const t = V.tx, b = t.body;
const body = cat(Uint8Array.of(1), unhex(b.from), u32(0), unhex(b.to), u64(b.amount), u64(b.fee), u64(b.nonce), u32(b.chain_id));
check('tx body encoding', hex(body), t.body_encoding);
const pk1 = keysFromSeed(new Uint8Array(32).fill(1)).publicKey;
const sigOk = ml_dsa65.verify(unhex(t.signature), body, pk1, { context: enc.encode('qchain/tx/v1') });
check('tx signature verifies (ML-DSA-65, context qchain/tx/v1)', String(sigOk), 'true');
check('tx id = SHA3("qchain/txid/v2" || body || sig)', hex(sha3_256(cat(enc.encode('qchain/txid/v2'), body, unhex(t.signature)))), t.id);
const txEnc = cat(body, u64(unhex(t.signature).length), unhex(t.signature), Uint8Array.of(1), u64(pk1.length), pk1);
check('tx encoding (with public key)', hex(txEnc), t.tx_encoding);
check('tx_root of [tx] = SHA3(id)', hex(sha3_256(unhex(t.id))), t.tx_root_of_this_tx);
check('tx_root of [] = SHA3("")', hex(sha3_256(new Uint8Array(0))), V.tx_root_empty);
// vote
const v = V.vote, f = v.fields;
const vb = cat(u32(f.chain_id), Uint8Array.of(2), u64(f.height), u32(f.round), Uint8Array.of(1), unhex(f.hash));
check('vote_bytes (precommit)', hex(vb), v.vote_bytes);
const pk3 = keysFromSeed(new Uint8Array(32).fill(3)).publicKey;
check('vote signature verifies (context qchain/vote/v1)', String(ml_dsa65.verify(unhex(v.signature), vb, pk3, { context: enc.encode('qchain/vote/v1') })), 'true');
check('vote_bytes (nil prevote)', hex(cat(u32(4242), Uint8Array.of(1), u64(9), u32(0), Uint8Array.of(0))), V.vote_bytes_nil_prevote);
const voteEnc = cat(unhex(v.signer), u32(f.round), u64(unhex(v.signature).length), unhex(v.signature));
check('votes_root of [vote] = SHA3(encode(vec))', hex(sha3_256(cat(u64(1), voteEnc))), v.votes_root_of_this_vote);
check('votes_root of [] = SHA3(8 zero bytes)', hex(sha3_256(u64(0))), V.votes_root_empty);
// proposal bytes
check('proposal_bytes (pol_round = 1)', hex(cat(u32(4242), u64(9), u32(3), Uint8Array.of(1), u32(1), new Uint8Array(32).fill(0xcd))), V.proposal_bytes);
check('proposal_bytes (no pol)', hex(cat(u32(4242), u64(9), u32(0), Uint8Array.of(0), new Uint8Array(32).fill(0xcd))), V.proposal_bytes_no_pol);
// transport keys
const k = sha3_256(cat(enc.encode('qchain/p2p/v1/keys'), unhex(V.transport_keys.inputs.kem_secret), unhex(V.transport_keys.inputs.x25519_secret), unhex(V.transport_keys.inputs.transcript_t2)));
check('transport key i2r = SHA3(k || "i2r")', hex(sha3_256(cat(k, enc.encode('i2r')))), V.transport_keys.initiator_to_responder);
check('transport key r2i = SHA3(k || "r2i")', hex(sha3_256(cat(k, enc.encode('r2i')))), V.transport_keys.responder_to_initiator);
// Bitcoin anchor payload: "QCH2" || chain_id BE || height BE || hash
const a = V.anchor_payload, be32 = new Uint8Array(4), be64 = new Uint8Array(8);
new DataView(be32.buffer).setUint32(0, a.chain_id, false); new DataView(be64.buffer).setBigUint64(0, BigInt(a.height), false);
check('anchor payload', hex(cat(enc.encode('QCH2'), be32, be64, unhex(a.block_hash))), a.payload);
// genesis.bin (both protocols) and the genesis protocol-1 encoding
const g = V.genesis, kp = (i) => keysFromSeed(new Uint8Array(32).fill(i));
const gv1 = cat(u32(g.chain_id), u64(g.validators.length), ...g.validators.map((x) => cat(u64(kp(x.key_seed_byte).publicKey.length), kp(x.key_seed_byte).publicKey, u64(x.stake))),
  u64(g.alloc.length), ...g.alloc.map((x) => cat(unhex(kp(x.key_seed_byte).address), u64(x.amount))));
check('genesis.bin protocol 1 (sha3)', hex(sha3_256(gv1)), g.protocol_1.genesis_bin_sha3);
check('genesis.bin protocol 2 (sha3) = protocol-1 bytes || u32 2', hex(sha3_256(cat(gv1, u32(2)))), g.protocol_2.genesis_bin_sha3);

// state root, genesis block hash and leader selection (spec §4, §7, §9)
const lt = (x, y) => { for (let i = 0; i < 32; i++) if (x[i] !== y[i]) return x[i] - y[i]; return 0; };
const accts = g.alloc.map((x) => ({ a: unhex(kp(x.key_seed_byte).address), bal: x.amount })).sort((x, y) => lt(x.a, y.a));
const vals = g.validators.map((x) => ({ a: unhex(kp(x.key_seed_byte).address), pk: kp(x.key_seed_byte).publicKey, stake: x.stake })).sort((x, y) => lt(x.a, y.a));
const valInfo = (v) => cat(u64(v.pk.length), v.pk, u64(v.stake), u64(0), u64(1000), Uint8Array.of(0), u32(0), Uint8Array.of(0), u64(0), Uint8Array.of(0));
const rest = cat(u64(vals.length), ...vals.map((v) => cat(v.a, valInfo(v))), u64(0), u64(0), u64(0), u64(0));
const root1 = sha3_256(cat(enc.encode('qchain-state-root-v2'), u64(accts.length), ...accts.map((x) => cat(x.a, u64(x.bal), u64(0), Uint8Array.of(0))), rest));
check('state root, protocol 1', hex(root1), g.protocol_1.state_root);
const v2empty = cat(u64(0), u64(0), u64(0), u64(0)); // reward_index, deleg_index, reward_pool, signing
const root2 = sha3_256(cat(enc.encode('qchain-state-root-v2'), u64(accts.length), ...accts.map((x) => cat(x.a, u64(x.bal), u64(0), Uint8Array.of(0))), rest, u32(2), v2empty));
check('state root, protocol 2 (+ encode((2, empty v2 state)))', hex(root2), g.protocol_2.state_root);
const header = (root) => cat(u32(g.chain_id), u64(0), u32(0), new Uint8Array(32), sha3_256(new Uint8Array(0)), sha3_256(u64(0)), root, new Uint8Array(32), u64(0));
const gh1 = sha3_256(header(root1));
check('genesis block hash, protocol 1', hex(gh1), g.protocol_1.genesis_block_hash);
check('genesis block hash, protocol 2', hex(sha3_256(header(root2))), g.protocol_2.genesis_block_hash);
const seed = sha3_256(cat(gh1, u64(1)));
const total = vals.reduce((s, v) => s + BigInt(v.stake), 0n);
let r = new DataView(seed.buffer, seed.byteOffset).getBigUint64(0, true) % total, start = 0;
for (let i = 0; i < vals.length; i++) { if (r < BigInt(vals[i].stake)) { start = i; break; } r -= BigInt(vals[i].stake); }
check('leader of height 1, round 0', hex(vals[start].a), g.protocol_1.leader_height_1_round_0);
check('leader of height 1, round 1', hex(vals[(start + 1) % vals.length].a), g.protocol_1.leader_height_1_round_1);

// protocol 3 (contracts): genesis, state root, transaction kinds, contract addresses, gas fee
check('genesis.bin protocol 3 (sha3) = protocol-1 bytes || u32 3', hex(sha3_256(cat(gv1, u32(3)))), g.protocol_3.genesis_bin_sha3);
// Merkle crit-bit tree (spec §4): leaf = SHA3(0 || key || value hash), inner = SHA3(1 || split bit u16 BE || left || right)
const bitAt = (k, i) => (k[i >> 3] >> (7 - (i & 7))) & 1;
const firstDiff = (a, b) => { for (let i = 0; i < 32; i++) if (a[i] !== b[i]) return i * 8 + Math.clz32(a[i] ^ b[i]) - 24; return -1; };
function smtRoot(entries) {
  if (!entries.length) return new Uint8Array(32);
  const e = [...entries].sort((x, y) => lt(x[0], y[0]));
  const build = (e) => {
    if (e.length === 1) return sha3_256(cat(Uint8Array.of(0), e[0][0], e[0][1]));
    const s = firstDiff(e[0][0], e[e.length - 1][0]), mid = e.findIndex((x) => bitAt(x[0], s) === 1);
    return sha3_256(cat(Uint8Array.of(1, s >> 8, s & 255), build(e.slice(0, mid)), build(e.slice(mid))));
  };
  return build(e);
}
const M = V.merkle_tree;
check('Merkle tree root of 5 entries', hex(smtRoot(M.entries.map(([k, v]) => [unhex(k), unhex(v)]))), M.root);
const treeKey = (tag, keyBytes) => sha3_256(cat(enc.encode('qchain/smt/v1'), Uint8Array.of(tag), keyBytes));
check('tree key of an account = SHA3("qchain/smt/v1" || 1 || address)', hex(treeKey(1, unhex(kp(1).address))), M.tree_key_account_of_key_1);
// protocol 3 state root: the roots of the nine trees, then encode((unbonding, minted, burned, reward_pool, protocol, receipts))
const acctTree = smtRoot(accts.map((x) => [treeKey(1, x.a), sha3_256(cat(u64(x.bal), u64(0), Uint8Array.of(0)))]));
const valTree = smtRoot(vals.map((v) => [treeKey(2, v.a), sha3_256(valInfo(v))]));
const zero = new Uint8Array(32);
const root3 = sha3_256(cat(enc.encode('qchain-state-root-v3'), acctTree, valTree, zero, zero, zero, zero, zero, zero, zero,
  u64(0), u64(0), u64(0), u64(0), u32(3), u64(0)));
check('state root, protocol 3 (Merkle roots of accounts and validators, seven empty trees, counters)', hex(root3), g.protocol_3.state_root);
check('genesis block hash, protocol 3', hex(sha3_256(header(root3))), g.protocol_3.genesis_block_hash);
// protocol 5 (draft, spec §17): millionths of a coin, the lowest fee, turns by credit, and a reward for time
const g4 = g.protocol_5, MILL = 1_000_000n;
const gv4 = cat(u32(g.chain_id), u64(g.validators.length), ...g.validators.map((x) => cat(u64(kp(x.key_seed_byte).publicKey.length), kp(x.key_seed_byte).publicKey, u64(BigInt(x.stake) * MILL))),
  u64(g.alloc.length), ...g.alloc.map((x) => cat(unhex(kp(x.key_seed_byte).address), u64(BigInt(x.amount) * MILL))), u32(5));
check('genesis.bin protocol 5 (sha3)', hex(sha3_256(gv4)), g4.genesis_bin_sha3);
const i128 = (n) => { const b = new Uint8Array(16), v = new DataView(b.buffer), u = BigInt.asUintN(128, n); v.setBigUint64(0, u & (2n ** 64n - 1n), true); v.setBigUint64(8, u >> 64n, true); return b; };
const bal4 = new Map(accts.map((x) => [hex(x.a), BigInt(x.bal) * MILL])), vals4 = vals.map((v) => ({ ...v, stake: BigInt(v.stake) * MILL }));
const root4 = (s, storage = zero) => sha3_256(cat(enc.encode('qchain-state-root-v3'),
  smtRoot([...bal4].map(([a, b]) => [treeKey(1, unhex(a)), sha3_256(cat(u64(b), u64(0), Uint8Array.of(0)))])),
  smtRoot(vals4.map((v) => [treeKey(2, v.a), sha3_256(valInfo(v))])), zero, zero, zero, zero, zero, zero, storage,
  u64(0), u64(s.minted), u64(0), u64(0), u32(5), u64(0), u64(s.time), u64(s.gap), u64(s.turns.length), ...s.turns.map(([a, n]) => cat(a, i128(n))),
  u64(s.marks.length), ...s.marks.map(([h, t]) => cat(u64(h), u64(t))), u64(s.deposits)));
const st4 = { minted: 0n, time: 0n, gap: 0n, turns: [], marks: [], deposits: 0n };
const start4 = root4(st4);
check('state root, protocol 5', hex(start4), g4.state_root);
check('genesis block hash, protocol 5', hex(sha3_256(header(start4))), g4.genesis_block_hash);
const total4 = vals4.reduce((s, v) => s + v.stake, 0n), up4 = (a, b) => (a + b - 1n) / b, down4 = (a, b) => (a - ((a % b) + b) % b) / b;
let same = 0;
for (const [i, [time, leader]] of g4.blocks.entries()) {
  let c = vals4.map((v) => { const had = st4.turns.find((x) => hex(x[0]) === hex(v.a)); return had ? had[1] : -(total4 + total4 / 8n); });
  const most = c.reduce((a, b) => (a > b ? a : b)), least = c.reduce((a, b) => (a < b ? a : b)), ratio = up4(most - least, 2n * total4);
  if (ratio > 1n) c = c.map((x) => x / ratio);
  const mid = down4(c.reduce((a, b) => a + b, 0n), BigInt(c.length));
  c = c.map((x, i) => x + vals4[i].stake - mid);
  let lead = 0; c.forEach((x, i) => { if (x > c[lead]) lead = i; });
  c[lead] -= total4;
  st4.turns = vals4.map((v, i) => [v.a, c[i]]);
  same += hex(vals4[lead].a) === leader;
  const pay = st4.gap * 30_000n, t = BigInt(time);
  bal4.set(leader, (bal4.get(leader) || 0n) + pay); st4.minted += pay;
  st4.gap = st4.time ? (t - st4.time < 60_000n ? t - st4.time : 60_000n) : 0n; st4.time = t;
  // the first block of every hour, back to the last one that is seven days old
  if (!st4.marks.length || t >= st4.marks.at(-1)[1] + 3_600_000n) st4.marks.push([i + 1, t]);
  st4.marks = st4.marks.filter((_, k) => k + 1 >= st4.marks.length || st4.marks[k + 1][1] + 7n * 86_400_000n > t);
}
check('leaders of sixteen blocks, protocol 5', String(same), String(g4.blocks.length));
check('coins made in them, protocol 5', String(st4.minted), String(g4.minted));
check('credits after them, protocol 5', JSON.stringify(st4.turns.map(([a, n]) => [hex(a), String(n)])), JSON.stringify(g4.turns));
check('marks after them, protocol 5', JSON.stringify(st4.marks.map(([h, t]) => [h, Number(t)])), JSON.stringify(g4.marks));
check('state root after them, protocol 5', hex(root4(st4)), g4.state_root_after);
const en = g4.entry, by = cat(unhex(kp(1).address), unhex(en.value));
check('stored entry = who left the deposit || value', hex(by), en.stored);
const dep5 = BigInt(64 + en.key.length / 2 + en.value.length / 2) * 1000n;
check('deposit = (64 + key + value) * 1000', String(dep5), String(en.deposit));
check('state root with it, protocol 5', hex(root4({ ...st4, deposits: dep5 }, smtRoot([[treeKey(9, cat(new Uint8Array(32).fill(0x11), u64(en.key.length / 2), unhex(en.key))), sha3_256(by)]]))), en.state_root);
const C = V.contracts, vecb = (b) => cat(u64(b.length), b);
const dep = C.deploy, cl = C.call;
check('Deploy kind = u32 10 || vec(code) || vec(input) || u64 gas || option(admin)', hex(cat(u32(10), vecb(unhex(dep.code)), vecb(unhex(dep.input)), u64(dep.gas), Uint8Array.of(1), unhex(dep.admin))), dep.kind_encoding);
check('Deploy kind (wallet encoder)', hex(kindBytes({ type: 'deploy', code: dep.code, input: dep.input, gas: dep.gas, admin: dep.admin })), dep.kind_encoding);
const up = C.upgrade, sa = C.set_admin_none;
check('Upgrade kind = u32 12 || contract || vec(code) || vec(input) || u64 gas', hex(cat(u32(12), unhex(up.contract), vecb(unhex(up.code)), vecb(unhex(up.input)), u64(up.gas))), up.kind_encoding);
check('Upgrade kind (wallet encoder)', hex(kindBytes({ type: 'upgrade', contract: up.contract, code: up.code, input: up.input, gas: up.gas })), up.kind_encoding);
check('SetAdmin kind = u32 13 || contract || option(admin) (here none)', hex(cat(u32(13), unhex(sa.contract), Uint8Array.of(0))), sa.kind_encoding);
check('SetAdmin kind (wallet encoder)', hex(kindBytes({ type: 'set_admin', contract: sa.contract, admin: null })), sa.kind_encoding);
check('Call kind = u32 11 || contract || string(method) || vec(input) || u64 amount || u64 gas',
  hex(cat(u32(11), unhex(cl.contract), vecb(enc.encode(cl.method)), vecb(unhex(cl.input)), u64(cl.amount), u64(cl.gas))), cl.kind_encoding);
check('Call kind (wallet encoder)', hex(kindBytes({ type: 'call', contract: cl.contract, method: cl.method, input: cl.input, amount: cl.amount, gas: cl.gas })), cl.kind_encoding);
const ca = C.contract_address;
check('contract address = SHA3("qchain/contract/v1" || deployer || u64 nonce)', hex(sha3_256(cat(enc.encode('qchain/contract/v1'), unhex(kp(ca.deployer_seed_byte).address), u64(ca.nonce)))), ca.address);
check('contract address (wallet)', contractAddress(kp(ca.deployer_seed_byte).address, ca.nonce), ca.address);
for (const [gas, fee] of C.gas_fee) check(`gas fee of ${gas} = ceil(gas / 1,000,000)`, String(gasFee(gas)), String(fee));

console.log(bad ? `VECTORS: ${bad} MISMATCH(ES)` : 'VECTORS: ALL MATCH (independent JavaScript implementation)');
process.exit(bad ? 1 : 0);
