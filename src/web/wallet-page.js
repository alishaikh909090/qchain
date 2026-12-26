const Q = window.QW, LOCK_AFTER = 15 * 60 * 1000;
let seed = null, keys = null, chainId = null, acct = null, timer = null, pending = null, lastUse = Date.now();

/** The node's own messages are lower case and have no full stop. */
const REASONS = {DelegationTooSmall: 'A delegation needs at least 1,000 coins', NoDelegation: 'You have not delegated so much to this validator', NotValidator: 'This address is not a validator', InsufficientStake: 'You have not staked so much',
  InsufficientFunds: 'Not enough coins', Tombstoned: 'This validator was punished for cheating and cannot come back', SelfDelegation: 'A validator cannot delegate to itself', NotAdmin: 'Only the contract\'s admin can do this', TooLarge: 'The contract, the values or the method name are too long', BadMethod: 'This method cannot be called', GasLimit: 'That is more gas than one transaction may use', FeeTooLow: 'The fee does not pay for so much gas'};
const sentence = (t) => { t = String(t).trim(); t = REASONS[t] || t; return t ? t[0].toUpperCase() + t.slice(1) + (/[.!?…]$/.test(t) ? '' : '.') : t; };
const say = (id, text, kind = '') => { const m = $(id); m.className = 'msg box ' + kind; m.textContent = text; };
/** Three cells for the way of a transaction: signed, sent, final. `n` are done, the next one is under way. */
const way = (n, text, kind = '') => { say('m-act', text, kind); $('m-act').insertAdjacentHTML('afterbegin', `<div class="way" aria-hidden="true">${[0, 1, 2].map((i) => `<i class="${i < n ? 'y' : i === n && !kind ? 'now' : ''}"></i>`).join('')}</div>`); };
const show = (v) => { for (const x of ['welcome', 'create', 'import', 'unlock', 'node', 'main']) $('v-' + x).classList.toggle('hide', x !== v); $('b-lock').classList.toggle('hide', v !== 'main' && v !== 'node'); $('b-node').classList.toggle('hide', !FILE || v !== 'main'); $('to-explorer').classList.toggle('hide', !!FILE && v !== 'main'); };
const vault = () => { try { return JSON.parse(store.get('qchain.vault')); } catch { return null; } };
const sum = (l) => l.reduce((s, d) => s + d.amount, 0);
const isAddr = (a) => /^[0-9a-f]{64}$/.test(a);
/** What stands in a field for an address, in small letters. If it has capitals and they do not fit, it stays as it is and is no address (`isAddr`). */
const clean = (id) => Q.readAddress($(id).value);
const notAddr = (t, what = 'The address') => /^[0-9a-f]{64}$/i.test(t) ? `${what} has a typing mistake: its capitals do not fit. Copy it again.` : `${what} needs 64 characters, 0 to 9 and a to f.`;
const wordCells = (s) => s.split(' ').map((w) => `<span>${esc(w)}</span>`).join('');

function route() {
  const v = vault();
  if (!v) { $('insecure').classList.toggle('hide', !!(window.crypto && crypto.subtle)); return show('welcome'); }
  if (!seed) { $('u-addr').textContent = v.address; $('u-mark').innerHTML = mark(v.address, 96); show('unlock'); $('upw').focus(); return; }
  show('main');
}
function lock() {
  seed = keys = acct = shownBal = null; clearInterval(timer); cancelAnimationFrame(balRun); $('bal').textContent = '…'; people = ''; $('s-known').innerHTML = '';
  for (const i of ['s-to', 's-amt', 'd-amt']) $(i).value = '';
  $('s-who').textContent = '';
  tokens = []; moves = []; paid = []; coin = null; drawTokens(); clearGroup(); clearApps(); $('tok-a').value = ''; say('m-tok', '');
  $('phrase').innerHTML = ''; $('phrase').classList.add('hide'); $('hist').innerHTML = ''; say('m-act', ''); say('m-top', '');
  for (const d of document.querySelectorAll('dialog[open]')) d.close('no');
  route();
}

/* ---------- making, bringing back, opening ---------- */
document.querySelectorAll('[data-go]').forEach((b) => { b.onclick = () => { pending = null; $('words').innerHTML = ''; show(b.dataset.go); }; });
$('b-new').onclick = () => { pending = Q.newSeed(); $('words').innerHTML = wordCells(Q.seedToWords(pending)); $('new-mark').innerHTML = mark(Q.keysFromSeed(pending).address, 96); $('saved').checked = false; $('pw1').value = $('pw2').value = ''; say('m-create', '', 'bad'); show('create'); scrollTo(0, 0); };
$('b-import').onclick = () => { $('imp').value = $('ipw1').value = ''; say('m-import', '', 'bad'); show('import'); $('imp').focus(); };
async function finish(s, pw, where) {
  if (pw.length < 8) return say(where, 'The password needs at least 8 characters.', 'bad');
  say(where, 'Locking the key with your password…');
  store.set('qchain.vault', JSON.stringify(await Q.sealSeed(s, pw)));
  seed = s; $('words').innerHTML = ''; $('imp').value = ''; $('pw1').value = $('pw2').value = $('ipw1').value = '';
  await enter();
}
$('b-create').onclick = async () => {
  if (!$('saved').checked) return say('m-create', 'First write down the 24 words and tick the box.', 'bad');
  if ($('pw1').value !== $('pw2').value) return say('m-create', 'The two passwords are not the same.', 'bad');
  try { await finish(pending, $('pw1').value, 'm-create'); pending = null; } catch (e) { say('m-create', sentence(e.message), 'bad'); }
};
$('b-doimport').onclick = async () => { try { await finish(Q.wordsToSeed($('imp').value), $('ipw1').value, 'm-import'); } catch (e) { say('m-import', sentence(e.message), 'bad'); } };
$('b-unlock').onclick = async () => {
  try { say('m-unlock', 'Opening…'); seed = await Q.openSeed(vault(), $('upw').value); $('upw').value = ''; say('m-unlock', ''); await enter(); } catch (e) { seed = null; say('m-unlock', e.message === 'wrong password' ? 'That is not the password.' : sentence(e.message), 'bad'); }
};
const remove = () => { if (confirm('Remove this wallet from this browser? Only your 24 words can bring it back.')) { store.del('qchain.vault'); lock(); } };
$('b-forget').onclick = $('b-remove').onclick = remove;
$('b-lock').onclick = lock;
for (const e of ['pointerdown', 'keydown']) document.addEventListener(e, () => { lastUse = Date.now(); }, true);
setInterval(() => { if (seed && Date.now() - lastUse > LOCK_AFTER) lock(); }, 5000);

function askPassword(title) {
  const d = $('pd');
  $('pd-title').textContent = title; $('pd-pw').value = ''; d.returnValue = 'no'; d.showModal(); $('pd-pw').focus();
  return new Promise((ok) => { d.onclose = () => { const pw = $('pd-pw').value; $('pd-pw').value = ''; ok(d.returnValue === 'yes' ? pw : null); }; });
}
$('pd-no').onclick = () => $('pd').close('no');
$('b-phrase').onclick = async () => {
  if (!$('phrase').classList.contains('hide')) { $('phrase').innerHTML = ''; $('phrase').classList.add('hide'); $('b-phrase').textContent = 'Show my 24 words'; return; }
  const pw = await askPassword('Show the 24 words'); if (pw === null) return;
  try {
    const s = await Q.openSeed(vault(), pw);
    $('phrase').innerHTML = wordCells(Q.seedToWords(s)); $('phrase').classList.remove('hide'); $('b-phrase').textContent = 'Hide the words'; say('m-act', 'Make sure nobody sees your screen.');
  } catch { say('m-act', 'That is not the password.', 'bad'); }
};

