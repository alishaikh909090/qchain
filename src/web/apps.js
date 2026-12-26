/* Swapping (pools of the contract `exchange`) and things that exist once (contracts that follow QNS-1). Like shared wallets, a pool is only
   used if it has the code this page knows and nobody can replace that code; what a swap brings is worked out here, not taken from the node. */
const listOf = (k) => { try { const l = JSON.parse(store.get(k)); return Array.isArray(l) ? l.filter(isAddr) : []; } catch { return []; } };
const pools = () => listOf('qchain.pools'), colls = () => listOf('qchain.collections');
const keepIn = (k, a, on) => store.set(k, JSON.stringify([...(on ? [a] : []), ...listOf(k).filter((x) => x !== a)].slice(0, 50)));
/** Puts HTML into an element only when it changed, so that what somebody is reading or choosing stays. */
const drawn = new Map();
const fill = (id, html) => { if (drawn.get(id) !== html) { drawn.set(id, html); $(id).innerHTML = html; } };
const sideName = (s) => s.coin ? 'coins' : tokenName(s.token), sideText = (n, s) => s.coin ? inCoins(n) : `${units(n, s.token.decimals)} ${tokenName(s.token)}`;
const sideMark = (s, size) => s.coin ? `<svg class="mark sq" width="${size}" height="${size}" viewBox="0 0 64 64" aria-hidden="true"><path fill="#0a3238" d="M0 0h64v64H0z"/><path fill="#f3a712" d="M22 18h20l-10 14z"/><path fill="#8fd3cf" d="M22 18 12 32h20zM32 32H12l10 14z"/><path fill="#e6f1ef" d="M42 18 32 32h20zM32 32 22 46h20zM32 32h20L42 46z"/></svg>` : mark(s.address, size, true);
const myLink = (kind, a) => `${FILE ? NODE : location.origin}/wallet#${kind}-${a}`;

/** Something typed for one side of a pool, in its smallest units. */
function sideAmount(s, id) {
  if (!s.coin) return tokenAmount(s.token, id);
  return BigInt(whole(id));
}
async function readSide(a) {
  if (a === NOBODY) return {coin: true, address: a, have: BigInt(acct ? acct.balance : 0)};
  const {token} = await api(`/api/token/${a}?holder=${keys.address}`);
  return {address: a, token, have: BigInt(token.balance || 0)};
}
/** The contract, if this page may use it; else an error that says why not. */
async function mustKnow(a, codes, what) {
  const con = await api('/api/contract/' + a);
  if (!codes.includes(con.code_hash)) throw new Error(`This contract is not ${what} that this page knows. Do not send anything to it.`);
  if (con.admin) throw new Error(`Do not use it: ${short(con.admin)} can replace its code and take everything.`);
}

/** What a call was, for the list of what happened. Only for contracts that are on these pages. */
const APP_WHAT = {swap: 'Swapped', add: 'Filled a pool', take_out: 'Took out of a pool'}, THING_WHAT = {mint: 'Made a new thing', transfer: 'Gave a thing away', approve: 'Let somebody take a thing', burn: 'Destroyed a thing'};
const callName = (k) => (pools().includes(k.to) && APP_WHAT[k.method]) || (colls().includes(k.to) && THING_WHAT[k.method]) || (k.method === 'approve' && tokens.some((t) => t.address === k.to) ? `Allowance for ${tokenName(tokens.find((t) => t.address === k.to))}` : 'Called ' + k.method);

