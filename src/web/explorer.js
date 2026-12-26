const main = $('page');
const utc = (ms) => ms && ms > 1e12 ? new Date(ms).toUTCString().replace('GMT', 'UTC') : '';
const TYPES = {transfer: 'Payment', stake: 'Stake', unstake: 'Unstake', unjail: 'Unjail', delegate: 'Delegation', undelegate: 'End of delegation', set_commission: 'New commission',
  evidence: 'Proof of double signing', proposal_evidence: 'Proof of a double proposal', claim_rewards: 'Rewards claimed', deploy: 'New contract', call: 'Contract call', upgrade: 'Contract upgrade', set_admin: 'New contract admin'};
const typeName = (k) => k.type === 'call' && k.method ? `Call of ${k.method}` : TYPES[k.type] || k.type;
const amountOf = (k) => k.amount !== undefined && k.type !== 'set_commission' && !(k.type === 'call' && !k.amount) ? k.amount : null;
const toOf = (k) => k.to || k.validator || k.offender || null;

let names = {}; // validator address -> "Validator N"
let status = null;
let tip = null;
let drawn = null; // the newest block in the picture

const nameOf = (a, n, m) => names[a] || short(a, n, m);
const link = (a, n, m) => `<a${names[a] ? '' : ' class="mono"'} href="#/address/${esc(a)}" title="${esc(a)}">${esc(nameOf(a, n, m))}</a>`;
const isContract = (k) => ['deploy', 'call', 'upgrade', 'set_admin'].includes(k.type);
const who = (a, sq) => `<span class="who">${mark(a, 24, sq)}${link(a)}</span>`;
const blk = (h) => `<a href="#/block/${h}">${fmt(h)}</a>`;
const txl = (id, n = 10, m = 6) => `<a class="mono" href="#/tx/${esc(id)}" title="${esc(id)}">${esc(short(id, n, m))}</a>`;
const coins = (n) => `${money(n)} <span class="muted">${coinWord(n)}</span>`;
/** For totals, where parts of a coin say nothing. */
const whole = (n) => fmt(Math.floor(n / MONEY.coin));
const seconds = (ms) => ms ? (ms / 1000).toFixed(1) + ' s' : '–';
const FINAL = '<span class="tag final" title="Signed by validators with more than two thirds of the stake. It cannot be reversed.">Final</span>';

/* ---------- the band: the newest block and the chain behind it ---------- */
async function refreshTop() {
  try {
    const [s, blocks] = await Promise.all([api('/api/status'), api('/api/blocks?limit=26')]);
    status = s; tip = blocks[0]; setMoney(s);
    $('net').textContent = 'testnet ' + s.chain_id;
    $('nav-faucet').hidden = !s.faucet;
    if (!tip) return;
    $('tip').innerHTML = `<a href="#/block/${tip.height}">Block ${fmt(tip.height)} is final</a>`;
    $('tip-sub').innerHTML = tip.height ? `${tip.votes} of ${s.validators} validators signed it ${esc(ago(tip.time))}, so it will not be reversed.` : 'This is the first block. The network has just started.';
    if ($('band').classList.contains('home')) {
      if (tip.height !== drawn) $('card').classList.add('hide');
      drawn = tip.height;
      Chain.show($('scene'), blocks.filter((b) => b.height), s.validators, s.avg_block_ms, s.mempool);
    }
  } catch (e) {
    $('tip').textContent = 'This node does not answer';
    $('tip-sub').textContent = `${e.message}. The page tries again by itself.`;
  }
}
async function loadNames() {
  try {
    const v = await api('/api/validators');
    names = {};
    v.validators.slice().sort((a, b) => b.stake - a.stake || (a.address < b.address ? -1 : 1)).forEach((x, i) => { names[x.address] = 'Validator ' + (i + 1); });
  } catch {}
}

/* ---------- lists ---------- */
const blockRows = (blocks) => blocks.map((b) => `<div data-k="${b.height}">
    <span class="no">${blk(b.height)}</span>
    <div class="grow"><div>${b.txs ? plural(b.txs, 'transaction') : '<span class="muted">Empty</span>'}</div><div class="sub">by ${link(b.proposer)}</div></div>
    <div class="amt">${b.votes ? cells(b.votes, status ? status.validators : b.votes) : ''}<div class="sub">${esc(ago(b.time))}</div></div></div>`).join('');
function txRows(txs, me) {
  if (!txs.length) return `<div class="muted">No transactions yet. <a href="/wallet">Open the wallet</a> to send the first one.</div>`;
  return txs.map((t) => {
    const amt = amountOf(t.kind), to = toOf(t.kind);
    return `<div data-k="${esc(t.id)}">
    <span class="pair">${mark(t.from, 30)}${to ? mark(to, 30, isContract(t.kind)) : ''}</span>
    <div class="grow"><div><a href="#/tx/${esc(t.id)}">${esc(typeName(t.kind))}</a></div><div class="sub">${link(t.from, 6, 4)}${to ? ' to ' + link(to, 6, 4) : ''}</div></div>
    <div class="amt">${amt !== null ? `<b>${sign(t, me)}${money(amt)}</b>` : ''}<div class="sub">${esc(ago(t.time))}</div></div></div>`;
  }).join('');
}
/** − for what an address paid, + for what it got */
const sign = (t, me) => me && amountOf(t.kind) !== null ? (t.from === me ? (toOf(t.kind) === me ? '' : '−') : '+') : '';
const phone = matchMedia('(max-width: 760px)');
/** A table; on a phone the same as rows. */
function txTable(list, me, inBlock) {
  if (phone.matches) return `<div class="rows">${txRows(list, me)}</div>`;
  return `<div class="scroll"><table><thead><tr><th scope="col">Transaction</th><th scope="col">What</th><th scope="col">From</th><th scope="col">To</th><th scope="col" class="num">Coins</th>${inBlock ? '' : '<th scope="col" class="num opt">Block</th><th scope="col" class="num opt">When</th>'}</tr></thead>
  <tbody>${list.map((t) => {
    const amt = amountOf(t.kind), to = toOf(t.kind), here = '<span class="muted">this address</span>';
    return `<tr data-k="${esc(t.id)}"><td>${txl(t.id, 8, 4)}</td><td>${esc(typeName(t.kind))}</td><td>${t.from === me ? here : who(t.from)}</td>
      <td>${to ? (to === me ? here : who(to, isContract(t.kind))) : '<span class="muted">–</span>'}</td>
      <td class="num">${amt !== null ? sign(t, me) + money(amt) : '–'}</td>${inBlock ? '' : `<td class="num opt">${blk(t.height)}</td><td class="num muted opt">${esc(ago(t.time))}</td>`}</tr>`;
  }).join('')}</tbody></table></div>`;
}
const pager = (l) => `<div class="pager">${l.map(([text, href]) => `<a class="btn small" ${href ? `href="${href}"` : 'aria-disabled="true"'}>${text}</a>`).join('')}</div>`;
/** A public key is 3,904 characters long: its beginning, the rest on a click. */
const keyOf = (a) => api(`/api/account/${encodeURIComponent(a)}/public-key`).then((r) => r.public_key).catch(() => null);
const keyRow = (k) => `<details class="pk"><summary><span class="mono">${esc(k.slice(0, 32))}…</span> <span class="more">all ${fmt(k.length)} characters</span></summary><div class="mono">${esc(k)}</div></details><span class="muted">ML-DSA-65, ${fmt(k.length / 2)} bytes. The address is its fingerprint.</span>${copyBtn(k, 'Copy public key')}`;
const kv = (rows) => `<dl class="kv">${rows.filter(Boolean).map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('')}</dl>`;