/* ---------- tabs ---------- */
const TABS = ['send', 'receive', 'swap', 'items', 'shared', 'deleg', 'stake', 'contract', 'safety'];
function tab(t) {
  document.querySelectorAll('#tabs button').forEach((x) => { const on = x.dataset.t === t; x.classList.toggle('on', on); x.setAttribute('aria-selected', on); x.tabIndex = on ? 0 : -1; if (on) x.scrollIntoView({block: 'nearest', inline: 'nearest'}); });
  history.replaceState(null, '', t === 'send' ? location.pathname : '#' + t); // a link can open a tab
  for (const x of TABS) $('t-' + x).classList.toggle('hide', x !== t);
  if (t !== 'safety') { $('phrase').innerHTML = ''; $('phrase').classList.add('hide'); $('b-phrase').textContent = 'Show my 24 words'; }
  say('m-act', '');
  if (t === 'shared' && keys) { drawNeeds(); loadGroup(); }
  if (t === 'swap' && keys) { drawKinds(); loadPool(); }
  if (t === 'items' && keys) loadColl();
}
document.querySelectorAll('#tabs button').forEach((b) => { b.onclick = () => tab(b.dataset.t); });
$('tabs').onkeydown = (e) => {
  const i = TABS.indexOf(e.target.dataset.t), to = {ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: -1}[e.key];
  if (i < 0 || to === undefined) return;
  e.preventDefault(); const t = TABS.at(to % TABS.length); tab(t); $('tab-' + t).focus();
};
/* Enter in a field does what the main button beside it does */
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' || e.target.tagName !== 'INPUT' || /checkbox|file/.test(e.target.type) || e.target.closest('dialog,details')) return;
  const b = e.target.closest('.stack, .panel').querySelector('.btn.go:not(.hide)'); if (b) { e.preventDefault(); b.click(); }
});
document.querySelectorAll('[data-tab]').forEach((b) => { b.onclick = () => { tab(b.dataset.tab); $('tabs').scrollIntoView({block: 'nearest'}); }; });

/* ---------- sending ---------- */
/** An error that belongs to one field: the cursor goes there. */
const wrong = (id, text) => { const e = new Error(text); e.field = id; return e; };
const whole = (id, zero) => {
  const n = unitsOf($(id).value || (zero ? '0' : ''));
  if (n === null || (n === 0 && !zero)) throw wrong(id, MONEY.decimals ? `Enter an amount of coins, with at most ${MONEY.decimals} digits after the point.` : 'Enter a whole number of coins.');
  return n;
};
/** Shows what is about to be signed. Nothing is signed before this is answered with yes. */
function review(title, rows, warn, yes) {
  $('cf-title').textContent = title;
  $('cf-rows').innerHTML = rows.filter(Boolean).map(([k, v, big]) => `<dt>${esc(k)}</dt><dd${big ? ' class="total"' : ''}>${v}</dd>`).join('');
  $('cf-warn').textContent = warn || ''; $('cf-warn').classList.toggle('hide', !warn);
  $('cf-yes').textContent = yes || 'Sign and send';
  const d = $('cf'); d.returnValue = 'no'; d.showModal(); $('cf-yes').focus();
  return new Promise((ok) => { d.onclose = () => ok(d.returnValue === 'yes'); });
}
const party = (a, sq) => `<span class="to-line" style="justify-content:flex-end;color:inherit;font-size:16px">${mark(a, 24, sq)}<span class="mono break">${esc(a)}</span></span>`;
/** The node tries the call on a copy of its state: how much gas to buy (a quarter more than it used, since others may be first), and why it would fail.
    Null if it does not answer: then the usual amount is bought. */
async function trial(k) {
  try {
    const r = await api('/api/try', {method: 'POST', body: JSON.stringify({contract: k.contract, method: k.method, input: toHex(k.input), amount: k.amount, caller: keys.address})});
    if (!r.ok) return {gas: k.gas, why: r.error.replace(/^abort: /, '')};
    const step = Math.max(MONEY.gas_per_unit, 10000);
    return {deposit: r.deposit || 0, gas: Math.min(Q.MAX_TX_GAS, Math.ceil((r.gas_used * 1.25 + 20000) / step) * step)};
  } catch { return null; }
}
/** `exact`: somebody wrote down how much gas to buy. */
async function send(kind, label, rows, {fee = MONEY.min_fee, spends = 0, warn, yes, to, exact} = {}) {
  try {
    say('m-act', 'Asking the network…');
    await refresh(true);
    const t = kind.type === 'call' && await trial(kind);
    if (t) {
      if (!exact) { kind = {...kind, gas: t.gas}; fee = gasFee(t.gas); }
      if (t.why) warn = `Sent now, it would fail: ${t.why}. The fee is paid all the same.${warn ? ' ' + warn : ''}`;
    }
    fee = nowFee(fee); // the price is that of `refresh` just now
    const dep = t && t.deposit || 0; // below zero: one comes back
    spends += Math.max(0, dep);
    if (spends + fee > acct.balance) throw new Error(`Not enough coins: this needs ${money(spends + fee)}, you have ${money(acct.balance)}.`);
    say('m-act', '');
    if (!await review(label, [...rows, ['Network fee', `${inCoins(fee)}${usual() && `<br><small>${usual()}</small>`}`], dep && [dep > 0 ? 'Deposit for storage' : 'Deposit you get back', inCoins(Math.abs(dep))], ['You have after it', inCoins(acct.balance - spends - fee + Math.max(0, -dep))]], warn, yes) || !seed) return;
    way(0, 'Signing…');
    await new Promise((r) => setTimeout(r, 30)); // lets the page draw before the signature takes the processor
    const nonce = acct.nonce + acct.pending;
    const tx = Q.buildTx(seed, kind, {fee, nonce, chainId, includePk: !acct.has_pubkey});
    await api('/api/tx', {method: 'POST', body: JSON.stringify({tx: tx.hex})});
    way(2, 'Signed and sent. The validators are putting it into a block…');
    return {id: tx.id, nonce, to: to || kind.to || kind.validator};
  } catch (e) { say('m-act', sentence(e.message), 'bad'); }
}
/** Under the message: the two addresses it went between, and the way to it in the explorer. */
function drawDone(t) {
  $('m-act').insertAdjacentHTML('beforeend', ` <a${FILE && ' target="_blank" rel="noreferrer"'} href="${NODE}/#/tx/${esc(t.id)}">See it in the explorer</a>`);
  if (!t.to) return;
  $('m-act').querySelector('.way').remove();
  $('m-act').insertAdjacentHTML('afterbegin', `<div class="done" aria-hidden="true">${mark(keys.address, 54)}<i class="mid"></i>${mark(t.to, 54)}</div>`);
}
/** Wait until the transaction is in a final block, then say so. */
async function settle(t, done) {
  if (!t) return false;
  let gone = 0;
  for (let i = 0; i < 60; i++) {
    await new Promise((r) => setTimeout(r, 700));
    try {
      const x = await api('/api/tx/' + t.id); gone = 0;
      if (!x.pending) { if (!keys) return false; way(3, `${done} Final in block ${fmt(x.height)}.`, 'ok'); drawDone(t); refresh(); return true; }
    } catch (e) {
      if (i > 5 && /storage role|index|not kept/i.test(e.message)) break;
      if (/no transaction with/.test(e.message) && ++gone > 4) { say('m-act', 'It is no longer waiting: there are too many transactions, and others pay more. Nothing was taken from you. Send it again, with the fee of now.', 'bad'); refresh(); return false; }
    }
  }
  say('m-act', 'Sent, but no block has it yet. Look at your activity in a moment.'); refresh();
  return false;
}
const act2 = (f) => async (ev) => { try { await f(ev); } catch (e) { say('m-act', sentence(e.message), 'bad'); if (e.field) $(e.field).focus(); } };
const act = (f) => async () => { try { await f(); } catch (e) { say('m-act', sentence(e.message), 'bad'); if (e.field) $(e.field).focus(); } };