/* ---------- pools ---------- */
let pool = null, poolData = null, give = 0, poolRead = 0;
async function readPool(a) {
  await mustKnow(a, EXCHANGE, 'a pool');
  const [p, mine] = await Promise.all([ask(a, 'pool'), ask(a, 'balance_of', keys.address)]);
  const sides = await Promise.all([p.slice(0, 64), p.slice(64, 128)].map(readSide)), [x, y, all] = p.slice(128).match(/.{16}/g).map(le);
  return {address: a, sides, has: [x, y], all, mine: le(mine)};
}
/** The contract's own sums (contracts/examples/exchange): 0.3 % stays in the pool, everything is rounded in its favour. */
const up = (a, b) => (a + b - 1n) / b;
const swapOut = (has, g, n) => { const net = n - up(n * 3n, 1000n); return net * has[1 - g] / (has[g] + net); };
const sharesFor = (p, put) => { const a = put[0] * p.all / p.has[0], b = put[1] * p.all / p.has[1]; return a < b ? a : b; };
/** What one of `from` costs in `to`, for reading. */
function rate(p, from) {
  const a = p.sides[from], b = p.sides[1 - from], one = 10n ** BigInt(a.coin ? MONEY.decimals : a.token.decimals || 0);
  const v = Number(p.has[1 - from]) / Number(p.has[from]) * Number(one) / 10 ** (b.coin ? MONEY.decimals : b.token.decimals || 0);
  return `1 ${a.coin ? 'coin' : esc(tokenName(a.token))} is about ${v >= 1e6 || v < 1e-6 ? v.toExponential(2) : Number(v.toPrecision(4)).toLocaleString('en-US', {maximumFractionDigits: 9})} ${esc(sideName(b))}`;
}
const pairName = (p) => p.sides.map(sideName).join(' and ');
const poolNames = {}; // address -> "coins and RUPI", for the row of chips
/** What the order in the form would bring; null while there is none. Throws a sentence. */
function order() {
  const p = poolData; if (!$('w-amt').value.trim()) return null;
  const n = sideAmount(p.sides[give], 'w-amt'), out = swapOut(p.has, give, n);
  if (n > p.sides[give].have) throw wrong('w-amt', `You have only ${sideText(p.sides[give].have, p.sides[give])}.`);
  if (!out) throw wrong('w-amt', 'That is too little: nothing would come back.');
  const slip = BigInt($('w-slip').value), least = out * (10000n - slip) / 10000n || 1n;
  // against the price of a very small order, in hundredths of a percent
  const worse = 10000n - out * p.has[give] * 10000n / (n * p.has[1 - give]);
  return {n, out, least, worse: Number(worse)};
}
function drawOrder() {
  const p = poolData; if (!p) return;
  const a = p.sides[give], b = p.sides[1 - give];
  fill('w-give', `${sideMark(a, 30)}<b>${esc(sideName(a))}</b>`); fill('w-get', `${sideMark(b, 30)}<b>${esc(sideName(b))}</b>`);
  $('w-have').textContent = `You have ${sideText(a.have, a)}.`;
  let o = null, why = ''; try { o = order(); } catch (e) { why = e.message; }
  $('w-out').textContent = o ? units(o.out, b.coin ? MONEY.decimals : b.token.decimals) : '0'; $('w-out').classList.toggle('muted', !o);
  $('w-why').textContent = why || (o ? `At least ${sideText(o.least, b)}, or nothing happens. 0.3% stays in the pool.` : '');
  const bad = o && o.worse >= 500; $('w-worse').classList.toggle('hide', !bad);
  if (bad) $('w-worse').textContent = `This order is large for this pool: it brings ${(o.worse / 100).toFixed(1)}% less than the price above. Smaller orders bring more for each ${a.coin ? 'coin' : tokenName(a.token)}.`;
}
function drawPool() {
  const l = pools(); if (pool && !l.includes(pool)) pool = poolData = null; if (!pool && l.length) pool = l[0];
  fill('w-list', l.length > 1 ? l.map((a) => `<button type="button" data-w="${a}" aria-pressed="${a === pool}"${a === pool ? ' class="on"' : ''}>${mark(a, 30, true)}<b>${esc(poolNames[a] || short(a, 6, 4))}</b></button>`).join('') : '');
  $('w-list').classList.toggle('hide', l.length < 2); $('w-none').classList.toggle('hide', !!l.length);
  const p = poolData && poolData.address === pool ? poolData : null;
  $('w-one').classList.toggle('hide', !p); if (!p) return;
  const empty = !p.all;
  fill('w-head', `<span class="two">${sideMark(p.sides[0], 46)}${sideMark(p.sides[1], 46)}</span><div class="grow"><h2>${esc(pairName(p))}</h2><div class="muted">${empty ? 'This pool is empty. Whoever fills it first sets the price.' : `${rate(p, give)}. It holds ${esc(sideText(p.has[0], p.sides[0]))} and ${esc(sideText(p.has[1], p.sides[1]))}.`}</div></div>`);
  for (const id of ['w-swap', 'w-go']) $(id).classList.toggle('hide', empty); $('w-outbox').classList.toggle('hide', !p.mine);
  const part = (i) => sideText(p.mine * p.has[i] / p.all, p.sides[i]);
  fill('w-mine', p.mine ? `Your part of it: ${esc(part(0))} and ${esc(part(1))}, ${pct(p.mine, p.all)} of the pool.` : '');
  fill('w-addr', `<span class="mono break small">${esc(p.address)}</span>${copyBtn(p.address, 'Copy address')}${copyBtn(myLink('pool', p.address), 'Copy link')}${p.sides.filter((s) => !s.coin).map((s) => `<div class="muted small">${esc(tokenName(s.token))} is the token contract <span class="mono break">${esc(s.address)}</span></div>`).join('')}`);
  $('w-la').textContent = `How many ${sideName(p.sides[0])}?`; $('w-lb').textContent = `How many ${sideName(p.sides[1])}?`;
  drawOrder();
}
const pct = (a, b) => { const x = Number(a * 1000000n / b) / 10000; return x < 0.01 ? 'less than 0.01%' : `${+x.toFixed(2)}%`; };
async function loadPool() {
  drawPool(); if (!pool || !keys) return;
  const n = ++poolRead, a = pool;
  try { const p = await readPool(a); if (n !== poolRead || !keys) return; poolData = p; poolNames[a] = pairName(p); say('m-w', ''); drawPool(); }
  catch (e) { if (n === poolRead && keys) { poolData = null; drawPool(); say('m-w', sentence(e.message), 'bad'); } }
}
/** Until which block an order is good: some minutes, so that it is not carried out much later at another price. */
const soon = async () => 'u64:' + ((await api('/api/status')).height + 300);
/** Lets the pool take tokens, if it may not take so many yet. An allowance for exactly this order: more would be a risk for nothing. */
async function allow(s, n, step) {
  if (s.coin) return true;
  const now = le(await ask(s.address, 'allowance', keys.address + pool)); if (now >= n) return true;
  const text = sideText(n, s);
  const x = await send({type: 'call', contract: s.address, method: 'approve', input: Q.encodeArgs(['addr:' + pool, 'u64:' + now, 'u64:' + n]), amount: 0, gas: tokenGas(s.token)}, `${step}: let the pool take ${text}?`,
    [['It may take', esc(text), true], ['Pool', party(pool, true)], ['Token contract', party(s.address, true)]], {fee: gasFee(tokenGas(s.token)), to: pool, warn: 'This moves nothing yet. The next step does.', yes: 'Allow it'});
  return outcome(x, () => `The pool may take ${text}. Now the last step.`, 'The token did not allow it');
}
async function callPool(method, args, coins, title, rows, opts, good, bad) {
  const x = await send({type: 'call', contract: pool, method, input: Q.encodeArgs(args), amount: Number(coins), gas: MONEY.decimals ? 6e6 : 3e6}, title, [...rows, ['Pool', party(pool, true)]], {fee: gasFee(MONEY.decimals ? 6e6 : 3e6), spends: Number(coins), to: pool, ...opts});
  const ok = await outcome(x, good, bad); await loadPool(); return ok;
}
$('b-w-swap').onclick = act(async () => {
  await loadPool(); // the price of now
  const p = poolData; if (!p) return; const o = order(), a = p.sides[give], b = p.sides[1 - give];
  if (!o) throw wrong('w-amt', `Enter how many ${sideName(a)} you want to give.`);
  const steps = !a.coin && le(await ask(a.address, 'allowance', keys.address + pool)) < o.n; if (!await allow(a, o.n, 'Step 1 of 2')) return;
  const ok = await callPool('swap', ['u64:' + give, 'u64:' + o.n, 'u64:' + o.least, await soon()], a.coin ? o.n : 0n, `${steps ? 'Step 2 of 2: swap' : 'Swap'} ${sideText(o.n, a)}?`,
    [['You give', esc(sideText(o.n, a))], ['You get about', esc(sideText(o.out, b)), true], ['At least', esc(sideText(o.least, b))]], {warn: o.worse >= 500 ? $('w-worse').textContent : '', yes: 'Swap'}, (r) => `You swapped ${sideText(o.n, a)} for ${sideText(le(r.return), b)}.`, 'Nothing was swapped');
  if (ok) { if (!b.coin && !trusted(b.token)) keep(b.address, 1); $('w-amt').value = ''; drawOrder(); }
});
$('b-w-turn').onclick = () => { give = 1 - give; $('w-amt').value = ''; drawPool(); $('w-amt').focus(); };
$('b-w-max').onclick = () => { const s = poolData.sides[give], keepBack = s.coin ? BigInt(nowFee(gasFee(MONEY.decimals ? 6e6 : 3e6))) : 0n, n = s.have > keepBack ? s.have - keepBack : 0n; $('w-amt').value = units(n, s.coin ? MONEY.decimals : s.token.decimals); drawOrder(); };
for (const id of ['w-amt', 'w-a', 'w-b']) $(id).addEventListener('input', () => commas($(id)));
$('w-amt').addEventListener('input', drawOrder); $('w-slip').onchange = drawOrder;
$('w-list').onclick = (e) => { const b = e.target.closest('[data-w]'); if (b) { pool = b.dataset.w; poolData = null; give = 0; $('w-amt').value = $('w-a').value = $('w-b').value = ''; say('m-act', ''); loadPool(); } };

