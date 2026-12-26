// Shared by the explorer and the wallet: small helpers, the light/dark switch, and each address's mark.
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'}[c]));
const fmt = (n) => Number(n).toLocaleString('en-US');
const plural = (n, one, many) => `${fmt(n)} ${Number(n) === 1 ? one : many || one + 's'}`;
/** An amount of a token, given as text in its smallest units: '123450' with 2 decimals is '1,234.5'. */
const units = (n, decimals) => {
  const s = String(n).padStart((decimals || 0) + 1, '0'), at = s.length - (decimals || 0), rest = s.slice(at).replace(/0+$/, '');
  return s.slice(0, at).replace(/\B(?=(\d{3})+$)/g, ',') + (rest ? '.' + rest : '');
};
/** How this chain counts: `coin` units are one coin (up to protocol 3 a unit is a coin). The API speaks in units, people in coins. */
const MONEY = {coin: 1, decimals: 0, min_fee: 1, gas_per_unit: 1000000, unbonding: '20 blocks', deposit_per_byte: 0, price: 1000};
const setMoney = (status) => { for (const k in MONEY) if (status[k] !== undefined) MONEY[k] = status[k]; };
const money = (n) => units(n, MONEY.decimals);
const coinWord = (n) => Number(n) === MONEY.coin ? 'coin' : 'coins';
const inCoins = (n) => `${money(n)} ${coinWord(n)}`;
/** What somebody typed, in units; null if it is no amount. Nothing is rounded. */
function unitsOf(text) {
  const m = /^(\d*)(?:\.(\d*))?$/.exec(text.replace(/[, ]/g, '')), rest = m && (m[2] || '').replace(/0+$/, '');
  if (!m || !(m[1] || m[2]) || rest.length > MONEY.decimals) return null;
  const n = Number((m[1] || '0') + rest.padEnd(MONEY.decimals, '0'));
  return Number.isSafeInteger(n) ? n : null;
}
/** Protocol 5: a row for what a contract's first storage will take, which nobody knows before it runs. */
const depositRow = () => MONEY.deposit_per_byte && ['Deposit for what it stores', `${inCoins(MONEY.deposit_per_byte * 1000)} for 1,000 bytes`];
/** When a wait ends: up to protocol 3 at a block, later at a time. `name`: 'release' or 'from'. */
const until = (x, name) => x[name + '_ms'] ? 'on ' + new Date(x[name + '_ms']).toLocaleString('en-GB', {day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit'}) : `at block ${fmt(x[name] ?? x[name + '_height'])}`;
/** What `gas` costs. */
const gasFee = (gas) => Math.max(MONEY.min_fee, Math.ceil(gas / MONEY.gas_per_unit));
/** A fee with which a transaction is in the next block. When more wait than fit, that is more than the lowest one (`price`, in thousandths of it).
    A page never offers more than ten times the lowest by itself: whoever wants to pay more has to say so, and a node that lies cannot take much. */
const nowFee = (fee) => Math.ceil(fee * Math.min(Math.max(MONEY.price, 1000), 10000) / 1000);
const usual = () => MONEY.price > 1000 ? `Many transactions are waiting, so this pays ${+(nowFee(1e6) / 1e6).toFixed(1)} times the usual fee to be next.` : '';
/** What to call a token. Anyone can give a contract any name, so its address always stands near it. */
const tokenName = (t) => (t && (t.symbol || t.name)) || 'Unnamed token';
const NOBODY = '0'.repeat(64);
/** SHA3-256 of the shared wallet's code, contracts/build/multisig.wasm (a test compares them). Older builds stay in the list. */
const MULTISIG = ['195fc6a84784e7f9423c54c63b40af990291d1926517bafb87c40692622b0522'], MULTISIG_FILE = '/ui/multisig-1.wasm';
/** The same for pools (exchange.wasm) and for things that exist once (collection.wasm). */
const EXCHANGE = ['be0b2ad8b703fb9d86ae74632aa57f1e4003828e52dcb83a26e2f4a0b11d8e8a', '3821f78b7da1450e313c12547ec88c711572c3c530ae64ce3365e4ba5fa44fec'], EXCHANGE_FILE = '/ui/exchange-1.wasm';
const COLLECTION = ['15221464c2db99d3837631ebeb974bd6ab590964b484b4f582b7de0242b3fb26', 'b589626f7daa075588a041d66af3961277a45273e8f10486b863a208ebf184bd'], COLLECTION_FILE = '/ui/collection-1.wasm';
const short = (h, a = 8, b = 6) => h && h.length > a + b + 1 ? h.slice(0, a) + '…' + h.slice(-b) : (h || '');
const store = {
  get: (k) => { try { return localStorage.getItem(k); } catch { return null; } },
  set: (k, v) => { try { localStorage.setItem(k, v); } catch {} },
  del: (k) => { try { localStorage.removeItem(k); } catch {} },
};
/** The wallet as a file of its own (`qchain wallet-file`) is told which node to ask. A page that a node serves asks that node. */
const FILE = document.documentElement.dataset.file || '';
let NODE = '';
/** What somebody typed as a node, as the beginning of its addresses. Only http and https, and nothing after the host. */
function nodeOf(text) {
  text = text.trim(); if (!text) return null;
  try { const u = new URL(/^[a-z]+:\/\//i.test(text) ? text : (/^(localhost|[\d.]+|\[[\da-f:]+\])(:|\/|$)/i.test(text) ? 'http://' : 'https://') + text); return /^https?:$/.test(u.protocol) && !u.username && !u.password ? u.origin : null; } catch { return null; }
}
function setNode(origin) {
  NODE = origin;
  for (const e of document.querySelectorAll('a[data-at]')) { e.href = NODE + e.dataset.at; if (FILE) { e.target = '_blank'; e.rel = 'noreferrer'; } }
}
async function api(path, o) {
  let r; try { r = await fetch(NODE + path, o); } catch (e) { throw FILE ? new Error(`No answer from ${NODE}. Is it on, and is the address right?`) : e; }
  const t = await r.text();
  let d; try { d = JSON.parse(t); } catch { d = {error: t}; }
  if (!r.ok) throw new Error(d.error || 'The node answered with error ' + r.status);
  return d;
}
function ago(ms) {
  if (!ms || ms < 1e12) return '';
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 60) return s + ' s ago';
  if (s < 3600) return Math.floor(s / 60) + ' min ago';
  if (s < 86400) return Math.floor(s / 3600) + ' h ago';
  return Math.floor(s / 86400) + ' d ago';
}

/* A mark for an address: a cut stone with a crystal lattice inside, its shape and colours taken from the address's bytes. It
   helps to recognise an address and to notice a wrong one. It proves nothing: the full address is what counts. */
const DARKS = ['#0d5c63', '#7a1f36', '#1f3f8f', '#2f5d34', '#5a2f7d', '#8a4216', '#2c3e46', '#6d5a10'];
const LIGHTS = ['#f3a712', '#8fd3cf', '#f6b3b0', '#a9caff', '#c3dc7a', '#dcb8f5', '#ffe9cf', '#ff8f6b'];
const shade = (c, by) => '#' + [1, 3, 5].map((i) => { const v = parseInt(c.slice(i, i + 2), 16); return Math.round(by < 0 ? v * (1 + by) : v + (255 - v) * by).toString(16).padStart(2, '0'); }).join('');
function lattice(hex) {
  const b = (hex.match(/../g) || []).slice(0, 8).map((x) => parseInt(x, 16) || 0);
  const t = (b[1] % 12) * Math.PI / 12, s = Math.PI * (1 / 3 + (b[2] % 4) / 18), n = 13 + (b[3] % 3) * 1.5;
  const u = [15 * Math.cos(t), 15 * Math.sin(t)], v = [n * Math.cos(t + s), n * Math.sin(t + s)];
  const p = (i, j) => (32 + i * u[0] + j * v[0]).toFixed(1) + ' ' + (32 + i * u[1] + j * v[1]).toFixed(1);
  const x = b[6] % 8, y = (x + 1 + b[7] % 7) % 8; // two different light colours
  const colors = [DARKS[b[0] % 8], LIGHTS[x], LIGHTS[y]];
  // a cell is two facets, one of them in shadow
  const paths = {};
  const cell = (i, j, c) => {
    const flip = i + j & 1, add = (k, a, d, e) => { paths[k] = (paths[k] || '') + `M${a}L${d}L${e}Z`; };
    add(shade(c, 0.1), p(i, j), p(i + 1, j), flip ? p(i, j + 1) : p(i + 1, j + 1));
    add(shade(c, -0.17), flip ? p(i + 1, j) : p(i, j), p(i + 1, j + 1), p(i, j + 1));
  };
  // half of the inner cells are chosen by the bytes, the others mirror them through the centre, as in a real lattice
  let k = 0, any = b[4] | b[5];
  for (let i = -4; i < 0; i++) for (let j = -4; j < 4; j++) {
    const inner = i >= -2 && j >= -2 && j < 2;
    let c = colors[0];
    if (inner) { if (b[4] >> k & 1 || (!any && k === 5)) c = colors[1]; else if (b[5] >> k & 1) c = colors[2]; k++; }
    cell(i, j, c); cell(-1 - i, -1 - j, c);
  }
  return {colors, facets: Object.entries(paths).map(([c, d]) => `<path fill="${c}" stroke="${c}" stroke-width=".3" d="${d}"/>`).join('')};
}
const OCT = [[19, 0], [45, 0], [64, 19], [64, 45], [45, 64], [19, 64], [0, 45], [0, 19]];
function mark(hex, size = 28, square = false) {
  const l = lattice(hex);
  let edge = '';
  if (!square && size >= 40) {
    // the slanted rim of the stone, lit from the upper left
    const f = size >= 160 ? 0.86 : 0.8, q = ([x, y]) => `${32 + (x - 32) * f} ${32 + (y - 32) * f}`;
    const light = [0.34, 0.1, -0.12, -0.34, -0.46, -0.3, 0.02, 0.24];
    edge = OCT.map((a, i) => { const b = OCT[(i + 1) % 8]; return `<path fill="${shade(l.colors[0], light[i])}" d="M${a.join(' ')}L${b.join(' ')}L${q(b)}L${q(a)}Z"/>`; }).join('');
  }
  return `<svg class="mark${square ? ' sq' : ''}" width="${size}" height="${size}" viewBox="0 0 64 64" aria-hidden="true">${l.facets}${edge}</svg>`;
}
const LOGO = `<svg width="30" height="30" viewBox="0 0 64 64" aria-hidden="true"><path fill="#0a3238" d="M12 0h40a12 12 0 0 1 12 12v40a12 12 0 0 1-12 12H12A12 12 0 0 1 0 52V12A12 12 0 0 1 12 0z"/><path fill="#f3a712" d="M22 18h20l-10 14z"/><path fill="#8fd3cf" d="M22 18 12 32h20zM32 32H12l10 14z"/><path fill="#e6f1ef" d="M42 18 32 32h20zM32 32 22 46h20zM32 32h20L42 46z"/></svg>`;

/* light or dark: the visitor's choice, else the system's */
const system = matchMedia('(prefers-color-scheme: dark)');
const setTheme = () => {
  const t = document.documentElement.dataset.theme = store.get('qchain.theme') || (system.matches ? 'dark' : 'light');
  document.querySelector('meta[name=theme-color]').content = t === 'dark' ? '#06191d' : '#e8efed';
};
setTheme();
system.addEventListener('change', setTheme);
document.addEventListener('DOMContentLoaded', () => {
  document.querySelectorAll('[data-logo]').forEach((e) => { e.innerHTML = LOGO; });
  const b = $('theme');
  if (b) {
    b.innerHTML = '<svg width="20" height="20" viewBox="0 0 20 20" aria-hidden="true"><circle cx="10" cy="10" r="7.5" fill="none" stroke="currentColor" stroke-width="2"/><path fill="currentColor" d="M10 2.5a7.5 7.5 0 0 1 0 15z"/></svg>';
    b.onclick = () => { store.set('qchain.theme', document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark'); setTheme(); dispatchEvent(new Event('themechange')); };
  }
});

/* <button class="copy" data-copy="text"> anywhere */
const copyBtn = (text, label = 'Copy') => `<button type="button" class="copy" data-copy="${esc(text)}">${label}</button>`;
document.addEventListener('click', async (e) => {
  const b = e.target.closest && e.target.closest('[data-copy]');
  if (!b) return;
  const was = b.textContent;
  try { await navigator.clipboard.writeText(b.dataset.copy); b.textContent = 'Copied'; } catch { b.textContent = 'Select and copy it by hand'; }
  setTimeout(() => { b.textContent = was; }, 1500);
});