let looked = 0;
$('s-to').oninput = async () => {
  const a = clean('s-to'), n = ++looked;
  if (!a) { $('s-who').textContent = ''; return; }
  if (!isAddr(a)) { $('s-who').textContent = /^[0-9a-f]*$/.test(a) && a.length < 64 ? `${64 - a.length} characters are missing.` : notAddr(a); return; }
  $('s-who').innerHTML = mark(a, 24) + '<span>Looking it up…</span>';
  const known = await isKnown(a);
  if (n === looked) $('s-who').innerHTML = mark(a, 24) + `<span>${a === keys.address ? 'This is your own address.' : shared()[a] ? `Your shared wallet "${esc(shared()[a])}".` : known ? 'This address is in use on the chain.' : 'Nobody has used this address yet. Check it letter by letter.'}</span>`;
};
async function isKnown(a) {
  if (shared()[a]) return true;
  try { const x = await api('/api/account/' + a); return x.balance > 0 || x.nonce > 0 || x.has_pubkey || x.stake > 0; } catch { return true; }
}
const left = () => {
  const t = picked();
  if (t) {
    let text = `The network takes ${about()}${inCoins(tokenFee(t))} for it.`;
    try { const a = tokenAmount(t), r = BigInt(t.balance) - a; text = r < 0n ? `You have only ${units(t.balance, t.decimals)} ${tokenName(t)}.` : `The network takes ${about()}${inCoins(tokenFee(t))}. You keep ${units(r, t.decimals)} ${tokenName(t)}.`; } catch {}
    $('s-left').textContent = text; return;
  }
  try { const a = whole('s-amt'); const f = nowFee(MONEY.min_fee), r = acct.balance - a - f; $('s-left').textContent = r < 0 ? `That is more than you have. With the fee it needs ${money(a + f)}.` : `The network takes ${inCoins(f)}. You keep ${money(r)}.`; } catch { $('s-left').textContent = `The network takes ${inCoins(nowFee(MONEY.min_fee))} for each transaction.`; }
};
/** 12500 becomes 12,500 while it is typed; the cursor stays at its digit. */
function commas(i) {
  const raw = i.value, d = raw.replace(/[, ]/g, ''), m = /^(\d{1,20})(\.\d*)?$/.exec(d);
  if (!m) return;
  const before = raw.slice(0, i.selectionStart).replace(/[, ]/g, '').length, v = units(m[1].replace(/^0+(?=\d)/, ''), 0) + (m[2] || '');
  if (v === raw) return;
  i.value = v;
  let at = 0; for (let n = 0; n < before; at++) if (v[at] !== ',') n++;
  i.setSelectionRange(at, at);
}
for (const id of ['s-amt', 'd-amt', 'k-amt', 'c-amt']) $(id).addEventListener('input', () => commas($(id)));
$('s-amt').addEventListener('input', left);
$('b-max').onclick = () => { const t = picked(); if (t) { $('s-amt').value = units(t.balance, t.decimals); left(); } else if (acct) { $('s-amt').value = money(Math.max(0, acct.balance - nowFee(MONEY.min_fee))); left(); } };
$('b-send').onclick = act(async () => {
  const to = clean('s-to');
  if (!isAddr(to)) throw wrong('s-to', notAddr(to));
  if (picked()) return sendToken(picked(), to);
  const a = whole('s-amt'), known = await isKnown(to);
  const t = await send({type: 'transfer', to, amount: a}, `Send ${inCoins(a)}?`, [['Amount', money(a), true], ['To', party(to)]],
    {spends: a, warn: known ? '' : 'Nobody has used this address yet. If a letter is wrong, the coins are lost for good.', yes: 'Send it'});
  if (await settle(t, `You sent ${inCoins(a)}.`)) { $('s-to').value = $('s-amt').value = ''; $('s-who').textContent = ''; left(); }
});
/* ---------- tokens (contracts that follow QTS-1) ---------- */
let tokens = [], moves = [], paid = [], coin = null, tokenAge = 0, tokHtml = '';
const picked = () => coin && tokens.find((t) => t.address === coin);
/** What this browser was told about tokens: 1 keep it in the list, 0 leave it out. */
const kept = () => { try { return JSON.parse(store.get('qchain.tokens')) || {}; } catch { return {}; } };
const keep = (a, v) => { store.set('qchain.tokens', JSON.stringify({...kept(), [a]: v})); drawTokens(); };
/** In the list: what you signed for yourself or chose to keep. Anything else somebody sent you, perhaps with a false name. */
const trusted = (t, k = kept()) => (k[t.address] ?? (t.used_by_holder ? 1 : 0)) === 1;
/** For saying the fee before there is an address, and if the node tries nothing out. A transfer costs about 120,000 gas, and every call pays for the size of the contract. */
const tokenGas = (t) => (MONEY.decimals ? 2e5 + 40 * (t.code_bytes || 0) : 200000 + 16 * (t.code_bytes || 0) + 300000 <= 1e6 ? 1e6 : 2e6);
const about = () => (MONEY.decimals ? 'about ' : '');
const tokenFee = (t) => nowFee(gasFee(tokenGas(t)));
function tokenAmount(t, id = 's-amt') {
  const m = /^(\d*)(?:\.(\d*))?$/.exec($(id).value.replace(/[, ]/g, '')), d = t.decimals || 0, rest = m && (m[2] || '').replace(/0+$/, '');
  if (!m || !(m[1] || m[2])) throw wrong(id, `Enter how many ${tokenName(t)} you want to send.`);
  if (rest.length > d) throw wrong(id, d ? `${tokenName(t)} has at most ${plural(d, 'digit')} after the point.` : `${tokenName(t)} can only be sent in whole numbers.`);
  const n = BigInt((m[1] || '0') + rest.padEnd(d, '0'));
  if (!n) throw wrong(id, `Enter how many ${tokenName(t)} you want to send.`);
  return n;
}
async function loadTokens() {
  const me = keys.address; let l = [];
  try { l = (await api(`/api/account/${me}/tokens`)).tokens; } catch {} // a node without the index: only what was added by hand
  for (const [a, v] of Object.entries(kept())) if (v === 1 && isAddr(a) && !l.some((t) => t.address === a)) { try { l.push((await api(`/api/token/${a}?holder=${me}`)).token); } catch {} }
  let mv = [], pd = [];
  try { pd = (await api(`/api/account/${me}/contract-payments`)).payments; } catch {}
  try { mv = (await api(`/api/account/${me}/token-transfers`)).transfers; } catch {}
  if (!keys || keys.address !== me) return;
  tokens = l.filter((t) => t.balance !== null && t.balance !== undefined); moves = mv; paid = pd; tokenAge = Date.now();
  drawTokens();
}
const has = (t) => t.balance !== '0';
function drawTokens() {
  const k = kept(), mine = tokens.filter((t) => trusted(t, k)), other = tokens.filter((t) => has(t) && k[t.address] === undefined && !trusted(t, k));
  // the whole address where somebody has to decide by it
  const row = (t, all) => `${mark(t.address, 38, true)}<span class="grow"><b>${esc(tokenName(t))}</b><span class="sub" style="display:block">${t.name && t.symbol ? esc(t.name) : ''} ${all ? '' : `<span class="mono">${esc(short(t.address, 6, 4))}</span>`}</span></span><span class="amt">${units(t.balance, t.decimals)}</span>${all ? `<span class="mono break" style="flex:1 0 100%;font-size:14px">${esc(t.address)}</span>` : ''}`;
  const list = mine.map((t) => `<button type="button" class="row" data-tok="${esc(t.address)}" title="${esc(t.address)}">${row(t)}</button>`).join('') || '<div class="muted">None yet. A token is money or a voucher that somebody issues with a contract.</div>';
  const twin = (t) => t.symbol && mine.some((x) => x.symbol === t.symbol);
  const fresh = other.map((t) => `<div style="flex-wrap:wrap">${row(t, true)}${twin(t) ? '<span class="tag bad">Not the one you know: only the name is the same</span>' : ''}<span class="btns"><button type="button" class="btn small" data-keep="${esc(t.address)}">Keep</button><button type="button" class="btn small" data-drop="${esc(t.address)}">Hide</button></span></div>`).join('');
  const have = mine.filter(has);
  if (!picked() || !trusted(picked(), k)) coin = null;
  const chip = (a, inner) => `<button type="button" data-what="${esc(a)}" aria-pressed="${a === (coin || '')}"${a === (coin || '') ? ' class="on"' : ''}>${inner}</button>`;
  const what = have.length ? chip('', '<b>Coins</b>') + have.map((t) => chip(t.address, `${mark(t.address, 30, true)}<b>${esc(tokenName(t))}</b><span class="many">${units(t.balance, t.decimals)}</span>`)).join('') : '';
  const html = list + fresh + what;
  if (html === tokHtml) return;
  tokHtml = html;
  const at = document.activeElement && (document.activeElement.dataset.what ?? null); // the choice made with the keyboard keeps the cursor
  $('tok-list').innerHTML = list; $('tok-new-list').innerHTML = fresh; $('s-what').innerHTML = what;
  if (at !== null) { const b = $('s-what').querySelector(`[data-what="${CSS.escape(at)}"]`); if (b) b.focus(); }
  $('tok-new').classList.toggle('hide', !other.length); $('tok-new-n').textContent = `${plural(other.length, 'token')} new to you`;
  $('s-what').classList.toggle('hide', !what);
  unit();
}
function unit() {
  const t = picked();
  $('s-unit').textContent = t ? `How many ${tokenName(t)}?` : 'How many coins?';
  left();
}
function pick(a) { if ((coin || '') === a) return; coin = a || null; $('s-amt').value = ''; drawTokens(); unit(); }
$('s-what').onclick = (e) => { const b = e.target.closest('[data-what]'); if (b) pick(b.dataset.what); };
$('tok-list').onclick = (e) => { const b = e.target.closest('[data-tok]'); if (!b) return; tab('send'); const t = tokens.find((x) => x.address === b.dataset.tok); if (t && has(t)) pick(t.address); else say('m-act', `You have no ${tokenName(t)} to send.`); $('s-to').focus(); };
$('tok-new').onclick = (e) => { const b = e.target.closest('[data-keep],[data-drop]'); if (b) keep(b.dataset.keep || b.dataset.drop, b.dataset.keep ? 1 : 0); };
$('tok-a').onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); $('b-tok').click(); } };
$('b-tok').onclick = async () => {
  const a = clean('tok-a');
  try {
    if (!isAddr(a)) throw new Error(notAddr(a, 'The contract address'));
    const {token: t} = await api(`/api/token/${a}?holder=${keys.address}`);
    if (t.balance === null) throw new Error('This contract does not answer like a token.');
    keep(a, 1); await loadTokens(); $('tok-a').value = '';
    const same = tokens.some((x) => x.address !== a && t.symbol && x.symbol === t.symbol);
    say('m-tok', `${tokenName(t)} is in your list.${same ? ` Careful: you have another token that is also called ${t.symbol}.` : ''}`, same ? '' : 'ok');
  } catch (e) { say('m-tok', sentence(e.message), 'bad'); }
};
async function sendToken(t, to) {
  const n = tokenAmount(t), name = tokenName(t), amount = `${units(n, t.decimals)} ${name}`;
  if (n > BigInt(t.balance)) throw wrong('s-amt', `You have only ${units(t.balance, t.decimals)} ${name}.`);
  if (to === t.address) throw wrong('s-to', 'This is the address of the token itself. Tokens sent there would be lost.');
  const [known, con] = await Promise.all([isKnown(to), api('/api/contract/' + to).catch(() => null)]);
  const twin = tokens.some((x) => x.address !== t.address && t.symbol && x.symbol === t.symbol);
  const warn = [shared()[to] ? '' : con ? 'This address is a contract. If it was not made to send tokens on, they are lost for good.' : !known && 'Nobody has used this address yet. If a letter is wrong, the tokens are lost for good.',
    twin && `You have two tokens called ${t.symbol}. Compare the token contract above with the one you mean.`].filter(Boolean).join(' ');
  const gas = tokenGas(t), fee = gasFee(gas);
  const x = await send({type: 'call', contract: t.address, method: 'transfer', input: Q.encodeArgs(['addr:' + to, 'u64:' + n]), amount: 0, gas}, `Send ${amount}?`,
    [['Amount', esc(amount), true], ['To', party(to)], ['Token contract', party(t.address, true)]], {fee, warn, yes: 'Send it', to});
  if (await outcome(x, () => `You sent ${amount}.`, 'The token did not move')) { $('s-to').value = $('s-amt').value = ''; $('s-who').textContent = ''; left(); }
}
/** Wait for what a contract made of the transaction, and say it. True if it was done. */
async function outcome(x, good, bad) {
  if (!x) return false;
  for (let i = 0; i < 60; i++) {
    await new Promise((r) => setTimeout(r, 700));
    let r; try { r = await api('/api/receipt/' + x.id); } catch { continue; }
    if (!keys) return false;
    if (!r.ok) say('m-act', `${bad}: ${r.error.replace(/^abort: /, '')}. Only the fee was paid.`, 'bad');
    else { way(3, `${good(r)} Final in block ${fmt(r.height)}.`, 'ok'); drawDone(x); }
    await loadTokens(); refresh(); return r.ok;
  }
  say('m-act', 'Sent, but no block has it yet. Look at your activity in a moment.'); refresh();
  return false;
}
/** The validator whose card is picked. */
const chosen = () => { const x = document.querySelector('#d-val input:checked'); return x ? x.value : ''; };
const simple = (button, input, type, title, done, spends, warn) => {
  $(button).onclick = act(async () => {
    const a = whole(input), v = chosen(), d = type.endsWith('delegate');
    if (d && !v) throw new Error('There is no validator to choose.');
    const t = await send({type, amount: a, ...(d ? {validator: v} : {})}, title(inCoins(a)), [['Amount', money(a), true], d && ['Validator', party(v)], /^un/.test(type) && ['They come back', `after ${MONEY.unbonding}, without earning until then`]], {spends: spends ? a : 0, warn});
    if (await settle(t, done(inCoins(a)))) $(input).value = '';
  });
};
simple('b-stake', 'k-amt', 'stake', (c) => `Stake ${c}?`, (c) => `${c} staked.`, true, 'If a node with this key signs two different blocks, the whole stake is lost.');
simple('b-unstake', 'k-amt', 'unstake', (c) => `Take out ${c}?`, (c) => `${c} come back after ${MONEY.unbonding}.`, false);
simple('b-deleg', 'd-amt', 'delegate', (c) => `Delegate ${c}?`, (c) => `${c} delegated.`, true);
simple('b-undeleg', 'd-amt', 'undelegate', (c) => `Take back ${c}?`, (c) => `${c} come back after ${MONEY.unbonding}.`, false);
$('b-claim').onclick = act(async () => {
  const v = chosen(); if (!v) throw new Error('There is no validator to choose.');
  settle(await send({type: 'claim', validator: v}, 'Collect your earnings?', [['From validator', party(v)]]), 'Earnings collected.');
});
$('b-faucet').onclick = async () => {
  try {
    if (FILE) { open(`${NODE}/#/faucet/${keys.address}`, '_blank', 'noopener'); return say('m-top', 'The page of the node opens: ask for the coins there. A file cannot do it for you.'); }
    say('m-top', 'Asking for coins…');
    const r = await api('/api/faucet', {method: 'POST', body: JSON.stringify({address: keys.address})});
    say('m-top', `${money(r.amount)} test coins are on their way.`, 'ok');
    const before = acct ? acct.balance : 0;
    for (let i = 0; i < 40 && keys; i++) {
      await new Promise((x) => setTimeout(x, 800)); await refresh();
      if (acct && acct.balance > before) { say('m-top', `${money(r.amount)} test coins have arrived.`, 'ok'); break; }
    }
  } catch (e) { say('m-top', sentence(e.message), 'bad'); }
};

