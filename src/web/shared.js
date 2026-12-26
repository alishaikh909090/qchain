/* Shared wallets: the contract `multisig`. Money leaves one only when enough of its owners have agreed. This page checks two things
   itself: that the contract has the code it knows and nobody can replace it, and, before an approval, what the approval is for. */
const u64hex = (n) => BigInt.asUintN(64, BigInt(n)).toString(16).padStart(16, '0').match(/../g).reverse().join('');
const le = (h) => BigInt('0x' + (h.match(/../g) || ['00']).reverse().join(''));
const textHex = (t) => toHex(new TextEncoder().encode(t)), hexText = (h) => new TextDecoder().decode(Q.unhex(h));
const cut64 = (h) => h.match(/.{64}/g) || [];
/** The shared wallets this browser was told about: address -> name. */
const shared = () => { try { return JSON.parse(store.get('qchain.shared')) || {}; } catch { return {}; } };
const keepShared = (a, name) => { const l = shared(); if (name === null) delete l[a]; else l[a] = name; store.set('qchain.shared', JSON.stringify(l)); };
let group = null, groupData = null, groupHtml = {};

async function ask(contract, method, input = '') {
  const r = await api('/api/view', {method: 'POST', body: JSON.stringify({contract, method, input})});
  if (!r.ok) throw new Error(r.error.replace(/^abort: /, ''));
  return r.return;
}
/** Everything about one shared wallet, or an error that says why this page will not touch it. */
async function readGroup(a) {
  const con = await api('/api/contract/' + a);
  if (!MULTISIG.includes(con.code_hash)) throw new Error('This contract is not a shared wallet that this page knows. Do not send anything to it.');
  if (con.admin) throw new Error(`Do not use it: ${short(con.admin)} can replace its code and take everything.`);
  const [own, open, acc, tok] = await Promise.all([ask(a, 'owners_of'), ask(a, 'open', u64hex(2n ** 64n - 1n)), api('/api/account/' + a), api(`/api/account/${a}/tokens`).catch(() => ({tokens: []}))]);
  const owners = cut64(own.slice(16)), ids = (open.slice(16).match(/.{16}/g) || []).map(le);
  const list = (await Promise.all(ids.slice(0, 20).map((id) => ask(a, 'proposal', u64hex(id)).then((h) => readProposal(a, id, h, owners)).catch(() => null)))).filter(Boolean);
  await Promise.all(list.map(describe));
  return {address: a, need: Number(le(own.slice(0, 16))), owners, coins: acc.balance, tokens: tok.tokens.filter((t) => t.balance && t.balance !== '0'), list, more: ids.length - list.length};
}
function readProposal(a, id, h, owners) {
  const votes = le(h.slice(128, 144)), set = h.slice(144, 160), kind = Number(le(h.slice(160, 176))), what = h.slice(176);
  // what this browser approves is what it shows: the digest is made here, from the same bytes that are drawn
  const digest = Q.sha3(textHex('qchain/multisig/v1') + a + u64hex(id) + set + h.slice(160, 162) + what);
  return {id, by: h.slice(64, 128), yes: owners.filter((_, i) => votes >> BigInt(i) & 1n), kind, what, digest, honest: digest === h.slice(0, 64)};
}
/** What a proposal would do, in words. `sure` is false when this page cannot tell. */
async function describe(p) {
  const w = p.what;
  if (p.kind === 0) Object.assign(p, {sure: true, title: inCoins(le(w.slice(64, 80))), to: w.slice(0, 64), coins: Number(le(w.slice(64, 80)))});
  else if (p.kind === 2) { p.sure = true; p.owners = cut64(w.slice(16)); p.need = Number(le(w.slice(0, 16))); p.title = 'New owners'; }
  else {
    const n = 96 + 2 * Number(le(w.slice(80, 96))), rest = w.slice(n);
    Object.assign(p, {contract: w.slice(0, 64), coins: Number(le(w.slice(64, 80))), method: hexText(w.slice(96, n)), input: rest, title: 'A contract call'});
    if (p.method === 'transfer' && !p.coins && rest.length === 80) {
      const t = await api('/api/token/' + p.contract).then((r) => r.token).catch(() => null);
      if (t && t.standard) Object.assign(p, {sure: true, token: t, to: rest.slice(0, 64), title: `${units(le(rest.slice(64)), t.decimals)} ${tokenName(t)}`});
    }
  }
}