/** A long list: the first 50, and the rest when asked for. */
const FIRST = 50;
function longList(list, me, inBlock) {
  if (list.length <= FIRST + 10) return txTable(list, me, inBlock);
  later = () => { $('long').innerHTML = txTable(list, me, inBlock); };
  return `<div id="long">${txTable(list.slice(0, FIRST), me, inBlock)}<div class="more"><button type="button" class="btn" id="all">Show all ${fmt(list.length)}</button></div></div>`;
}
let later = null;
main.addEventListener('click', (e) => { if (e.target.id === 'all' && later) later(); });
/** What stands on the band above a page of lists. */
const head = (title, text, side = '') => `<div class="stage"><div class="grow"><h1>${title}</h1>${text ? `<p>${text}</p>` : ''}</div>${side}</div>`;

/* ---------- pages ---------- */
// each returns what stands on the band (`stage`) and what is below it (`html`)
const pages = {
  async home() {
    const [s, blocks, txs, v] = await Promise.all([api('/api/status'), api('/api/blocks?limit=8'), api('/api/txs?limit=8'), api('/api/validators')]);
    return {html: `<dl class="facts">
      <div><dt>Time per block</dt><dd>${seconds(s.avg_block_ms)}<small>middle of the last 100</small></dd></div>
      <div><dt>Transactions</dt><dd>${fmt(s.total_txs)}<small>${fmt(s.mempool)} waiting now</small></dd></div>
      <div><dt>Validators</dt><dd>${fmt(s.validators)}<small>${v.validators.length} ever registered</small></dd></div>
      <div><dt>Coins staked</dt><dd>${whole(s.total_stake)}<small>${s.supply ? (100 * s.total_stake / s.supply).toFixed(1) : 0}% of all coins</small></dd></div>
      <div><dt>All coins</dt><dd>${whole(s.supply)}<small>${whole(s.minted)} earned by validators</small></dd></div>
    </dl>
    <div class="two">
      <section class="panel"><header><h2>Transactions</h2><a href="#/txs">See all</a></header><div class="rows">${txRows(txs)}</div></section>
      <section class="panel"><header><h2>Blocks</h2><a href="#/blocks">See all</a></header><div class="rows">${blockRows(blocks)}</div></section>
    </div>`};
  },

  async blocks(q) {
    const before = q.get('before');
    const list = await api('/api/blocks?limit=25' + (before ? '&before=' + encodeURIComponent(before) : ''));
    const bottom = list.length ? list[list.length - 1].height : 0;
    const newer = before && status && +before <= status.height ? `#/blocks?before=${Math.min(status.height + 1, +before + 25)}` : null;
    const most = Math.max(20, ...list.map((b) => b.txs)), all = status ? status.validators : 0;
    return {stage: head('Blocks', '', pager([['Newest', '#/blocks'], ['Newer', newer], ['Older', bottom > 0 ? `#/blocks?before=${bottom}` : null]])), html: phone.matches ? `<section class="panel"><div class="rows">${blockRows(list)}</div></section>` : `<section class="panel"><div class="scroll"><table>
      <thead><tr><th scope="col">Block</th><th scope="col">When</th><th scope="col">Proposed by</th><th scope="col">Transactions</th><th scope="col" class="num opt">Size</th><th scope="col" class="num opt">Signed by</th></tr></thead>
      <tbody>${list.map((b) => `<tr data-k="${b.height}"><td>${blk(b.height)}</td><td class="muted">${esc(ago(b.time))}</td><td>${b.height ? who(b.proposer) : '<span class="muted">first block</span>'}</td>
        <td><span class="count${b.txs ? '' : ' muted'}">${fmt(b.txs)}</span><span class="fill opt"><i style="width:${(100 * b.txs / most).toFixed(1)}%"></i></span></td><td class="num opt">${fmt(Math.ceil(b.bytes / 1024))} KB</td><td class="num opt">${b.votes ? cells(b.votes, Math.max(all, b.votes)) : '–'}</td></tr>`).join('')}</tbody>
    </table></div></section>`};
  },

  async txs() {
    const list = await api('/api/txs?limit=100');
    return {stage: head('Transactions', list.length ? `The latest ${list.length}, newest first.` : ''), html: `<section class="panel">${list.length ? txTable(list) : '<div class="rows">' + txRows(list) + '</div>'}</section>`};
  },

  async validators() {
    const [v, recent] = await Promise.all([api('/api/validators'), api('/api/blocks?limit=30')]);
    const list = v.validators.slice().sort((a, b) => b.stake - a.stake || (a.address < b.address ? -1 : 1));
    const turns = recent.filter((b) => b.height).reverse();
    const share = list.filter((x) => x.power_pct > 0);
    return {stage: `<div class="stage"><div class="grow"><h1>Validators</h1><p>They take turns proposing blocks. A block is final when validators with more than two thirds of the ${money(v.total_stake)} staked coins have signed it.</p></div>
      ${share.length ? `<div class="votes"><div class="shares">${share.map((x) => `<a href="#/address/${esc(x.address)}" style="flex:${x.power_pct} 1 0" title="${esc(names[x.address] || x.address)}: ${x.power_pct.toFixed(1)}% of the votes"${x.power_pct < 7 ? ' class="thin"' : ''}>${mark(x.address, 28)}<span>${esc(names[x.address] || short(x.address))}</span></a>`).join('')}</div><div class="need">needed for a final block</div></div>` : ''}</div>`,
    html: `<section class="panel"><div class="scroll"><table>
      <thead><tr><th scope="col">Validator</th><th scope="col">State</th><th scope="col">Share of votes</th><th scope="col" class="num">Staked</th><th scope="col" class="num opt">From others</th><th scope="col" class="num opt">Commission</th><th scope="col" class="opt">Whose turn it was, last ${turns.length} blocks</th><th scope="col" class="num">Missed</th></tr></thead>
      <tbody>${list.map((x) => `<tr><td>${who(x.address)}</td><td>${stateTag(x.status)}</td>
        <td><span class="who"><span class="meter"><i style="width:${Math.min(100, x.power_pct).toFixed(1)}%"></i></span>${x.power_pct.toFixed(1)}%</span></td>
        <td class="num">${money(x.stake)}</td><td class="num opt">${x.delegated ? money(x.delegated) : '–'}</td><td class="num opt">${(x.commission_bps / 100).toFixed(0)}%</td>
        <td class="opt"><span class="turns" title="Proposed ${fmt(x.proposed_recent || 0)} of the last ${fmt(v.recent_window || 0)} blocks">${turns.map((b) => `<i${b.proposer === x.address ? ' class="y"' : ''}></i>`).join('')}</span></td><td class="num">${fmt(x.missed)}</td></tr>`).join('')}</tbody>
    </table></div></section>
    ${v.delegations && v.delegations.length ? `<section class="panel"><header><h2>Delegations</h2></header><div class="scroll"><table>
      <thead><tr><th scope="col">From</th><th scope="col">To validator</th><th scope="col" class="num">Coins</th></tr></thead>
      <tbody>${v.delegations.map((d) => `<tr><td>${who(d.delegator)}</td><td>${who(d.validator)}</td><td class="num">${money(d.amount)}</td></tr>`).join('')}</tbody></table></div></section>` : ''}
    ${v.unbonding && v.unbonding.length ? `<section class="panel"><header><h2>Coins on their way back</h2></header><div class="scroll"><table>
      <thead><tr><th scope="col">Owner</th><th scope="col" class="num">Coins</th><th scope="col" class="num">${v.unbonding[0].release_ms ? 'Free on' : 'Free at block'}</th></tr></thead>
      <tbody>${v.unbonding.map((u) => `<tr><td>${who(u.owner)}</td><td class="num">${money(u.amount)}</td><td class="num">${u.release_ms ? until(u, 'release').slice(3) : blk(u.release)}</td></tr>`).join('')}</tbody></table></div>${v.unbonding_entries > v.unbonding.length ? `<div class="muted">and ${fmt(v.unbonding_entries - v.unbonding.length)} more</div>` : ''}</section>` : ''}`};
  },

  async block(q, h) {
    const n = +h, [b, s, near] = await Promise.all([api('/api/block/' + encodeURIComponent(h)), api('/api/status'), api('/api/blocks?limit=12&before=' + (n + 2)).catch(() => [])]);
    const deep = s.height - n, signed = b.voters && b.voters.length;
    const row = near.filter((x) => x.height && x.height <= s.height);
    return {
      stage: `<div class="stage tall"><div class="say"><h1>Block ${fmt(n)}</h1>
        <p>${FINAL} ${deep ? `${plural(deep, 'block')} on top of it` : 'the newest block'}</p>
        <dl class="lines">${n ? `<dt>Proposed by</dt><dd>${who(b.proposer)}</dd>` : ''}<dt>Time</dt><dd>${b.time > 1e12 ? esc(ago(b.time)) : 'the start of the chain'}</dd><dt>Carries</dt><dd>${b.txs ? plural(b.txs, 'transaction') : 'nothing'}, ${fmt(Math.ceil(b.bytes / 1024))} KB</dd></dl>
        ${pager([['Block after', n < s.height ? `#/block/${n + 1}` : null], ['Block before', n > 0 ? `#/block/${n - 1}` : null]])}</div></div>`,
      scene: row.some((x) => x.height === n) ? () => Chain.around($('scene'), row, s.validators, n) : null,
      html: `<section class="panel"><header><h2>${b.txs ? plural(b.txs, 'transaction') : 'No transactions'}</h2></header>${b.txs ? longList(b.transactions.map((t) => ({...t, height: n, time: b.time})), null, true) : ''}</section>
    <section class="panel"><header><h2>Details</h2></header>${kv([
      ['Time', b.time > 1e12 ? esc(utc(b.time)) : 'The start of the chain'],
      n && b.round && ['Round', `${b.round} <span class="muted">${plural(b.round, 'leader')} before did not get a block through</span>`],
      ['Signed by', signed ? `<div class="signers">${b.voters.map((x) => who(x)).join('')}</div>` : '<span class="muted">the signatures come with the next block</span>'],
      ['Size', `${fmt(b.bytes)} bytes`],
      ['Hash', `<span class="mono">${esc(b.hash)}</span>${copyBtn(b.hash)}`],
      ['Block before', `<span class="mono">${n ? `<a href="#/block/${n - 1}">${esc(b.prev)}</a>` : esc(b.prev)}</span>`],
      ['State root', `<span class="mono">${esc(b.state_root)}</span>`]])}</section>`};
  },

  async tx(q, id) {
    const t = await api('/api/tx/' + encodeURIComponent(id));
    const mv = movesOf(t.receipt);
    const [known, called, key] = await Promise.all([tokensIn(mv), t.kind.type === 'call' ? api('/api/contract/' + t.kind.to).catch(() => null) : null, t.carries_pubkey && keyOf(t.from)]);
    // a plain transfer of tokens is shown like a payment: who, how much, to whom
    const pay = t.kind.type === 'call' && t.kind.method === 'transfer' && !t.kind.amount && mv.length === 1 && mv[0].from === t.from && mv[0].token === t.kind.to && known[mv[0].token] ? mv[0] : null;
    const k = pay ? {type: 'transfer', to: pay.to} : t.kind, amt = amountOf(k), to = toOf(k), tok = pay && known[pay.token];
    const side = (label, a, sq) => `<div class="end">${mark(a, 132, sq)}<div><span>${label}</span>${link(a, 10, 8)}</div></div>`;
    const label = k.type === 'delegate' || k.type === 'undelegate' || k.type === 'claim_rewards' ? 'Validator' : k.offender ? 'Offender' : isContract(k) ? 'Contract' : 'To';
    return {stage: `<div class="stage"><div class="grow"><h1>${pay ? 'Token payment' : esc(typeName(k))}</h1><p class="full mono">${esc(t.id)}${copyBtn(t.id)}</p></div>
      <div class="flow">${side('From', t.from)}<div class="mid"><b>${pay ? units(pay.amount, tok.decimals) : amt !== null ? money(amt) : esc(k.type === 'call' ? k.method : TYPES[k.type] || k.type)}</b><span class="muted">${pay ? `<a href="#/address/${esc(pay.token)}">${esc(tokenName(tok))}</a>` : amt !== null ? coinWord(amt) : 'no coins moved'}</span><div class="arrow"></div></div>${to ? side(label, to, isContract(k)) : '<div class="end muted">no other address</div>'}</div>
      <ul class="steps">
        <li class="y"><b>Signed</b>ML-DSA-65, ${fmt(t.sig_bytes)} bytes</li>
        ${t.pending ? '<li><b>Waiting</b>for the next block</li><li><b>Not final yet</b></li>'
      : `<li class="y"><b>In block ${blk(t.height)}</b>${esc(utc(t.time))}</li><li class="y"><b>Final</b>${plural(t.confirmations, 'block')} deep, cannot be reversed</li>`}
      </ul></div>`,
    html: `${t.receipt && t.receipt.sent && t.receipt.sent.length ? `<section class="panel"><header><h2>Coins paid by contracts</h2></header>${moveTable(t.receipt.sent, {})}</section>` : ''}${mv.length && !pay ? `<section class="panel"><header><h2>Tokens moved</h2></header>${moveTable(mv, known)}</section>` : ''}${contractTx(t, called && called.about)}
    <section class="panel"><header><h2>Details</h2></header>${kv([
      ['From', `<span class="mono">${esc(t.from)}</span>${copyBtn(t.from)}`],
      to && [label, `<span class="mono">${esc(to)}</span>${copyBtn(to)}`],
      pay && ['Token contract', `<span class="mono"><a href="#/address/${esc(pay.token)}">${esc(pay.token)}</a></span>${copyBtn(pay.token)}`],
      k.type === 'set_commission' && ['New commission', `${(k.amount / 100).toFixed(2)}%`],
      k.height !== undefined && ['Offence in block', `${blk(k.height)}${k.round !== undefined ? ` <span class="muted">round ${k.round}</span>` : ''}`],
      ['Fee', coins(t.fee)],
      ['Number of the sender\'s transaction', fmt(t.nonce)],
      t.bytes && ['Size', `${fmt(t.bytes)} bytes`],
      t.carries_pubkey && ['Public key', `<div>This is the sender's first transaction, so it carries the public key.</div>${key ? keyRow(key) : ''}`]])}</section>`};
  },

  async address(q, a) {
    a = String(a).toLowerCase();
    const at = encodeURIComponent(a), or = (path) => api(path).catch(() => null);
    // all at once: on a slow line each round trip is seen
    const [acc, txs, con, ask, held, mv, its, paid, key] = await Promise.all([api('/api/account/' + at), api('/api/account/' + at + '/txs'), or('/api/contract/' + at),
      or('/api/token/' + at), or('/api/account/' + at + '/tokens'), or('/api/account/' + at + '/token-transfers'), or('/api/token/' + at + '/transfers'), or('/api/account/' + at + '/contract-payments'), keyOf(a)]);
    const safe = con && MULTISIG.includes(con.code_hash) && await api('/api/view', {method: 'POST', body: JSON.stringify({contract: a, method: 'owners_of'})}).then((r) => (r.ok ? r.return : null)).catch(() => null);
    const tok = con && con.known?.name !== 'collection' && ask && (ask.token.standard || (ask.token.name && ask.token.supply)) ? ask.token : null, own = tok && its;
    const kind = con && con.known ? con.known.name : '', pool = kind === 'exchange' && await poolOf(a).catch(() => null), coll = kind === 'collection' && await collOf(a).catch(() => null);
    const shown = acc.address_checked && acc.address_checked.toLowerCase() === a ? acc.address_checked : a; // with the capitals that show a typing mistake
    const given = acc.delegations.reduce((x, d) => x + d.amount, 0), back = acc.unbonding.reduce((x, u) => x + u.amount, 0);
    const isVal = !!acc.validator_status;
    const all = acc.balance + acc.stake + given + back;
    const parts = [['Free to spend', acc.balance, 'var(--go)'], ['Own stake', acc.stake, '#1fa396'], ['Delegated', given, '#5aa9e6'], ['On their way back', back, '#a88bd8']].filter((x) => x[1]);
    return {stage: `<div class="stage">${mark(a, 196, !!con)}<div class="grow"><h1>${names[a] ? esc(names[a]) : pool ? 'Pool' : coll ? esc(coll.name) : tok ? esc(tokenName(tok)) : safe ? 'Shared wallet' : con ? 'Contract' : 'Address'} ${isVal ? stateTag(acc.validator_status) : ''}</h1><p class="full mono">${esc(shown)}${copyBtn(shown)}</p>
      ${pool ? `<p>${pool.sides.map(poolSide).join(' and ')}: anybody can change one into the other here.</p>` : coll ? `<p>${esc(coll.symbol)}. Things that exist once. Anyone can give a collection any name: what counts is the address above.</p>` : tok ? `<p>${tok.symbol && tok.name ? esc(tok.name) + '. ' : ''}A token. Anyone can give a token any name: what counts is the address above.</p>` : con && !all ? '<p>It holds no coins.</p>' : `<div class="worth">${money(all)} <span class="muted">${coinWord(all)}</span></div>`}</div></div>`,
    html: `${parts.length > 1 ? `<section class="panel"><header><h2>Where the coins are</h2></header><div class="what" aria-hidden="true">${parts.map(([, x, c]) => `<i style="flex:${x} 1 0;background:${c}"></i>`).join('')}</div><div class="parts">${parts.map(([k, x, c]) => `<div style="--c:${c}"><span>${k}</span><b>${money(x)}</b></div>`).join('')}</div>
      ${acc.delegations.length || acc.unbonding.length ? kv([
        acc.delegations.length && ['Delegated', acc.delegations.map((d) => `<div>${coins(d.amount)} to ${who(d.validator)}</div>`).join('')],
        acc.unbonding.length && ['On their way back', acc.unbonding.map((u) => `<div>${coins(u.amount)}, free ${u.release_ms ? until(u, 'release') : 'at block ' + blk(u.release)}</div>`).join('')]]) : ''}</section>` : ''}
    ${pool ? poolCard(pool, con) : ''}${coll ? collCard(coll, con) : ''}${tok ? tokenCard(tok, pool) : ''}${safe ? safeCard(safe, con) : ''}
    ${own && own.transfers.length ? `<section class="panel"><header><h2>${own.transfers.length >= 50 ? 'Latest 50 movements' : plural(own.transfers.length, 'movement')} of this token</h2></header>${moveTable(own.transfers, own.tokens)}</section>` : ''}
    ${held && held.tokens.some((t) => t.balance && t.balance !== '0') ? heldCard(held) : ''}
    ${mv && mv.transfers.length ? `<section class="panel"><header><h2>Tokens in and out</h2></header>${moveTable(mv.transfers, mv.tokens, a)}</section>` : ''}
    ${paid && paid.payments.length ? `<section class="panel"><header><h2>${con ? 'Coins it paid or got from contracts' : 'Coins from contracts'}</h2>${paid.from_block > 1 ? `<span class="muted">this node lists them from block ${fmt(paid.from_block)} on</span>` : ''}</header>${moveTable(paid.payments, {}, a)}</section>` : ''}
    ${con ? contractCard(con) : ''}
    <section class="panel"><header><h2>${txs.length ? (txs.length >= 100 ? 'Latest 100 transactions' : plural(txs.length, 'transaction')) : 'No transactions'}</h2></header>
      ${txs.length ? longList(txs, a) : ''}</section>
    <section class="panel"><header><h2>Details</h2></header>${kv([
      !con && ['Transactions sent', `${fmt(acc.nonce)}${acc.pending ? ` <span class="tag wait">${acc.pending} waiting</span>` : ''}`],
      ['Public key', con ? 'None. Only the contract\'s own code can move its coins.' : key ? keyRow(key) : acc.has_pubkey ? 'Known to the chain (ML-DSA-65). Load the page again to see it.' : 'Not known yet. It comes with the first transaction sent.']])}</section>`, wire: con && (() => wireContract(con))};
  },

  async faucet(q, to = '') {
    if (!status || !status.faucet) return {stage: head('Free test coins', 'This node gives none.'), html: ''};
    return {stage: head('Free test coins', `${money(status.faucet.amount)} coins for trying things out. They have no value. No address yet? <a href="/wallet">Make one in the wallet</a>: the key is made in your browser and stays there.`), html: `<section class="panel"><form class="ask" id="fa" style="grid-template-columns:1fr auto;border-top:0"><input id="fa-a" name="address" placeholder="Your address, 64 characters" value="${/^[0-9a-f]{64}$/.test(to) ? to : ''}" spellcheck="false" autocomplete="off" aria-label="Your address"><button class="btn go">Send me ${money(status.faucet.amount)} coins</button></form><div class="answer" id="fa-out" role="status"></div></section>`};
  },
};

/* ---------- tokens: contracts that keep balances of their own (QTS-1) ---------- */
/** Movements of tokens a receipt tells about: an event `Transfer` of 72 bytes, from, to, amount. */
const movesOf = (r) => (r && r.ok ? r.events : []).filter((e) => e.topic === '5472616e73666572' && e.data.length === 144).map((e) => ({token: e.contract, from: e.data.slice(0, 64), to: e.data.slice(64, 128), amount: BigInt('0x' + e.data.slice(128).match(/../g).reverse().join('')).toString()}));
async function tokensIn(list) {
  const l = [...new Set(list.map((m) => m.token))].slice(0, 8), known = {};
  await Promise.all(l.map(async (a) => { try { known[a] = (await api('/api/token/' + a)).token; } catch {} }));
  return known;
}
const tokenLink = (a, t) => `<a href="#/address/${esc(a)}" title="${esc(a)}">${esc(t && (t.symbol || t.name) ? tokenName(t) : short(a, 6, 4))}</a>`;
function moveTable(list, known, me) {
  const end = (a, none) => a === NOBODY ? `<span class="muted">${none}</span>` : a === me ? '<span class="muted">this address</span>' : who(a);
  const much = (m) => { if (!m.token) return `${me ? (m.from === me ? '−' : '+') : ''}${money(m.amount)}`; const t = known[m.token]; return `${me && m.from !== m.to ? (m.from === me ? '−' : '+') : ''}${units(m.amount, t && t.decimals)} ${tokenLink(m.token, t)}`; };
  const from = 'newly made', to = 'destroyed', when = list[0].time !== undefined;
  if (phone.matches) return `<div class="rows">${list.map((m) => `<div><span class="pair">${mark(m.from === NOBODY ? m.token : m.from, 30, m.from === NOBODY)}${m.to === NOBODY ? '' : mark(m.to, 30)}</span><div class="grow"><div>${much(m)}</div><div class="sub">${m.from === NOBODY ? from : link(m.from, 6, 4)} to ${m.to === NOBODY ? to : link(m.to, 6, 4)}</div></div>${when ? `<div class="amt"><div class="sub"><a href="#/tx/${esc(m.tx)}">${esc(ago(m.time))}</a></div></div>` : ''}</div>`).join('')}</div>`;
  return `<div class="scroll"><table><thead><tr>${when ? '<th scope="col">Transaction</th>' : ''}<th scope="col">From</th><th scope="col">To</th><th scope="col" class="num">${list[0].token ? 'Tokens' : 'Coins'}</th>${when ? '<th scope="col" class="num opt">Block</th><th scope="col" class="num opt">When</th>' : ''}</tr></thead>
  <tbody>${list.map((m) => `<tr>${when ? `<td>${txl(m.tx, 8, 4)}</td>` : ''}<td>${end(m.from, from)}</td><td>${end(m.to, to)}</td><td class="num">${much(m)}</td>${when ? `<td class="num opt">${blk(m.height)}</td><td class="num muted opt">${esc(ago(m.time))}</td>` : ''}</tr>`).join('')}</tbody></table></div>`;
}
/** A shared wallet (contracts/README.md, multisig): the number that must agree, then the owners. */
const safeCard = (h, con) => { const l = h.slice(16).match(/.{64}/g) || [], need = parseInt(h.slice(0, 2), 16); return `<section class="panel"><header><h2>Shared wallet</h2></header>${kv([['Must agree', `${need} of ${plural(l.length, 'owner')}, before anything leaves it`], ['Owners', `<div class="signers">${l.map((x) => who(x)).join('')}</div>`], con.admin && ['Careful', `<span class="tag bad">Not safe</span> ${who(con.admin)} can replace its code and take everything.`]])}</section>`; };
/* ---------- pools and collections: two of the example contracts (contracts/README.md), known by their code ---------- */
async function look(contract, method, input = '') {
  const r = await api('/api/view', {method: 'POST', body: JSON.stringify({contract, method, input})});
  if (!r.ok) throw new Error(r.error);
  return r.return;
}
const leNum = (h) => BigInt('0x' + (h.match(/../g) || ['00']).reverse().join(''));
const poolSide = (s) => s.token ? tokenLink(s.address, s.token) : 'coins';
async function poolOf(a) {
  const h = await look(a, 'pool'), n = h.slice(128).match(/.{16}/g).map(leNum), known = await tokensIn([0, 1].map((i) => ({token: h.slice(64 * i, 64 * i + 64)})).filter((x) => x.token !== NOBODY));
  return {address: a, sides: [0, 1].map((i) => { const t = h.slice(64 * i, 64 * i + 64); return {address: t, token: t === NOBODY ? null : known[t] || {}, has: n[i]}; }), shares: n[2]};
}
const poolMuch = (s) => s.token ? `${units(s.has, s.token.decimals)} ${tokenLink(s.address, s.token)}` : inCoins(s.has);
function poolCard(p, con) {
  const [a, b] = p.sides, dec = (s) => s.token ? s.token.decimals || 0 : MONEY.decimals, r = (x, y) => Number((Number(y.has) / 10 ** dec(y) / (Number(x.has) / 10 ** dec(x))).toPrecision(5)).toLocaleString('en-US', {maximumFractionDigits: 9});
  const one = (x, y) => `<div>1 ${x.token ? esc(tokenName(x.token)) : 'coin'} is about ${r(x, y)} ${y.token ? esc(tokenName(y.token)) : 'coins'}</div>`;
  return `<section class="panel"><header><h2>What is in the pool</h2>${con.admin ? '' : `<a class="btn small" href="/wallet#pool-${esc(p.address)}">Open it in the wallet</a>`}</header>${kv([['One side', poolMuch(a)], ['Other side', poolMuch(b)], ['Price now', p.shares ? one(a, b) + one(b, a) : 'None. The pool is empty, and whoever fills it first sets the price.'], ['Fee', '0.3% of every swap stays in the pool, for those who filled it'], con.admin && ['Careful', `<span class="tag bad">Not safe</span> ${who(con.admin)} can replace its code and take everything.`]])}</section>`;
}
async function collOf(a) {
  const [name, symbol, supply, made, most, owner] = await Promise.all(['name', 'symbol', 'total_supply', 'made', 'most', 'owner'].map((m) => look(a, m)));
  const text = (h) => About.safe(new TextDecoder().decode(Uint8Array.from(h.match(/../g) || [], (x) => parseInt(x, 16)))), n = Number(leNum(made)), ids = Array.from({length: Math.min(n, 12)}, (_, i) => n - 1 - i);
  const items = (await Promise.all(ids.map((id) => look(a, 'item', BigInt(id).toString(16).padStart(16, '0').match(/../g).reverse().join('')).then((h) => ({id, owner: h.slice(0, 64), hash: h.slice(128, 192)})).catch(() => null)))).filter(Boolean);
  return {address: a, name: text(name), symbol: text(symbol), supply: leNum(supply), made: n, most: leNum(most), owner, items};
}
const collCard = (c, con) => `<section class="panel"><header><h2>${c.made > 12 ? 'The latest' : 'All of them'}</h2>${con.admin ? '' : `<a class="btn small" href="/wallet#items-${esc(c.address)}">Open it in the wallet</a>`}</header>
  ${c.items.length ? `<div class="things">${c.items.map((x) => `<div class="thing">${mark(x.hash, 120, true)}<b>${esc(c.symbol)} ${fmt(x.id)}</b><span class="sub">${link(x.owner, 6, 4)}</span></div>`).join('')}</div>` : '<p class="says muted">None has been made yet.</p>'}
  ${kv([['There are', `${fmt(c.supply)}, and never more than ${fmt(c.most)} are made`], ['Who can make new ones', BigInt(c.made) >= c.most ? 'Nobody. All were made.' : c.owner ? who(c.owner) : 'Nobody any more'], con.admin && ['Careful', `<span class="tag bad">Not safe</span> ${who(con.admin)} can replace its code.`]])}</section>`;
const tokenCard = (t, pool) => `<section class="panel"><header><h2>${pool ? 'Its shares, which are a token too' : 'Token'}</h2></header>${kv([
  ['All of them', t.supply === null ? '<span class="muted">the contract does not say</span>' : `${units(t.supply, t.decimals)} ${esc(tokenName(t))}`],
  t.decimals !== null && ['Smallest part', t.decimals ? `${units('1', t.decimals)} ${esc(tokenName(t))}` : 'One whole token'],
  ['Who can make more', t.owner ? who(t.owner) : t.standard ? 'Nobody, as far as the contract says' : '<span class="muted">the contract does not say</span>'],
  ['Standard', t.standard ? esc(t.standard) : 'None. It answers some of the questions a token answers.']])}</section>`;
const heldCard = (h) => `<section class="panel"><header><h2>Tokens</h2></header><div class="rows">${h.tokens.filter((t) => t.balance && t.balance !== '0').map((t) => `<div>${mark(t.address, 38, true)}<div class="grow"><div>${tokenLink(t.address, t)}</div><div class="sub">${t.symbol && t.name ? esc(t.name) + ', ' : ''}<span class="mono">${esc(short(t.address, 6, 4))}</span></div></div><div class="amt"><b>${units(t.balance, t.decimals)}</b></div></div>`).join('')}${h.total > h.tokens.length ? `<div class="muted">and ${fmt(h.total - h.tokens.length)} more that were moved longer ago</div>` : ''}</div></section>`;

/* ---------- contracts ---------- */
const showBytes = (h, text) => !h ? '<span class="muted">nothing</span>'
  : `${h.length === 16 ? `${fmt(BigInt.asUintN(64, BigInt('0x' + h.match(/../g).reverse().join(''))).toString())} ` : ''}${text ? `“${esc(text)}” ` : ''}<span class="mono muted">0x${esc(h)}</span>`;
const how = {link: (a) => who(a), block: (h) => blk(h)};
/** Bytes by name, if the contract says how to read them; else as they are. */
const byName = (fields, hex, text) => {
  const r = fields && fields.length && hex && About.rows(fields, hex, how);
  return r ? `<div class="named">${r.map(([k, v]) => `<span class="muted">${k}</span><span>${v}</span>`).join('')}</div>` : showBytes(hex, text);
};
function contractTx(t, about) {
  const k = t.kind, m = About.method(about, k.type === 'call' ? k.method : '');
  if (k.type === 'set_admin') return `<section class="panel"><header><h2>Contract</h2></header>${kv([['New admin', k.admin ? who(k.admin) : 'Nobody. The code can never change again.']])}</section>`;
  if (!['deploy', 'call', 'upgrade'].includes(k.type)) return '';
  const r = t.receipt;
  const result = !r ? (t.pending ? '<span class="tag wait">Not run yet</span>' : '<span class="muted">This node did not keep the receipt.</span>')
    : r.ok ? '<span class="tag final">Succeeded</span>' : `<span class="tag bad">Failed</span> ${esc(r.error)}. <span class="muted">Nothing changed; only the fee was paid.</span>`;
  return `<section class="panel"><header><h2>What the contract did</h2></header>${kv([
    ['Result', result],
    k.type === 'call' ? ['Method', `<span class="mono">${esc(k.method)}</span>`] : [k.type === 'upgrade' ? 'New code' : 'Code', `${fmt(k.code_bytes)} bytes of WebAssembly <span class="muted mono">${esc(k.code_hash)}</span>`],
    k.type === 'deploy' && ['Upgrades', k.admin ? 'Allowed, by ' + who(k.admin) : 'None. The code can never change.'],
    m && m.text && ['The contract says', esc(m.text)],
    ['Input', byName(m && m.args, k.input)],
    r && r.ok && ['Answer', byName(m && m.returns, r.return, r.return_text)],
    r && r.events.length && ['Events', r.events.map((e) => `<div>${esc(e.topic_text || e.topic)} <span class="mono muted">0x${esc(e.data)}</span></div>`).join('')],
    ['Gas', `${r ? fmt(r.gas_used) + ' used of ' : ''}${fmt(k.gas)} paid for`]])}</section>`;
}
/** What a contract says it can do: reading is free and happens here, changing something needs a key and so the wallet. */
function methodsCard(c) {
  const ms = c.about.methods.filter((m) => m.name !== 'init' && m.name !== 'migrate');
  const one = (m) => {
    const i = ms.indexOf(m), needs = m.args.map((f) => esc(About.plain(f.name).toLowerCase())).join(', ');
    return `<details class="meth" id="m-${esc(m.name)}"><summary><b>${esc(About.plain(m.name))}</b>${m.text ? ` <span class="muted">${esc(m.text)}</span>` : ''}</summary>
    ${m.writes ? `<p>${needs ? `It needs: ${needs}. ` : ''}<a href="/wallet#contract-${esc(c.address)}-${esc(m.name)}">Do it in the wallet</a></p>`
    : `<form data-i="${i}">${About.inputs(m, `m${i}-`)}<button class="btn">Read for free</button></form><div class="answer" id="m${i}-out" role="status"></div>`}</details>`;
  };
  const reads = ms.filter((m) => !m.writes), writes = ms.filter((m) => m.writes);
  return `<section class="panel"><header><h2>What it can do</h2><span class="muted">${c.known ? '' : "in the contract's own words, which nobody has checked"}</span></header>
    ${c.about.text ? `<p class="says">${esc(c.about.text)}</p>` : ''}
    ${reads.length ? `<h3>Look something up</h3>${reads.map(one).join('')}` : ''}${writes.length ? `<h3>Change something</h3>${writes.map(one).join('')}` : ''}</section>`;
}
/** The forms of a contract's page. To be called when they stand in the page, not before: a page may appear with a delay. */
function wireContract(c) {
  const ask = async (out, method, input, show) => {
    try {
      const r = await api('/api/view', {method: 'POST', body: JSON.stringify({contract: c.address, method, input: input()})});
      out.innerHTML = r.ok ? show(r) : `<span class="tag bad">Failed</span> ${esc(r.error)}`;
    } catch (err) { out.innerHTML = `<span class="tag bad">Failed</span> ${esc(err.message)}`; if (err.field) $(err.field).focus(); }
  };
  const raw = $('cv');
  if (raw) raw.onsubmit = (e) => { e.preventDefault(); ask($('cv-out'), $('cv-m').value.trim(), () => $('cv-i').value.trim().replace(/^0x/, ''), (r) => `Answer: ${showBytes(r.return, r.return_text)}`); };
  if (!c.about) return;
  const ms = c.about.methods.filter((m) => m.name !== 'init' && m.name !== 'migrate');
  main.querySelectorAll('.meth form').forEach((f) => {
    const i = f.dataset.i, m = ms[i], out = $(`m${i}-out`);
    f.onsubmit = (e) => { e.preventDefault(); ask(out, m.name, () => About.gather(m, `m${i}-`), (r) => byName(m.returns, r.return, r.return_text)); };
    if (!m.args.length) f.parentElement.addEventListener('toggle', (e) => { if (e.target.open && !out.innerHTML) f.requestSubmit(); }); // nothing to fill in
  });
}
function contractCard(c) {
  return `${c.about ? methodsCard(c) : ''}<section class="panel"><header><h2>Contract</h2></header>${kv([
    ['Made by', `${who(c.deployer)} in block ${blk(c.deployed_at)}`],
    ['Who can change the code', c.admin ? who(c.admin) : 'Nobody'],
    ['Code', `${fmt(c.code_bytes)} bytes of WebAssembly${c.upgraded_at ? `, replaced in block ${blk(c.upgraded_at)}` : ''} <span class="muted mono">${esc(c.code_hash)}</span>`],
    ['Source', c.known ? `The same code as the example <span class="mono">${esc(c.known.name)}</span> in qchain ${esc(c.known.version)}, contracts/examples${c.admin ? '. Its admin can replace it' : ''}` : '<span class="muted">Unknown to this node. Whoever made it can publish the source, and anybody can compare: contracts/SOURCE_CHECK.md</span>'],
    ['Storage', c.storage_listed === false ? 'Not listed by this node' : `${plural(c.storage_entries, 'entry', 'entries')}, ${fmt(c.storage_bytes)} bytes${c.deposit ? `. ${inCoins(c.deposit)} of deposits are kept for it` : ''}${c.storage.slice(0, 20).map((x) => `<div class="mono">${esc(x.key_text || x.key)} = ${esc(x.value)}</div>`).join('')}${c.storage_entries > 20 ? `<div class="muted">and ${fmt(c.storage_entries - 20)} more</div>` : ''}`]])}
  ${c.about ? '' : `<form class="ask" id="cv"><input id="cv-m" placeholder="Method, for example name" spellcheck="false" autocomplete="off" aria-label="Method"><input id="cv-i" placeholder="Input as hex, if it needs one" spellcheck="false" autocomplete="off" aria-label="Input"><button class="btn">Read for free</button></form>
  <div class="answer" id="cv-out" role="status"></div>`}</section>`;
}
function stateTag(s) {
  if (s === 'active') return '<span class="tag final">Active</span>';
  if (s === 'JAILED') return '<span class="tag wait" title="It was away too long and must ask to come back">Jailed</span>';
  if (s && s.startsWith('SLASHED')) return '<span class="tag bad" title="It signed two different things and lost its stake">Slashed</span>';
  return `<span class="tag plain">${esc(s)}</span>`;
}

/* ---------- which page ---------- */
let routeToken = 0, shown = null;
let touched = null; // the mark beside the link that was followed: on the next page it grows into the big one
async function route() {
  const token = ++routeToken;
  const raw = location.hash.replace(/^#\/?/, '');
  const [path, qs] = raw.split('?');
  const parts = path.split('/').filter(Boolean);
  const name = parts[0] || 'home', moved = shown !== raw;
  const page = Object.hasOwn(pages, name) && pages[name];
  if (moved) later = null;
  const asked = $('q').value; // what is typed from here on belongs to the visitor, not to the page that is being fetched
  let got;
  try {
    if (!status) await refreshTop(); // it says how many units a coin has: without it every amount would be wrong
    if (!status) throw new Error('This node does not answer');
    got = page ? await page(new URLSearchParams(qs || ''), parts[1]) : {stage: head('There is no such page', '<a href="#/">Go to the start</a>'), html: ''};
  } catch (e) {
    got = {stage: head('Not found', `${esc(sentence(e.message))} <a href="#/">Go to the start</a>`), html: ''};
  }
  if (token !== routeToken) return;
  const put = () => {
    document.querySelectorAll('#nav a[data-p]').forEach((a) => { const on = a.dataset.p === name; a.classList.toggle('on', on); if (on) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current'); });
    const home = name === 'home', had = new Set(Array.from(main.querySelectorAll('[data-k]'), (x) => x.dataset.k));
    $('band').classList.toggle('home', home);
    $('tip').setAttribute('aria-level', home ? 1 : 2); // elsewhere the page has its own heading
    if (moved) { $('card').classList.add('hide'); if ($('q').value === asked) $('q').value = ''; }
    const note = !moved || $('q').value ? $('none') : null; // "nothing found" stays until the next page or search
    $('stage').innerHTML = got.stage || '';
    main.innerHTML = got.html;
    if (note) main.prepend(note);
    if (got.wire) got.wire();
    if (got.scene) got.scene(); else if (!home) { Chain.leave(); $('scene').innerHTML = ''; }
    if (moved) window.scrollTo(0, 0); else if (had.size) main.querySelectorAll('[data-k]').forEach((x) => { if (!had.has(x.dataset.k)) x.classList.add('new'); });
    if (home && moved) refreshTop();
    if (name === 'faucet') wireFaucet();
  };
  const soft = moved && shown !== null && document.startViewTransition && !document.hidden && !got.scene && !matchMedia('(prefers-reduced-motion: reduce)').matches;
  shown = raw;
  if (soft) {
    const from = touched; touched = null;
    if (from && document.contains(from)) from.style.viewTransitionName = 'stone';
    const t = document.startViewTransition(() => {
      if (from) from.style.viewTransitionName = '';
      put();
      const big = from && (parts[0] === 'address' ? $('stage').querySelector('.stage>.mark') : null);
      if (big) { big.style.viewTransitionName = 'stone'; t.finished.finally(() => { big.style.viewTransitionName = ''; }); }
    });
    t.ready.catch(() => {}); t.finished.catch(() => {});
  } else put();
  const title = {blocks: 'Blocks', txs: 'Transactions', validators: 'Validators', faucet: 'Free test coins', block: 'Block ' + parts[1], tx: 'Transaction ' + short(parts[1]), address: 'Address ' + short(parts[1])}[name];
  document.title = title ? `${title}, qchain` : 'qchain explorer';
}
const sentence = (t) => { t = String(t); return t[0].toUpperCase() + t.slice(1) + (/[.!?]$/.test(t) ? '' : '.'); };
document.addEventListener('click', (e) => { const a = e.target.closest('a[href^="#/address/"]'); touched = a && (a.querySelector('.mark') || a.parentElement.closest('.who, .end') && a.parentElement.closest('.who, .end').querySelector('.mark')); }, true);

/* a block under the pointer says what it is */
function card(e) {
  const a = e.target.closest && e.target.closest('.scene a'), c = $('card'), b = a && Chain.block(+a.dataset.i);
  if (!b) return c.classList.add('hide');
  c.innerHTML = `<b>Block ${fmt(b.height)}</b><span>${b.txs ? plural(b.txs, 'transaction') : 'No transactions'}, ${fmt(Math.ceil(b.bytes / 1024))} KB</span><span class="muted">${b.votes} of ${status ? status.validators : b.votes} signed, ${esc(ago(b.time))}</span><span class="who">${mark(b.proposer, 24)}<span>${esc(nameOf(b.proposer))}</span></span>`;
  c.classList.remove('hide');
  const r = a.getBoundingClientRect(), box = $('band').getBoundingClientRect(), w = c.offsetWidth, h = c.offsetHeight;
  const above = r.top - box.top - h - 12;
  c.style.left = Math.max(12, Math.min(box.width - w - 12, r.left - box.left + r.width / 2 - w / 2)) + 'px';
  c.style.top = (above > 8 ? above : Math.min(box.height - h - 8, r.bottom - box.top + 12)) + 'px';
}
if (matchMedia('(hover: hover)').matches) {
  // only when the pointer itself moves: a block that passes under a resting pointer opens nothing
  let on = null;
  $('scene').addEventListener('pointermove', (e) => { const a = e.target.closest('a'), h = a && a.getAttribute('href'); if (h !== on || $('card').classList.contains('hide')) { on = h; card(e); } });
}
$('scene').addEventListener('pointerleave', () => $('card').classList.add('hide'));
$('scene').addEventListener('focusin', card);
$('scene').addEventListener('focusout', () => $('card').classList.add('hide'));

function wireFaucet() {
  const f = $('fa'); if (!f) return;
  f.onsubmit = async (ev) => {
    ev.preventDefault();
    const a = $('fa-a').value.trim().toLowerCase();
    $('fa-out').textContent = 'Sending…';
    try {
      const r = await api('/api/faucet', {method: 'POST', body: JSON.stringify({address: a})});
      $('fa-out').innerHTML = `Sent ${coins(r.amount)}. They are final in a few seconds: <a href="#/address/${esc(a)}">see the address</a>.`;
    } catch (e) { $('fa-out').innerHTML = `<span class="tag bad">Not sent</span> ${esc(e.message)}`; }
  };
}
let searches = 0;
$('search').onsubmit = async (ev) => {
  ev.preventDefault();
  const q = $('q').value.trim().replace(/^#/, '');
  if (!q) return;
  const mine = ++searches; // the answer to an older search is of no use any more
  try {
    const r = await api('/api/search/' + encodeURIComponent(q));
    if (mine !== searches) return;
    if ($('none')) $('none').remove();
    location.hash = `#/${r.kind}/${r.id}`;
    $('q').blur();
  } catch (e) {
    if (mine !== searches) return;
    const n = document.createElement('div');
    n.className = 'note bad'; n.id = 'none'; n.setAttribute('role', 'alert'); n.textContent = `Nothing found for “${q}”. Try a block number, a whole transaction id or a whole address.`;
    if ($('none')) $('none').remove();
    main.prepend(n); n.scrollIntoView({block: 'nearest'});
  }
};
document.addEventListener('keydown', (e) => {
  if (e.key === '/' && !/INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName)) { e.preventDefault(); $('q').focus(); }
  // on a block's page the arrow keys walk along the chain
  const at = /^#\/block\/(\d+)$/.exec(location.hash), by = {ArrowLeft: 1, ArrowRight: -1}[e.key];
  if (at && by && !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && !/INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName)) {
    const n = +at[1] + by;
    if (n >= 0 && status && n <= status.height) { e.preventDefault(); location.hash = '#/block/' + n; }
  }
});

window.addEventListener('hashchange', route);
phone.addEventListener('change', () => { if (!Array.from(main.querySelectorAll('input'), (i) => i.value).join('')) route(); }); // turning a phone must not empty a form
$('skip').onclick = (e) => { e.preventDefault(); $('main').focus(); $('main').scrollIntoView(); }; // the address after # names a page here
(async () => {
  await Promise.all([refreshTop(), loadNames()]);
  route();
  let ticks = 0;
  setInterval(async () => {
    if (document.hidden) return;
    const before = tip && tip.height;
    await refreshTop();
    if (++ticks % 10 === 0) loadNames();
    const name = (location.hash.replace(/^#\/?/, '').split(/[/?]/)[0]) || 'home';
    const live = name === 'home' || (name === 'blocks' && !location.hash.includes('before')) || name === 'txs' || name === 'validators' || (name === 'tx' && $('stage').textContent.includes('Not final yet')) || (name === 'block' && $('stage').textContent.includes('the newest block'));
    const busy = getSelection().toString() || document.activeElement.closest('#page, #stage, #scene');
    if (live && tip && tip.height !== before && !busy) route();
  }, 2500);
})();