/* ---------- contracts ---------- */
const answer = (h, t) => !h ? 'nothing' : (h.length === 16 ? BigInt.asUintN(64, BigInt('0x' + h.match(/../g).reverse().join(''))).toLocaleString('en-US') + ' ' : '') + (t ? `“${t}” ` : '') + `(0x${h})`;
const cAddr = () => { const a = clean('c-addr'); if (!isAddr(a)) throw wrong('c-addr', notAddr(a, 'The contract address')); return a; };
const cArgs = () => Q.encodeArgs($('c-args').value.split('\n'));
/** What is written in the field, or 0: then a trial decides, or for a file its size. */
const cGas = () => { const g = Number($('c-gas').value.replace(/[, ]/g, '')); if (!g && !$('c-gas').value.trim()) return 0; if (!Number.isSafeInteger(g) || g <= 0 || g > Q.MAX_TX_GAS) throw wrong('c-gas', 'Gas must be a number from 1 to ' + fmt(Q.MAX_TX_GAS) + '.'); return g; };
const toHex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
async function wasm(id) {
  const f = $(id).files[0]; if (!f) throw wrong(id, 'Choose a .wasm file first.');
  const code = new Uint8Array(await f.arrayBuffer());
  if (code.length > 65536) throw new Error('The file is too big: a contract may have 64 KB.');
  return [f.name, code];
}
async function receipt(t, label, m) {
  if (!t) return;
  for (let i = 0; i < 45; i++) {
    await new Promise((r) => setTimeout(r, 800));
    let r; try { r = await api('/api/receipt/' + t.id); } catch { continue; }
    const by = r.ok && m && r.return && About.rows(m.returns, r.return);
    if (!r.ok) say('m-act', `${label} failed: ${r.error}. Only the fee was paid.`, 'bad');
    else way(3, `${label} succeeded.${r.contract ? ` Contract address: ${r.contract}.` : ''}${r.return && !by ? ` Answer: ${answer(r.return, r.return_text)}.` : ''}${r.events.length ? ` Events: ${r.events.map((e) => e.topic_text || e.topic).join(', ')}.` : ''}`, 'ok');
    if (by) $('m-act').insertAdjacentHTML('beforeend', `<div>${by.map(([k, v]) => `${k}: ${v}`).join('. ')}</div>`);
    return refresh();
  }
  say('m-act', label + ': no result yet. Look at your activity in a moment.');
}
const gasRow = (g) => ['Gas', fmt(g)];
/* A contract that describes itself gets a form for each method; everything can still be written by hand. */
let says = null; // {address, about} of the contract in the address field
const formMethod = () => (says && !$('c-hand').open && says.address === clean('c-addr') ? About.method(says.about, $('c-pick').value) : null);
function drawMethod() {
  const m = formMethod();
  $('c-coins').classList.toggle('hide', !!m && !m.coins);
  if (m && !m.coins) $('c-amt').value = '';
  $('b-call').classList.toggle('hide', !!m && !m.writes);
  $('b-view').classList.toggle('hide', !!m && m.writes);
  $('b-view').classList.toggle('go', !!m && !m.writes);
  if (says) $('c-pick').closest('label').nextElementSibling.classList.toggle('hide', !m);
  if (m && $('c-fields').dataset.m !== m.name) { $('c-fields').dataset.m = m.name; $('c-fields').innerHTML = `${m.text ? `<p class="hint">${esc(m.text)}</p>` : ''}${About.inputs(m, 'cf-')}`; say('m-act', ''); }
}
async function askAbout(pick) {
  const a = clean('c-addr'), box = $('c-about');
  if (says && says.address === a && !pick) return;
  says = null; let c = null;
  if (isAddr(a)) try { c = await api('/api/contract/' + a); } catch {}
  if (clean('c-addr') !== a) return; // typed on meanwhile
  const ms = c && c.about ? c.about.methods.filter((m) => m.name !== 'init' && m.name !== 'migrate') : [];
  box.classList.toggle('hide', !ms.length); $('c-hand').open = !ms.length;
  if (ms.length) {
    says = {address: a, about: c.about};
    const group = (label, l) => (l.length ? `<optgroup label="${label}">${l.map((m) => `<option value="${esc(m.name)}">${esc(About.plain(m.name))}</option>`).join('')}</optgroup>` : '');
    box.innerHTML = `${c.about.text ? `<p>${esc(c.about.text)}</p>` : ''}<p class="hint">${c.known ? `This is the example <span class="mono">${esc(c.known.name)}</span> from qchain's own repository, with exactly that code` : "These are the contract's own words. Nobody has checked them"}${c.admin ? `, and ${short(c.admin)} can replace its code` : ''}.</p>
      <label>What to do<select id="c-pick">${group('Change something', ms.filter((m) => m.writes))}${group('Look something up, free', ms.filter((m) => !m.writes))}</select></label><div class="stack-in" id="c-fields"></div>`;
    if (pick && About.method(c.about, pick)) $('c-pick').value = pick;
    $('c-pick').onchange = drawMethod;
  } else box.innerHTML = '';
  drawMethod();
}
$('c-addr').addEventListener('input', () => askAbout());
$('c-addr').addEventListener('change', () => askAbout());
$('c-hand').addEventListener('toggle', drawMethod);
/** The method, its input and how to show it, from the form or from the fields for writing by hand. */
function cAsk() {
  const m = formMethod();
  if (!m) return {method: $('c-meth').value.trim(), input: cArgs(), rows: [$('c-args').value.trim() && ['Values', `<span class="mono">${esc($('c-args').value.trim())}</span>`]]};
  const hex = About.gather(m, 'cf-');
  return {m, method: m.name, input: Uint8Array.from(hex.match(/../g) || [], (x) => parseInt(x, 16)), rows: About.rows(m.args, hex, {link: (a) => party(a)}) || []};
}
const answered = (m, hex, text) => { const r = m && hex && About.rows(m.returns, hex); return r ? r.map(([k, v]) => `${k}: ${v}`).join('. ') : esc(answer(hex, text)); };
$('b-view').onclick = act(async () => {
  const c = cAddr(), q = cAsk();
  if (!q.method) throw wrong('c-meth', 'Which method? Contracts name them, for example transfer.');
  const r = await api('/api/view', {method: 'POST', body: JSON.stringify({contract: c, method: q.method, input: toHex(q.input), caller: keys.address})});
  say('m-act', r.ok ? 'Answer: ' + answer(r.return, r.return_text) : 'Failed: ' + r.error, r.ok ? 'ok' : 'bad');
  if (r.ok && q.m) $('m-act').innerHTML = answered(q.m, r.return, r.return_text);
});
$('b-call').onclick = act(async () => {
  const c = cAddr(), {m, method, input, rows} = cAsk(), own = cGas(), g = own || (MONEY.decimals ? 4e6 : 2e6), a = whole('c-amt', true);
  if (!method) throw wrong('c-meth', 'Which method? Contracts name them, for example transfer.');
  receipt(await send({type: 'call', contract: c, method, input, amount: a, gas: g}, `Call ${method}?`, [a && ['Coins sent along', money(a), true], ['Contract', party(c, true)], ...rows, own && gasRow(own)], {fee: gasFee(g), spends: a, exact: !!own}), `Call of ${method}`, m);
});
/** For a file: the same rule as the command line's. */
const fileGas = (code) => cGas() || Math.ceil(Math.max(2e6, 6e5 + 120 * code.length) / 1e6) * 1e6;
$('b-deploy').onclick = act(async () => {
  const [name, code] = await wasm('c-wasm'), g = fileGas(code), mine = $('c-upg').checked;
  const t = await send({type: 'deploy', code, input: cArgs(), gas: g, admin: mine ? keys.address : null}, 'Put this contract on the chain?', [['File', esc(name)], ['Size', fmt(code.length) + ' bytes'], ['Code can change', mine ? 'yes, by you' : 'never'], gasRow(g), depositRow()], {fee: gasFee(g)});
  if (t) { $('c-addr').value = Q.contractAddress(keys.address, t.nonce); receipt(t, 'Deploy of ' + name).then(() => askAbout()); }
});
async function mustBeAdmin(c) {
  const i = await api('/api/contract/' + c);
  if (i.admin !== keys.address) throw new Error(i.admin ? `Not possible: only its admin can do this, and that is ${short(i.admin)}.` : 'Not possible: this contract is immutable, it has no admin.');
}
$('b-upgrade').onclick = act(async () => {
  const c = cAddr(), [name, code] = await wasm('u-wasm'), g = fileGas(code); await mustBeAdmin(c);
  receipt(await send({type: 'upgrade', contract: c, code, input: cArgs(), gas: g}, 'Replace the code?', [['Contract', party(c, true)], ['New file', esc(name)], ['Size', fmt(code.length) + ' bytes'], gasRow(g), depositRow()], {fee: gasFee(g)}), 'Upgrade to ' + name);
});
$('b-setadmin').onclick = act(async () => {
  const c = cAddr(), a = clean('u-admin'); if (!isAddr(a)) throw wrong('u-admin', notAddr(a, 'The new admin\'s address'));
  await mustBeAdmin(c);
  settle(await send({type: 'set_admin', contract: c, admin: a}, 'Hand over this contract?', [['Contract', party(c, true)], ['New admin', party(a)]], {warn: 'After this you can no longer change the contract. Only the new admin can.'}), 'The contract has a new admin.');
});
$('b-dropadmin').onclick = act(async () => {
  const c = cAddr(); await mustBeAdmin(c);
  settle(await send({type: 'set_admin', contract: c, admin: null}, 'Freeze the code for good?', [['Contract', party(c, true)]], {warn: 'Nobody, you included, will ever be able to change this contract again.', yes: 'Freeze it'}), 'The code can never change again.');
});

/* ---------- the account ---------- */
/** The last few addresses this wallet paid, newest first. */
let people = '';
function drawKnown(h) {
  const me = keys.address, l = [...new Set(h.filter((t) => t.from === me && (t.kind.type === 'transfer' || (t.signed && t.ok)) && t.kind.to !== me && t.kind.to !== NOBODY).map((t) => t.kind.to))].slice(0, 4), now = clean('s-to');
  const html = l.map((a) => `<button type="button" data-to="${esc(a)}" title="${esc(a)}"${a === now ? ' class="on"' : ''}>${mark(a, 30)}${esc(short(a, 6, 4))}</button>`).join('');
  if (html !== people) $('s-known').innerHTML = people = html;
}
$('s-known').onclick = (e) => { const b = e.target.closest('[data-to]'); if (!b) return; $('s-to').value = b.dataset.to; $('s-to').dispatchEvent(new Event('input')); $('s-amt').focus(); };
$('s-to').addEventListener('input', () => { people = ''; for (const b of $('s-known').children) b.classList.toggle('on', b.dataset.to === clean('s-to')); });
/** The balance runs to its new value, so that a change is seen. */
let shownBal = null, balRun = 0;
function drawBal(n) {
  const from = shownBal; shownBal = n; cancelAnimationFrame(balRun);
  if (from === null || from === n || matchMedia('(prefers-reduced-motion: reduce)').matches || document.hidden) { $('bal').textContent = money(n); return; }
  const t0 = performance.now(), step = (t) => { const k = Math.min(1, (t - t0) / 600), e = 1 - (1 - k) ** 3; $('bal').textContent = money(k < 1 ? Math.round((from + (n - from) * e) / MONEY.coin) * MONEY.coin : n); if (k < 1) balRun = requestAnimationFrame(step); };
  balRun = requestAnimationFrame(step);
}
const dayOf = (ms) => { const d = new Date(ms), n = new Date(), y = new Date(n - 864e5); return d.toDateString() === n.toDateString() ? 'Today' : d.toDateString() === y.toDateString() ? 'Yesterday' : d.toLocaleDateString('en-GB', {weekday: 'long', day: 'numeric', month: 'long', year: d.getFullYear() === n.getFullYear() ? undefined : 'numeric'}); };
const WHAT = {stake: 'Staked', unstake: 'Taken out of stake', delegate: 'Delegated', undelegate: 'Taken back', claim_rewards: 'Earnings collected', deploy: 'Contract deployed', upgrade: 'Contract replaced', set_admin: 'Contract admin changed', unjail: 'Asked to validate again', set_commission: 'Commission changed'};
/** The list with movements of tokens in it: they replace the calls that made them, and those others made are put in. */
function withTokens(h) {
  const me = keys.address, mine = new Map(h.map((t) => [t.id, t])), k = kept(), out = [], gone = new Set();
  for (const m of moves) {
    const t = tokens.find((x) => x.address === m.token), ok = t && trusted(t, k), own = mine.get(m.tx), signed = own && own.from === me;
    if (k[m.token] === 0 || (!ok && (m.from === me || !t))) continue; // a contract can say anything, also that you sent something
    out.push({id: m.tx, time: m.time, height: m.height, from: m.from, kind: {type: 'token', to: m.to}, move: m, token: t, ok, signed});
    if (own) gone.add(m.tx);
  }
  for (const m of paid) if (m.to === me) { out.push({id: m.tx, time: m.time, height: m.height, from: m.from, kind: {type: 'paid', to: me}, coins: m}); if (mine.has(m.tx)) gone.add(m.tx); }
  return out.length ? [...h.filter((t) => !gone.has(t.id)), ...out].sort((a, b) => b.height - a.height) : h;
}
/** Coins a contract paid to this wallet: out of a shared wallet, a time lock. */
const paidRow = (t) => `<div>${mark(t.from, 38, true)}<div class="grow"><a${FILE && ' target="_blank" rel="noreferrer"'} href="${NODE}/#/tx/${esc(t.id)}">Received</a><div class="sub">from ${shared()[t.from] ? esc(shared()[t.from]) : `the contract <span class="mono">${esc(short(t.from))}</span>`}</div></div><div><div class="amt in">+${money(t.coins.amount)}</div><div class="sub" style="text-align:right">${esc(ago(t.time))}</div></div></div>`;
function tokenRow(t) {
  const me = keys.address, {from, to, amount} = t.move, out = from === me, self = out && to === me, other = out ? to : from, none = other === NOBODY;
  const title = self ? 'To yourself' : out ? (none ? 'Destroyed' : 'Sent') : none ? 'Newly made for you' : 'Received';
  return `<div>${mark(none || self ? t.move.token : other, 38, none)}<div class="grow"><a${FILE && ' target="_blank" rel="noreferrer"'} href="${NODE}/#/tx/${esc(t.id)}">${esc(title)}</a><div class="sub">${none || self ? `block ${fmt(t.height)}` : `${out ? 'to' : 'from'} <span class="mono">${esc(short(other))}</span>`}</div></div><div><div class="amt${out ? '' : ' in'}">${self ? '' : out ? '−' : '+'}${units(amount, t.token.decimals)} ${esc(tokenName(t.token))}</div><div class="sub" style="text-align:right">${t.ok ? esc(ago(t.time)) : 'a token new to you'}</div></div></div>`;
}
async function activity() {
  let h; const me = keys.address;
  try { h = await api('/api/account/' + me + '/txs'); } catch { $('hist').innerHTML = '<div class="muted">This node does not keep a list of transactions.</div>'; return; }
  if (!keys) return;
  h = withTokens(h);
  drawKnown(h);
  let day = '';
  $('hist').innerHTML = h.length ? h.slice(0, 25).map((t) => {
    if (t.coins) { const d = dayOf(t.time), top = d !== day ? `<div class="day">${esc(d)}</div>` : ''; day = d; return top + paidRow(t); }
    if (t.move) { const d = dayOf(t.time), top = d !== day ? `<div class="day">${esc(d)}</div>` : ''; day = d; return top + tokenRow(t); }
    const d = dayOf(t.time), top = d !== day ? `<div class="day">${esc(d)}</div>` : ''; day = d;
    const k = t.kind, to = k.to || k.validator, from = t.from === me, self = from && to === me, pay = k.type === 'transfer';
    const other = from ? to : t.from, title = pay ? (self ? 'To yourself' : from ? 'Sent' : 'Received') : k.type === 'call' ? (shared()[k.to] ? `${SHARED_WHAT[k.method] || 'Called ' + k.method}: ${shared()[k.to]}` : callName(k)) : WHAT[k.type] || k.type;
    const amt = k.amount && k.type !== 'set_commission' ? (pay && !self ? (from ? '−' : '+') : '') + money(k.amount) : '';
    return `${top}<div>${mark(other || me, 38, ['call', 'deploy', 'upgrade', 'set_admin'].includes(k.type))}<div class="grow"><a${FILE && ' target="_blank" rel="noreferrer"'} href="${NODE}/#/tx/${esc(t.id)}">${esc(title)}</a><div class="sub">${other && !self ? `${from ? 'to' : 'from'} <span class="mono">${esc(short(other))}</span>` : `block ${fmt(t.height)}`}</div></div><div><div class="amt${pay && !from ? ' in' : ''}">${amt}</div><div class="sub" style="text-align:right">${esc(ago(t.time))}</div></div></div>`;
  }).join('') : '<div class="muted">Nothing yet. Your payments will be listed here.</div>';
}
async function refresh(strict) {
  if (!keys) return;
  try {
    const a = await api('/api/account/' + keys.address);
    if (!keys) return;
    acct = a; MONEY.price = a.price || 1000;
    drawBal(a.balance);
    const given = sum(a.delegations), back = sum(a.unbonding), earned = a.delegations.reduce((x, d) => x + (d.unclaimed_rewards || 0), 0);
    drawMine();
    $('locked').innerHTML = [a.stake && `${money(a.stake)} staked`, given && `${money(given)} delegated`, earned && `${money(earned)} to collect`, back && `${money(back)} on their way back`, a.pending && plural(a.pending, 'transaction') + ' waiting'].filter(Boolean).map((x) => `<div>${x}</div>`).join('');
    if ($('m-top').textContent.startsWith('No answer')) say('m-top', '');
    if (!strict && !$('t-shared').classList.contains('hide')) loadGroup();
    if (!strict && !$('t-swap').classList.contains('hide')) { drawKinds(); loadPool(); }
    if (!strict) { if (Date.now() - tokenAge > 12000) await loadTokens(); activity(); }
  } catch (e) { if (strict) throw e; say('m-top', 'No answer from this node: ' + e.message, 'bad'); }
}
/** Active validators as cards: who, how much it keeps of the earnings, how much is staked, and what this wallet has there. */
async function loadVals() {
  try {
    const v = await api('/api/validators'), was = chosen();
    const l = v.validators.slice().sort((a, b) => b.stake - a.stake || (a.address < b.address ? -1 : 1)).map((x, i) => [x, i + 1]).filter(([x]) => x.status === 'active');
    $('d-val').innerHTML = l.map(([x, n], i) => `<label><input type="radio" name="d-val" value="${esc(x.address)}"${(was ? x.address === was : i === 0) ? ' checked' : ''}>${mark(x.address, 42)}
      <span><b>Validator ${n}</b><small>${money(x.stake)} staked, keeps ${x.commission_bps / 100}% of the earnings${x.pending_commission ? `, ${x.pending_commission.bps / 100}% ${until(x.pending_commission, 'from').replace(/^at/, 'from')}` : ''}</small></span><span class="r" data-mine="${esc(x.address)}"></span></label>`).join('');
    drawMine();
  } catch {}
}
function drawMine() {
  for (const e of document.querySelectorAll('[data-mine]')) {
    const d = acct && acct.delegations.find((x) => x.validator === e.dataset.mine);
    e.classList.toggle('mine', !!d);
    e.innerHTML = d ? `<b>${money(d.amount)}</b><small>${d.unclaimed_rewards ? `earned ${money(d.unclaimed_rewards)}` : 'yours'}</small>` : '';
  }
}
/* ---------- a wallet file and its node ---------- */
/** How the coins of a network are counted, by its rules. A node that says something else would make somebody sign another amount than he reads. */
const COUNTS = {coin: [1, 1e6], decimals: [0, 6], min_fee: [1, 1e5], gas_per_unit: [1e6, 1]};
const network = () => { try { return JSON.parse(store.get('qchain.network')); } catch { return null; } };
/** Why this wallet file does not work with what a node says about itself; nothing if it does. */
function strange(s) {
  if (![1, 2, 3, 5].includes(s.protocol)) return s.protocol ? `This network has rules (protocol ${s.protocol}) that this wallet file does not know. A newer file may.` : 'This node is too old for a wallet file. It needs qchain 0.33 or later.';
  for (const k in COUNTS) if (s[k] !== COUNTS[k][s.protocol >= 5 ? 1 : 0]) return 'This node counts coins in another way than its network does. Do not use it.';
  const was = network();
  return was && (was.chain !== s.chain_id || was.protocol !== s.protocol) ? `This node is on another network (${s.chain_id}) than the one you chose (${was.chain}). Your coins there are not the same coins.` : '';
}
/** Is the node chosen? If not, it is asked for. */
async function known() {
  const n = nodeOf(store.get('qchain.node') || '');
  if (!n || !network()) { askNode(); return false; }
  setNode(n); return true;
}
function askNode(why = '') {
  clearInterval(timer); show('node'); $('n-url').value = store.get('qchain.node') || ''; say('m-node', why, 'bad'); $('b-connect').textContent = 'Connect'; other = null; $('n-url').focus();
}
let other = null; // the network that the button now says yes to
$('n-url').oninput = () => { other = null; $('b-connect').textContent = 'Connect'; };
$('b-connect').onclick = async () => {
  const n = nodeOf($('n-url').value); if (!n) return say('m-node', 'This is not an address of a node. It looks like https://node.example or http://127.0.0.1:8080.', 'bad');
  say('m-node', 'Asking the node…'); setNode(n);
  let s; try { s = await api('/api/status'); } catch (e) { return say('m-node', sentence(e.message), 'bad'); }
  if (!keys) return;
  const same = other && other.chain === s.chain_id && other.protocol === s.protocol, was = network();
  if (same) store.del('qchain.network');
  const why = strange(s);
  if (why) {
    if (same) store.set('qchain.network', JSON.stringify(was)); // it is strange in more than the network
    say('m-node', why, 'bad');
    if (was && [1, 2, 3, 5].includes(s.protocol) && /another network/.test(why)) { other = {chain: s.chain_id, protocol: s.protocol}; $('b-connect').textContent = `Use network ${s.chain_id}`; }
    return;
  }
  store.set('qchain.node', n); store.set('qchain.network', JSON.stringify({chain: s.chain_id, protocol: s.protocol}));
  say('m-node', ''); enter().catch((e) => askNode(sentence(e.message)));
};
$('n-url').onkeydown = (e) => { if (e.key === 'Enter') $('b-connect').click(); };
$('b-node').onclick = () => askNode();
if (FILE) $('file-v').textContent = ` Wallet file ${FILE}.`;

async function enter() {
  keys = Q.keysFromSeed(seed); const a = keys.address; tokenAge = 0;
  let first = null;
  if (FILE) {
    if (!await known()) return;
    try { first = await api('/api/status'); } catch (e) { return askNode(sentence(e.message)); }
    const why = strange(first); if (why) return askNode(why);
  }
$('field').innerHTML = mark(a, 290);
  const shown = Q.withCheck(a); // what is handed out has the capitals that show a typing mistake
  $('addr-short').textContent = short(a, 8, 6); $('me-copy').innerHTML = copyBtn(shown, 'Copy address');
  $('addr').textContent = shown; $('addr-copy').innerHTML = `<button type="button" class="btn" data-copy="${shown}">Copy address</button>`; $('qr').innerHTML = qrSvg(shown); const pk = toHex(keys.publicKey); $('pk').textContent = pk; $('pk-copy').innerHTML = `<button type="button" class="btn" data-copy="${pk}">Copy public key</button>`;
  $('more').dataset.at = '/#/address/' + a; setNode(NODE); say('m-top', '');
  const link = /^#shared-([0-9a-f]{64})$/.exec(location.hash);
  const app = /^#(pool|items)-([0-9a-f]{64})$/.exec(location.hash);
  const con = /^#contract-([0-9a-f]{64})(?:-([a-z0-9_]+))?$/.exec(location.hash);
  tab(link ? 'shared' : app ? (app[1] === 'pool' ? 'swap' : 'items') : con ? 'contract' : TABS.includes(location.hash.slice(1)) ? location.hash.slice(1) : 'send');
  if (link && !shared()[link[1]]) { $('g-add').open = true; $('g-addr').value = link[1]; }
  if (app && !(app[1] === 'pool' ? pools() : colls()).includes(app[2])) { const w = app[1] === 'pool' ? 'w' : 'o'; $(w + '-add').open = true; $(w + '-in').value = app[2]; }
  if (con) { $('c-addr').value = con[1]; askAbout(con[2] || true); }
  const s = first || await api('/api/status');
  chainId = s.chain_id; setMoney(s); $('k-wait').textContent = MONEY.unbonding;
  $('b-faucet').classList.toggle('hide', !s.faucet); if (s.faucet) $('b-faucet').textContent = `Get ${money(s.faucet.amount)} free test coins`;
  show('main'); lastUse = Date.now();
  await Promise.all([refresh(), loadVals()]);
  clearInterval(timer); timer = setInterval(() => { if (!document.hidden) refresh(); }, 4000);
}

/* ---------- QR code: version 5, error correction M, bytes. Exactly what a 64-character address needs. ---------- */
function qrModules(text) {
  const N = 37, data = new TextEncoder().encode(text);
  if (data.length > 84) throw new Error('too long for this QR code');
  // 86 bytes of data in two blocks of 43, 24 bytes of error correction for each
  let bits = '0100' + data.length.toString(2).padStart(8, '0') + Array.from(data, (b) => b.toString(2).padStart(8, '0')).join('') + '0000';
  bits = bits.slice(0, 688); bits = bits.padEnd(Math.ceil(bits.length / 8) * 8, '0');
  const bytes = bits.match(/.{8}/g).map((b) => parseInt(b, 2));
  for (let i = 0; bytes.length < 86; i++) bytes.push(i % 2 ? 17 : 236);
  const exp = [], log = [];
  for (let i = 0, x = 1; i < 255; i++) { exp[i] = x; log[x] = i; x <<= 1; if (x > 255) x ^= 285; }
  const mul = (a, b) => a && b ? exp[(log[a] + log[b]) % 255] : 0;
  let gen = [1];
  for (let i = 0; i < 24; i++) { const g = Array(gen.length + 1).fill(0); gen.forEach((c, j) => { g[j] ^= c; g[j + 1] ^= mul(c, exp[i]); }); gen = g; }
  const ecc = (d) => { const r = [...d, ...Array(24).fill(0)]; for (let i = 0; i < d.length; i++) { const f = r[i]; if (f) gen.forEach((c, j) => { r[i + j] ^= mul(c, f); }); } return r.slice(d.length); };
  const blocks = [bytes.slice(0, 43), bytes.slice(43)], checks = blocks.map(ecc), out = [];
  for (let i = 0; i < 43; i++) blocks.forEach((b) => out.push(b[i]));
  for (let i = 0; i < 24; i++) checks.forEach((b) => out.push(b[i]));
  const m = Array.from({length: N}, () => Array(N).fill(null)), set = (y, x, v) => { if (y >= 0 && x >= 0 && y < N && x < N) m[y][x] = v ? 1 : 0; };
  for (const [cy, cx] of [[3, 3], [3, N - 4], [N - 4, 3]]) for (let y = -4; y <= 4; y++) for (let x = -4; x <= 4; x++) { const d = Math.max(Math.abs(y), Math.abs(x)); set(cy + y, cx + x, d !== 2 && d !== 4); }
  for (let y = -2; y <= 2; y++) for (let x = -2; x <= 2; x++) set(30 + y, 30 + x, Math.max(Math.abs(y), Math.abs(x)) !== 1);
  for (let i = 8; i < N - 8; i++) { set(6, i, i % 2 === 0); set(i, 6, i % 2 === 0); }
  // format: level M (00), mask 0
  let f = 0; for (let i = 0, d = f << 10; i < 1; i++) { for (let b = 14; b >= 10; b--) if (d >> b & 1) d ^= 1335 << (b - 10); f = d; }
  f ^= 21522;
  const bit = (i) => f >> i & 1;
  for (let i = 0; i < 6; i++) set(i, 8, bit(i));
  set(7, 8, bit(6)); set(8, 8, bit(7)); set(8, 7, bit(8));
  for (let i = 9; i < 15; i++) set(8, 14 - i, bit(i));
  for (let i = 0; i < 8; i++) set(8, N - 1 - i, bit(i));
  for (let i = 8; i < 15; i++) set(N - 15 + i, 8, bit(i));
  set(N - 8, 8, 1);
  let i = 0;
  for (let x = N - 1, up = true; x > 0; x -= 2, up = !up) {
    if (x === 6) x--;
    for (let k = 0; k < N; k++) for (const c of [x, x - 1]) {
      const y = up ? N - 1 - k : k;
      if (m[y][c] !== null) continue;
      const v = i < out.length * 8 ? out[i >> 3] >> (7 - (i & 7)) & 1 : 0; i++;
      m[y][c] = v ^ ((y + c) % 2 === 0 ? 1 : 0);
    }
  }
  return m;
}
function qrSvg(text) {
  const m = qrModules(text); let d = '';
  m.forEach((r, y) => r.forEach((v, x) => { if (v) d += `M${x} ${y}h1v1h-1z`; }));
  return `<svg viewBox="0 0 37 37" shape-rendering="crispEdges" role="img" aria-label="QR code of your address"><path fill="#0a2a2f" d="${d}"/></svg>`;
}
/* the first page: stones of random addresses */
const cut = () => { $('stones').innerHTML = mark(Array.from(crypto.getRandomValues(new Uint8Array(8)), (x) => x.toString(16).padStart(2, '0')).join(''), 360); };
cut();
$('b-stone').onclick = () => { $('stones').classList.add('gone'); setTimeout(() => { cut(); $('stones').classList.remove('gone'); }, 200); };
route();