/* filling a pool: once it has a price, the other amount follows from the one that is typed */
const pairUp = (from) => () => {
  const p = poolData; if (!p || !p.all) return; const ids = ['w-a', 'w-b'], to = 1 - from, s = p.sides[to];
  let n; try { n = sideAmount(p.sides[from], ids[from]); } catch { $(ids[to]).value = ''; return; }
  $(ids[to]).value = units(up(n * p.has[to], p.has[from]), s.coin ? MONEY.decimals : s.token.decimals);
};
$('w-a').addEventListener('input', pairUp(0)); $('w-b').addEventListener('input', pairUp(1));
$('b-w-add').onclick = act(async () => {
  await loadPool(); const p = poolData; if (!p) return; const ids = ['w-a', 'w-b'];
  if (p.all) pairUp(0)(); // the price may have moved since it was typed
  const put = p.sides.map((s, i) => sideAmount(s, ids[i]));
  p.sides.forEach((s, i) => { if (put[i] > s.have) throw wrong(ids[i], `You have only ${sideText(s.have, s)}.`); });
  let least = 1n; if (p.all) { least = sharesFor(p, put) * 99n / 100n; if (!least) throw wrong('w-a', 'That is too little for this pool.'); } else if (put[0] * put[1] <= 1000000n) throw wrong('w-a', 'That is too little for a new pool.');
  const need = []; for (const [i, s] of p.sides.entries()) if (!s.coin && le(await ask(s.address, 'allowance', keys.address + pool)) < put[i]) need.push(i);
  const all = need.length + 1; for (const [k, i] of need.entries()) if (!await allow(p.sides[i], put[i], `Step ${k + 1} of ${all}`)) return;
  const coin = p.sides.findIndex((s) => s.coin);
  const warn = p.all ? 'If the price moves far, you get back more of what became cheaper. That can cost more than the 0.3% brings in.' : 'You set the price with these two amounts. If it is not the price elsewhere, others will buy what is too cheap.';
  if (await callPool('add', ['u64:' + put[0], 'u64:' + put[1], 'u64:' + least, await soon()], coin < 0 ? 0n : put[coin], `${all > 1 ? `Step ${all} of ${all}: fill` : 'Fill'} the pool?`, p.sides.map((s, i) => ['You put in', esc(sideText(put[i], s)), true]), {warn, yes: 'Put it in'}, () => 'Your part is in the pool. You can take it out at any time.', 'Nothing was put in')) { $('w-a').value = $('w-b').value = ''; $('w-addbox').open = false; }
});
$('w-part').onclick = act2(async (e) => {
  const b = e.target.closest('[data-part]'); if (!b) return; await loadPool(); const p = poolData; if (!p || !p.mine) return;
  const n = p.mine * BigInt(b.dataset.part) / 100n || 1n, out = p.has.map((h) => n * h / p.all); if (!out[0] || !out[1]) throw new Error('That part is too small to be worth anything. Take all of it.');
  const least = out.map((x) => x * 99n / 100n);
  await callPool('take_out', ['u64:' + n, 'u64:' + least[0], 'u64:' + least[1], await soon()], 0n, b.dataset.part === '100' ? 'Take all of your part out?' : `Take ${b.dataset.part}% of your part out?`, p.sides.map((s, i) => ['You get about', esc(sideText(out[i], s)), true]), {yes: 'Take it out'}, (r) => `You took out ${p.sides.map((s, i) => sideText(le(r.return.slice(16 * i, 16 * i + 16)), s)).join(' and ')}.`, 'Nothing was taken out');
});
/** The kinds of money somebody can make a pool of: coins and the tokens in his list. */
function drawKinds() {
  const k = kept(), l = tokens.filter((t) => t.standard && trusted(t, k)), html = (first) => (first ? '<option value="">Coins</option>' : '') + l.map((t) => `<option value="${esc(t.address)}">${esc(tokenName(t))} (${esc(short(t.address, 6, 4))})</option>`).join('') + (first ? '' : '<option value="">Coins</option>');
  for (const [id, first] of [['w-ka', true], ['w-kb', false]]) { const was = $(id).value; fill(id, html(first)); if (l.some((t) => t.address === was)) $(id).value = was; }
  $('w-kinds').textContent = l.length ? '' : 'You need a token for a pool. Add one to your list under Tokens, or make one with a contract.';
}
/** A symbol and a name for the shares: they are tokens themselves. */
const shareName = (a, b) => { const n = (t) => t ? (t.symbol || 'TOKEN') : 'COIN'; return `str:${(n(a).slice(0, 4) + n(b).slice(0, 4)).toUpperCase().replace(/[^A-Z0-9]/g, '')}LP ${n(a)} ${n(b)} pool`; };
$('b-w-make').onclick = act(async () => {
  const a = $('w-ka').value, b = $('w-kb').value; if (a === b) throw wrong('w-kb', 'The two sides must be different.');
  const t = [a, b].map((x) => tokens.find((y) => y.address === x)), name = t.map((x) => x ? tokenName(x) : 'coins').join(' and ');
  const code = await known2(EXCHANGE_FILE, EXCHANGE), gas = MONEY.decimals ? 6e6 : 4e6;
  const x = await send({type: 'deploy', code, input: Q.encodeArgs(['addr:' + (a || NOBODY), 'addr:' + (b || NOBODY), shareName(...t)]), gas, admin: null}, `Make a pool of ${name}?`,
    [...t.map((y, i) => [i ? 'Other side' : 'One side', y ? `${esc(tokenName(y))}<br>${party(y.address, true)}` : 'Coins']), depositRow()], {fee: gasFee(gas), warn: 'There may be such a pool already. Two small pools give everybody a worse price than one large one.', yes: 'Make it', to: 'none'});
  if (!x) return; const at = Q.contractAddress(keys.address, x.nonce); x.to = at;
  if (await outcome(x, () => 'The pool is there, and empty. Fill it now: that sets its price.', 'The pool was not made')) { keepIn('qchain.pools', at, true); pool = at; poolData = null; $('w-make').open = false; await loadPool(); $('w-addbox').open = true; $('w-one').scrollIntoView({block: 'nearest'}); }
});
/** A contract this page puts on the chain comes from the node, so it must be exactly the one the page knows. */
async function known2(file, codes) {
  const code = new Uint8Array(await (await fetch(NODE + file)).arrayBuffer());
  if (!codes.includes(Q.sha3Bytes(code))) throw new Error('This node gave another contract than the one this page knows. Nothing was made.');
  return code;
}
const pasted = (id, kind) => Q.readAddress($(id).value.trim().replace(new RegExp(`^.*#${kind}-`), ''));
$('b-w-add2').onclick = act(async () => {
  const a = pasted('w-in', 'pool'); if (!isAddr(a)) throw wrong('w-in', notAddr(a) + ' The link works too.');
  const p = await readPool(a); keepIn('qchain.pools', a, true); pool = a; poolData = p; poolNames[a] = pairName(p); give = 0; $('w-in').value = ''; $('w-add').open = false; $('w-info').open = true; drawPool(); say('m-act', 'Added. Compare the token contracts below with the ones you mean: anybody can give a token any name.', 'ok');
});
$('b-w-forget').onclick = () => { if (confirm('Take it off this page? Your part stays in the pool, and you can add it again by its address.')) { keepIn('qchain.pools', pool, false); pool = poolData = null; loadPool(); } };