const you = (a) => a === keys.address ? 'You' : short(a, 6, 4);
const ownerRow = (a, yes) => `<span class="own${yes ? ' y' : ''}" title="${esc(a)}">${mark(a, 26)}${esc(you(a))}${yes ? ' <i>agreed</i>' : ''}</span>`;
function proposalCard(p, g) {
  const me = keys.address, mine = p.yes.includes(me), enough = p.yes.length >= g.need, left = g.need - p.yes.length;
  const doing = p.kind === 2 ? 'Change the owners' : p.kind === 1 && !p.token ? 'Make the call' : 'Pay now';
  const body = p.kind === 2 ? `<div>${plural(p.need, 'owner')} of these ${p.owners.length} must agree from then on:</div><div class="owns">${p.owners.map((a) => ownerRow(a)).join('')}</div>`
    : p.kind === 1 && !p.token ? `<div class="note bad">This page cannot say what this does. Agree only if you know it.</div><dl class="sum"><dt>Contract</dt><dd class="mono">${esc(p.contract)}</dd><dt>Method</dt><dd class="mono">${esc(p.method)}</dd><dt>Coins along</dt><dd>${money(p.coins)}</dd>${p.input ? `<dt>Input</dt><dd class="mono">${esc(p.input)}</dd>` : ''}</dl>`
      : `<div class="to">to ${mark(p.to, 26)}<span class="mono break">${esc(p.to)}</span></div>`;
  return `<div class="prop" data-p="${p.id}"><div class="top-line"><b>${esc(p.title)}</b><span class="muted">asked by ${esc(you(p.by) === 'You' ? 'you' : you(p.by))}</span></div>${body}
    ${p.token ? `<div class="muted small">Token contract <span class="mono">${esc(short(p.contract, 8, 6))}</span></div>` : ''}
    <div class="owns" aria-label="Who agreed">${g.owners.map((a) => ownerRow(a, p.yes.includes(a))).join('')}</div>
    <div class="muted small">${enough ? 'Enough owners have agreed. Any of them can carry it out.' : `${plural(left, 'more owner')} must agree.`}</div>
    ${p.honest ? `<div class="btns">${enough ? `<button type="button" class="btn go" data-do="execute">${doing}</button>` : ''}${mine ? '<button type="button" class="btn" data-do="revoke">Take back my yes</button>' : `<button type="button" class="btn${enough ? '' : ' go'}" data-do="approve">I agree</button>`}</div>`
    : '<div class="note bad">This node shows something else than what the approval would be for. Do not use this node.</div>'}</div>`;
}
const put = (id, html) => { if (groupHtml[id] !== html) { groupHtml[id] = html; $(id).innerHTML = html; } };
function drawGroup() {
  const l = shared(), names = Object.entries(l);
  if (group && !(group in l)) group = groupData = null;
  if (!group && names.length) group = names[0][0];
  put('g-list', names.length > 1 ? names.map(([a, n]) => `<button type="button" data-g="${esc(a)}" aria-pressed="${a === group}"${a === group ? ' class="on"' : ''}>${mark(a, 30, true)}<b>${esc(n)}</b></button>`).join('') : '');
  $('g-list').classList.toggle('hide', names.length < 2);
  $('g-none').classList.toggle('hide', !!names.length);
  const g = groupData && groupData.address === group ? groupData : null;
  $('g-one').classList.toggle('hide', !g);
  if (!g) return;
  const k = kept(), known = (a) => k[a] === 1 || tokens.some((x) => x.address === a && trusted(x, k)), toks = g.tokens.filter((t) => t.standard && known(t.address)), others = g.tokens.length - toks.length;
  put('g-head', `${mark(g.address, 74, true)}<div class="grow"><h2>${esc(l[group])}</h2><div class="mono break small">${esc(g.address)}</div><div>${copyBtn(g.address, 'Copy address')}${copyBtn(`${FILE ? NODE : location.origin}/wallet#shared-${g.address}`, 'Copy link for the other owners')}<a class="copy" ${FILE && ' target="_blank" rel="noreferrer"'} href="${NODE}/#/address/${esc(g.address)}">What it did so far</a></div></div>`);
  put('g-worth', `<div class="bal2">${money(g.coins)} <small>${coinWord(g.coins)}</small></div>${toks.map((t) => `<div>${units(t.balance, t.decimals)} ${esc(tokenName(t))} <span class="mono muted small">${esc(short(t.address, 6, 4))}</span></div>`).join('')}${others ? `<div class="muted small">${plural(others, 'other token')}. Add one you know under Tokens to use it here.</div>` : ''}`);
  put('g-own', `<div>${g.owners.length === 1 ? 'One owner:' : `${g.need} of ${g.owners.length} owners must agree:`}</div><div class="owns">${g.owners.map((a) => ownerRow(a)).join('')}</div>${g.owners.includes(keys.address) ? '' : '<div class="note bad">You are not an owner of it (any more). You can look, but not agree.</div>'}`);
  put('g-open', g.list.length ? g.list.map((p) => proposalCard(p, g)).join('') + (g.more > 0 ? `<div class="muted">and ${fmt(g.more)} older ones</div>` : '') : '<div class="muted">Nothing is waiting for a decision.</div>');
  $('g-act').classList.toggle('hide', !g.owners.includes(keys.address));
  const was = $('g-what').value;
  put('g-what', '<option value="">Coins</option>' + toks.map((t) => `<option value="${esc(t.address)}">${esc(tokenName(t))} (${units(t.balance, t.decimals)})</option>`).join('')); $('g-what').value = toks.some((t) => t.address === was) ? was : '';
}
let reading = 0;
async function loadGroup() {
  drawGroup(); if (!group || !keys) return;
  const n = ++reading, a = group;
  try { const g = await readGroup(a); if (n !== reading || !keys) return; groupData = g; say('m-g', ''); drawGroup(); } catch (e) { if (n === reading && keys) { groupData = null; drawGroup(); say('m-g', sentence(e.message), 'bad'); } }
}
function clearGroup() {
  group = groupData = null; reading++;
  for (const i of ['g-list', 'g-head', 'g-worth', 'g-own', 'g-open', 'g-what']) $(i).innerHTML = '';
  groupHtml = {}; for (const i of ['g-to', 'g-amt', 'g-others', 'g-new', 'g-name', 'g-addr']) $(i).value = '';
  $('g-one').classList.add('hide'); say('m-g', '');
}

/* ---------- making one, adding one ---------- */
const people2 = (id) => $(id).value.toLowerCase().split(/[\s,;]+/).filter(Boolean);
/** The choice of how many must agree, for `n` owners; more than half is suggested. */
function needs(id, n, now) {
  const e = $(id), was = now || Number(e.value) || 0; if (e.dataset.n === String(n) && !now) return;
  e.dataset.n = n; e.innerHTML = Array.from({length: n}, (_, i) => `<option value="${i + 1}">${i + 1} of ${n}</option>`).join(''); e.value = now ? was : Math.floor(n / 2) + 1;
}
const risk = (need, n) => n > 1 && need === 1 ? 'Each owner can take everything alone.' : need === n && n > 1 ? 'If one owner loses the key, nobody can ever move the money again.' : n === 1 ? 'With one owner it is no safer than an ordinary wallet.' : '';
const hint = (sel, out, n) => { $(out).textContent = risk(Number($(sel).value), n); };
function checkPeople(id, l) {
  for (const a of l) if (!isAddr(a)) throw wrong(id, `"${short(a, 12, 6)}" is not an address: it needs 64 characters, 0 to 9 and a to f.`);
  if (new Set(l).size !== l.length) throw wrong(id, 'An owner is named twice.');
  if (l.length > 16) throw wrong(id, 'A shared wallet has at most 16 owners.');
}
const drawNeeds = () => { const n = new Set([keys && keys.address, ...people2('g-others').filter(isAddr)]).size; needs('g-need', n); hint('g-need', 'g-risk', n); };
$('g-others').oninput = drawNeeds; $('g-need').onchange = drawNeeds;
$('b-g-make').onclick = act(async () => {
  const me = keys.address, others = people2('g-others'), all = [me, ...others.filter((a) => a !== me)], name = $('g-name').value.trim().slice(0, 40);
  if (!name) throw wrong('g-name', 'Give it a name. Only you see it.');
  checkPeople('g-others', others); if (all.length < 2) throw wrong('g-others', 'Name at least one more owner.');
  const need = Number($('g-need').value), code = new Uint8Array(await (await fetch(NODE + MULTISIG_FILE)).arrayBuffer());
  if (!MULTISIG.includes(Q.sha3(toHex(code)))) throw new Error('This node gave another contract than the one this page knows. Nothing was made.');
  const gas = 2e6, x = await send({type: 'deploy', code, input: Q.encodeArgs(['u64:' + need, ...all.map((a) => 'addr:' + a)]), gas, admin: null}, 'Make this shared wallet?',
    [['Must agree', `${need} of ${all.length}`, true], ...all.map((a, i) => [i ? 'Owner' : 'Owner (you)', party(a)]), depositRow()], {fee: gasFee(gas), warn: risk(need, all.length), yes: 'Make it', to: 'none'});
  if (!x) return;
  const a = Q.contractAddress(me, x.nonce); x.to = a;
  if (await outcome(x, () => `"${name}" is ready. Send its link to the other owners: they add it here too.`, 'The shared wallet was not made')) { keepShared(a, name); group = a; $('g-name').value = $('g-others').value = ''; $('g-make').open = false; await loadGroup(); $('g-one').scrollIntoView({block: 'nearest'}); }
});
$('b-g-add').onclick = act(async () => {
  const a = clean('g-addr').replace(/^.*#shared-/, ''); if (!isAddr(a)) throw wrong('g-addr', 'The address needs 64 characters, 0 to 9 and a to f. The link works too.');
  const g = await readGroup(a);
  if (!g.owners.includes(keys.address)) throw wrong('g-addr', 'You are not one of its owners.');
  keepShared(a, shared()[a] || $('g-addname').value.trim().slice(0, 40) || 'Shared wallet'); group = a; groupData = g; $('g-addr').value = $('g-addname').value = ''; $('g-add').open = false; drawGroup(); say('m-act', 'Added. Its owners and rules are shown above.', 'ok');
});
$('g-list').onclick = (e) => { const b = e.target.closest('[data-g]'); if (b) { group = b.dataset.g; groupData = null; for (const i of ['g-to', 'g-amt', 'g-new']) $(i).value = ''; $('g-owners').open = false; loadGroup(); } };
$('b-g-forget').onclick = () => { if (confirm('Take it off this page? The wallet itself and its money stay as they are, and you can add it again by its address.')) { keepShared(group, null); groupData = null; group = null; loadGroup(); } };
$('b-g-in').onclick = () => { const a = group; tab('send'); $('s-to').value = a; $('s-to').dispatchEvent(new Event('input')); $('s-amt').focus(); };

/* ---------- asking, agreeing, carrying out ---------- */
async function callGroup(method, args, gas, title, rows, opts, good) {
  const a = group, x = await send({type: 'call', contract: a, method, input: Q.encodeArgs(args), amount: 0, gas: MONEY.decimals ? 2 * gas : gas}, title, [...rows, ['Shared wallet', `${esc(shared()[a])}<br>${party(a, true)}`]], {fee: gasFee(gas), to: a, ...opts});
  if (x) $('m-act').scrollIntoView({block: 'nearest', behavior: 'smooth'}); // it stands below the cards
  const ok = x && await outcome(x, good, 'It was not done'); await loadGroup();
  if (x) $('m-act').scrollIntoView({block: 'nearest'});
  return ok;
}
const groupToken = () => { const a = $('g-what').value; return a && groupData.tokens.find((t) => t.address === a); };
$('g-what').onchange = () => { $('g-amt').value = ''; };
$('g-amt').addEventListener('input', () => commas($('g-amt')));
$('b-g-pay').onclick = act(async () => {
  const to = clean('g-to'), t = groupToken(), g = groupData;
  if (!isAddr(to)) throw wrong('g-to', 'The address needs 64 characters, 0 to 9 and a to f.');
  if (to === g.address) throw wrong('g-to', 'That is the shared wallet itself.');
  const n = t ? tokenAmount(t, 'g-amt') : whole('g-amt'), text = t ? `${units(n, t.decimals)} ${tokenName(t)}` : inCoins(n), have = t ? BigInt(t.balance) : BigInt(g.coins);
  if (BigInt(n) > have) throw wrong('g-amt', `It has only ${t ? `${units(t.balance, t.decimals)} ${tokenName(t)}` : inCoins(g.coins)}.`);
  if (t && to === t.address) throw wrong('g-to', 'This is the address of the token itself. Tokens sent there would be lost.');
  const known = await isKnown(to), args = t ? ['addr:' + t.address, 'u64:0', 'u64:8', 'str:transfer', 'addr:' + to, 'u64:' + n] : ['addr:' + to, 'u64:' + n];
  if (await callGroup(t ? 'propose_call' : 'propose_pay', args, 1e6, `Ask to pay ${text}?`, [['Amount', esc(text), true], ['To', party(to)], t && ['Token contract', party(t.address, true)]],
    {warn: known ? '' : 'Nobody has used this address yet. If a letter is wrong, the money is lost for good.', yes: 'Ask the owners'}, () => g.need > 1 ? `Asked. ${plural(g.need - 1, 'more owner')} must agree.` : 'Asked. You can carry it out now.')) $('g-to').value = $('g-amt').value = '';
});
$('g-owners').ontoggle = () => { if ($('g-owners').open && groupData && !$('g-new').value) { $('g-new').value = groupData.owners.join('\n'); needs('g-newneed', groupData.owners.length, groupData.need); } };
const drawNew = () => { const n = people2('g-new').length || 1; needs('g-newneed', n); hint('g-newneed', 'g-newrisk', n); };
$('g-new').oninput = drawNew; $('g-newneed').onchange = drawNew;
$('b-g-own').onclick = act(async () => {
  const l = people2('g-new'), need = Number($('g-newneed').value); if (!l.length) throw wrong('g-new', 'Name at least one owner.');
  checkPeople('g-new', l); if (l.includes(group)) throw wrong('g-new', 'The shared wallet cannot own itself.');
  const out = groupData.owners.filter((a) => !l.includes(a)), added = l.filter((a) => !groupData.owners.includes(a));
  if (!out.length && !added.length && need === groupData.need) throw wrong('g-new', 'These are the owners it has now.');
  const warn = [out.includes(keys.address) && 'You will not be an owner any more.', risk(need, l.length), 'Everything else that waits for a decision becomes void.'].filter(Boolean).join(' ');
  if (await callGroup('propose_owners', ['u64:' + need, ...l.map((a) => 'addr:' + a)], 1e6, 'Ask to change the owners?', [['Must agree', `${need} of ${l.length}`, true], ...added.map((a) => ['New', party(a)]), ...out.map((a) => ['Leaves', party(a)])], {warn, yes: 'Ask the owners'}, () => 'Asked. The others see it in their wallet.')) { $('g-new').value = ''; $('g-owners').open = false; }
});
$('g-open').onclick = act2(async (e) => {
  const b = e.target.closest('[data-do]'); if (!b) return;
  const p = groupData.list.find((x) => String(x.id) === b.closest('[data-p]').dataset.p), what = b.dataset.do; if (!p) return;
  const rows = p.kind === 2 ? [['Must agree', `${p.need} of ${p.owners.length}`, true], ...p.owners.map((a) => ['Owner', party(a)])]
    : p.to ? [['Amount', esc(p.title), true], ['To', party(p.to)], p.token && ['Token contract', party(p.contract, true)]]
      : [['Contract', party(p.contract, true)], ['Method', `<span class="mono">${esc(p.method)}</span>`], p.coins && ['Coins along', money(p.coins), true], p.input && ['Input', `<span class="mono">${esc(p.input)}</span>`]];
  const doubt = p.sure ? '' : 'This page cannot say what this does. A call can move everything the shared wallet has.';
  if (what === 'approve') await callGroup('approve', ['u64:' + p.id, 'hex:' + p.digest], 1e6, 'Do you agree?', rows, {warn: doubt, yes: 'I agree'}, () => p.yes.length + 1 >= groupData.need ? 'You agreed. Enough owners have, so it can be carried out.' : 'You agreed.');
  else if (what === 'revoke') await callGroup('revoke', ['u64:' + p.id], 1e6, 'Take back your yes?', rows, {warn: p.yes.length === 1 ? 'Nobody else has agreed, so this removes it.' : '', yes: 'Take it back'}, () => 'You took it back.');
  else await callGroup('execute', ['u64:' + p.id], p.kind === 1 ? 3e6 : 1e6, p.kind === 2 ? 'Change the owners?' : p.kind === 1 && !p.token ? 'Make the call?' : `Pay ${p.title}?`, rows, {warn: doubt, yes: p.kind === 0 || p.token ? 'Pay now' : 'Do it'}, () => p.kind === 2 ? 'The owners are changed.' : p.to ? `Paid ${p.title}.` : 'The call was made.');
});
const SHARED_WHAT = {propose_pay: 'Asked to pay', propose_call: 'Asked to pay', propose_owners: 'Asked for new owners', approve: 'Agreed', revoke: 'Took back a yes', execute: 'Carried out'};