/* ---------- things that exist once ---------- */
let coll = null, collData = null, item = null, collRead = 0;
const seen = (h) => About.safe(hexText(h));
async function readColl(a) {
  const con = await api('/api/contract/' + a);
  if (await ask(a, 'standard').catch(() => '') !== textHex('QNS-1')) throw new Error('This contract does not keep things that exist once (QNS-1).');
  const sure = COLLECTION.includes(con.code_hash) && !con.admin;
  const [name, symbol, supply, made, list, most, owner] = await Promise.all([ask(a, 'name'), ask(a, 'symbol'), ask(a, 'total_supply'), ask(a, 'made'), ask(a, 'items_of', keys.address + u64hex(0)), sure ? ask(a, 'most') : null, sure ? ask(a, 'owner') : null]);
  const ids = (list.slice(16).match(/.{16}/g) || []).map(le);
  const items = (await Promise.all(ids.slice(0, 24).map((id) => ask(a, 'item', u64hex(id)).then((h) => ({id, owner: h.slice(0, 64), may: h.slice(64, 128), hash: h.slice(128, 192), link: seen(h.slice(192))})).catch(() => null)))).filter((x) => x && x.owner === keys.address);
  return {address: a, sure, admin: con.admin, name: seen(name), symbol: seen(symbol), supply: le(supply), made: le(made), most: most && le(most), mine: owner !== null && owner === keys.address, items, count: le(list.slice(0, 16))};
}
const webLink = (t) => /^https?:\/\/[^\s"'<>]+$/i.test(t) ? `<a href="${esc(t)}" target="_blank" rel="noopener noreferrer">${esc(t.replace(/^https?:\/\//i, ''))}</a>` : t ? esc(t) : '<span class="muted">no link</span>';
function drawColl() {
  const l = colls(); if (coll && !l.includes(coll)) coll = collData = null; if (!coll && l.length) coll = l[0];
  fill('o-list', l.length > 1 ? l.map((a) => `<button type="button" data-o="${a}" aria-pressed="${a === coll}"${a === coll ? ' class="on"' : ''}>${mark(a, 30, true)}<b>${esc(collNames[a] || short(a, 6, 4))}</b></button>`).join('') : '');
  $('o-list').classList.toggle('hide', l.length < 2); $('o-none').classList.toggle('hide', !!l.length);
  const c = collData && collData.address === coll ? collData : null; $('o-one').classList.toggle('hide', !c); if (!c) return;
  if (!c.items.some((x) => x.id === item)) item = null;
  fill('o-head', `${mark(c.address, 74, true)}<div class="grow"><h2>${esc(c.name)}</h2><div class="muted">${plural(c.supply, 'thing')}${c.most ? `, never more than ${fmt(c.most)}` : ''}</div><div class="mono break small">${esc(c.address)}</div><div>${copyBtn(c.address, 'Copy address')}${copyBtn(myLink('items', c.address), 'Copy link')}</div></div>`);
  fill('o-warn', c.sure ? '' : `<div class="note">This contract follows the standard but is not one this page knows${c.admin ? `, and ${esc(short(c.admin))} can replace its code` : ''}. What it says about itself is its own claim.</div>`);
  fill('o-items', c.items.length ? c.items.map((x) => `<button type="button" class="thing${x.id === item ? ' on' : ''}" data-id="${x.id}" aria-pressed="${x.id === item}">${mark(x.hash, 120, true)}<b>${esc(c.symbol)} ${fmt(x.id)}</b></button>`).join('') + (c.count > c.items.length ? `<div class="muted">and ${fmt(c.count - BigInt(c.items.length))} more</div>` : '') : '<div class="muted">You have none of these.</div>');
  const x = c.items.find((y) => y.id === item); $('o-act').classList.toggle('hide', !x);
  fill('o-what', x ? `<dl class="sum"><dt>Link</dt><dd>${webLink(x.link)}</dd><dt>SHA3-256 of what it stands for</dt><dd class="mono small">${esc(x.hash)}</dd></dl>${x.may !== NOBODY ? `<div class="note">You allowed ${esc(short(x.may))} to take this one.</div>` : ''}` : '');
  $('o-mint').classList.toggle('hide', !c.mine || c.made >= c.most);
}
const collNames = {};
async function loadColl() {
  drawColl(); if (!coll || !keys) return; const n = ++collRead, a = coll;
  try { const c = await readColl(a); if (n !== collRead || !keys) return; collData = c; collNames[a] = c.name; say('m-o', ''); drawColl(); }
  catch (e) { if (n === collRead && keys) { collData = null; drawColl(); say('m-o', sentence(e.message), 'bad'); } }
}
$('o-list').onclick = (e) => { const b = e.target.closest('[data-o]'); if (b) { coll = b.dataset.o; collData = item = null; clearFile(); say('m-act', ''); loadColl(); } };
$('o-items').onclick = (e) => { const b = e.target.closest('[data-id]'); if (!b) return; const id = BigInt(b.dataset.id); item = item === id ? null : id; clearFile(); drawColl(); $('o-items').querySelector(`[data-id="${id}"]`).focus(); if (item !== null) $('o-act').scrollIntoView({block: 'nearest'}); };
/** A file from this computer: its bytes stay here, only its hash is used. */
async function fileOf(id) {
  const f = $(id).files[0]; if (!f) throw wrong(id, 'Choose a file first.'); if (f.size > 64 * 1024 * 1024) throw wrong(id, 'This file is larger than 64 MB.');
  const b = new Uint8Array(await f.arrayBuffer());
  const pic = /^image\/(png|jpeg|gif|webp|avif)$/.test(f.type) && f.size < 12e6 ? await new Promise((ok) => { const r = new FileReader(); r.onload = () => ok(r.result); r.onerror = () => ok(''); r.readAsDataURL(f); }) : '';
  return {hash: Q.sha3Bytes(b), name: f.name, pic};
}
const clearFile = () => { $('o-file').value = ''; $('o-same').innerHTML = ''; };
$('o-file').onchange = act(async () => {
  const x = collData && collData.items.find((y) => y.id === item); if (!x || !$('o-file').files[0]) return clearFile(); const f = await fileOf('o-file');
  $('o-same').innerHTML = f.hash === x.hash ? `<span class="tag final">The right file</span> ${esc(f.name)} is exactly what this one stands for.${f.pic ? `<img alt="" src="${f.pic}">` : ''}` : `<span class="tag bad">Another file</span> ${esc(f.name)} is not what this one stands for.`;
});
async function callColl(method, args, title, rows, opts, good, bad) {
  const gas = MONEY.decimals ? 3e6 : 2e6, x = await send({type: 'call', contract: coll, method, input: Q.encodeArgs(args), amount: 0, gas}, title, [...rows, ['Collection', `${esc(collData.name)}<br>${party(coll, true)}`]], {fee: gasFee(gas), to: coll, ...opts});
  const ok = await outcome(x, good, bad); await loadColl(); return ok;
}
$('b-o-send').onclick = act(async () => {
  const to = clean('o-to'), c = collData, x = c.items.find((y) => y.id === item); if (!x) return; if (!isAddr(to)) throw wrong('o-to', notAddr(to));
  if (to === keys.address) throw wrong('o-to', 'That is your own address.'); if (to === c.address) throw wrong('o-to', 'That is the collection itself. It would refuse it.');
  const [there, con] = await Promise.all([isKnown(to), api('/api/contract/' + to).catch(() => null)]), name = `${c.symbol} ${fmt(x.id)}`;
  const warn = shared()[to] ? 'A shared wallet can only give it away again with a contract call that its owners agree to.' : con ? 'This address is a contract. If it was not made to give such things away, it is lost for good.' : there ? '' : 'Nobody has used this address yet. If a letter is wrong, it is lost for good.';
  if (await callColl('transfer', ['addr:' + to, 'u64:' + x.id], `Give ${name} away?`, [['What', esc(name), true], ['To', party(to)]], {warn, yes: 'Give it away', to}, () => `${name} has a new owner.`, 'It was not given away')) { $('o-to').value = ''; item = null; drawColl(); }
});
$('b-o-mint').onclick = act(async () => {
  const f = await fileOf('o-new'), link = $('o-link').value.trim(), to = clean('o-for') || keys.address;
  if (!isAddr(to)) throw wrong('o-for', notAddr(to)); if (link.length > 200 || !/^[\x21-\x7e]*$/.test(link)) throw wrong('o-link', 'A link has at most 200 ordinary characters and no spaces.');
  if (await callColl('mint', ['addr:' + to, 'hex:' + f.hash, ...(link ? ['str:' + link] : [])], 'Make this one?', [['File', esc(f.name), true], ['Link', link ? esc(link) : 'none'], ['For', party(to)]], {warn: 'The file itself is not stored on the chain, only its SHA3-256 and the link. Keep the file.', yes: 'Make it'}, () => 'It is made. Its file and link can never be changed.', 'It was not made')) { $('o-new').value = $('o-link').value = $('o-for').value = ''; $('o-mint').open = false; }
});
$('b-o-make').onclick = act(async () => {
  const name = $('o-name').value.trim(), symbol = $('o-symbol').value.trim().toUpperCase(), most = $('o-most').value.replace(/[, ]/g, '');
  if (!name || new TextEncoder().encode(name).length > 32) throw wrong('o-name', 'A name has 1 to 32 characters.'); if (!/^[A-Z0-9]{1,10}$/.test(symbol)) throw wrong('o-symbol', 'A symbol has 1 to 10 letters and digits.');
  if (!/^[0-9]{1,15}$/.test(most) || !Number(most)) throw wrong('o-most', 'Say how many there can ever be.');
  const code = await known2(COLLECTION_FILE, COLLECTION), gas = MONEY.decimals ? 5e6 : 3e6;
  const x = await send({type: 'deploy', code, input: Q.encodeArgs(['u64:' + most, `str:${symbol} ${name}`]), gas, admin: null}, `Start the collection ${name}?`, [['Symbol', esc(symbol)], ['Never more than', fmt(most), true], depositRow()], {fee: gasFee(gas), warn: 'Its name and the greatest number can never be changed. Only you can make things for it.', yes: 'Start it', to: 'none'});
  if (!x) return; const at = Q.contractAddress(keys.address, x.nonce); x.to = at;
  if (await outcome(x, () => `${name} is there. Make its first one now.`, 'The collection was not made')) { keepIn('qchain.collections', at, true); coll = at; collData = null; $('o-name').value = $('o-symbol').value = $('o-most').value = ''; $('o-make').open = false; await loadColl(); $('o-mint').open = true; $('o-one').scrollIntoView({block: 'nearest'}); }
});
$('b-o-add').onclick = act(async () => {
  const a = pasted('o-in', 'items'); if (!isAddr(a)) throw wrong('o-in', notAddr(a) + ' The link works too.');
  const c = await readColl(a); keepIn('qchain.collections', a, true); coll = a; collData = c; collNames[a] = c.name; item = null; $('o-in').value = ''; $('o-add').open = false; drawColl(); say('m-act', `Added. ${c.count ? `You have ${fmt(c.count)} of them.` : 'You have none of them.'}`, 'ok');
});
$('b-o-forget').onclick = () => { if (confirm('Take it off this page? What you have stays yours, and you can add it again by its address.')) { keepIn('qchain.collections', coll, false); coll = collData = null; loadColl(); } };

function clearApps() {
  pool = poolData = coll = collData = item = null; poolRead++; collRead++; give = 0;
  for (const id of drawn.keys()) $(id).innerHTML = ''; drawn.clear();
  for (const id of ['w-amt', 'w-a', 'w-b', 'w-in', 'o-to', 'o-new', 'o-link', 'o-for', 'o-name', 'o-symbol', 'o-most', 'o-in']) $(id).value = '';
  clearFile(); $('w-one').classList.add('hide'); $('o-one').classList.add('hide'); for (const id of ['w-have', 'w-out', 'w-why', 'w-worse', 'w-la', 'w-lb', 'w-kinds']) $(id).textContent = ''; say('m-w', ''); say('m-o', '');
}
