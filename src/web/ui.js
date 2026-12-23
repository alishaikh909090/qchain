// Shared by the explorer and the wallet: small helpers, the light/dark switch, and each address's mark.
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'}[c]));
const fmt = (n) => Number(n).toLocaleString('en-US');
const plural = (n, one, many) => `${fmt(n)} ${Number(n) === 1 ? one : many || one + 's'}`;
const short = (h, a = 8, b = 6) => h && h.length > a + b + 1 ? h.slice(0, a) + '…' + h.slice(-b) : (h || '');
const store = {
  get: (k) => { try { return localStorage.getItem(k); } catch { return null; } },
  set: (k, v) => { try { localStorage.setItem(k, v); } catch {} },
  del: (k) => { try { localStorage.removeItem(k); } catch {} },
};
async function api(path, o) {
  const r = await fetch(path, o);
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

/* A mark for an address: a small crystal lattice whose shape and colours come from its bytes. It helps to recognise an
   address and to notice a wrong one. It proves nothing: the full address is what counts. */
const DARKS = ['#0d5c63', '#7a1f36', '#1f3f8f', '#2f5d34', '#5a2f7d', '#8a4216', '#2c3e46', '#6d5a10'];
const LIGHTS = ['#f3a712', '#8fd3cf', '#f6b3b0', '#a9caff', '#c3dc7a', '#dcb8f5', '#ffe9cf', '#ff8f6b'];
function lattice(hex) {
  const b = (hex.match(/../g) || []).slice(0, 8).map((x) => parseInt(x, 16) || 0);
  const t = (b[1] % 12) * Math.PI / 12, s = Math.PI * (1 / 3 + (b[2] % 4) / 18), n = 13 + (b[3] % 3) * 1.5;
  const u = [15 * Math.cos(t), 15 * Math.sin(t)], v = [n * Math.cos(t + s), n * Math.sin(t + s)];
  const p = (i, j) => (32 + i * u[0] + j * v[0]).toFixed(1) + ' ' + (32 + i * u[1] + j * v[1]).toFixed(1);
  const cell = (i, j) => `M${p(i, j)}L${p(i + 1, j)}L${p(i + 1, j + 1)}L${p(i, j + 1)}Z`;
  // half of the cells are chosen by the bytes, the others mirror them through the centre, as in a real lattice
  let one = '', two = '', dots = '';
  let k = 0;
  for (let i = -2; i < 0; i++) for (let j = -2; j < 2; j++, k++) {
    const both = cell(i, j) + cell(-1 - i, -1 - j);
    if (b[4] >> k & 1) one += both; else if (b[5] >> k & 1) two += both;
  }
  if (!one && !two) one = cell(-1, -1) + cell(0, 0);
  for (let i = -3; i < 4; i++) for (let j = -3; j < 4; j++) dots += `M${p(i, j)}h0`;
  const x = b[6] % 8, y = (x + 1 + b[7] % 7) % 8; // two different light colours
  return {colors: [DARKS[b[0] % 8], LIGHTS[x], LIGHTS[y]], one, two, dots};
}
function mark(hex, size = 28, square = false) {
  const l = lattice(hex), [bg, a, c] = l.colors;
  return `<svg class="mark${square ? ' sq' : ''}" width="${size}" height="${size}" viewBox="0 0 64 64" aria-hidden="true"><path fill="${bg}" d="M0 0h64v64H0z"/><path fill="${a}" d="${l.one}"/><path fill="${c}" d="${l.two}"/><path d="${l.dots}" stroke="${c}" stroke-width="3" stroke-linecap="round" opacity=".75"/></svg>`;
}
const LOGO = `<svg width="30" height="30" viewBox="0 0 64 64" aria-hidden="true"><path fill="#0a3238" d="M12 0h40a12 12 0 0 1 12 12v40a12 12 0 0 1-12 12H12A12 12 0 0 1 0 52V12A12 12 0 0 1 12 0z"/><path fill="#f3a712" d="M22 18h20l-10 14z"/><path fill="#8fd3cf" d="M22 18 12 32h20zM32 32H12l10 14z"/><path fill="#e6f1ef" d="M42 18 32 32h20zM32 32 22 46h20zM32 32h20L42 46z"/></svg>`;

/* light or dark: the visitor's choice, else the system's */
const system = matchMedia('(prefers-color-scheme: dark)');
const setTheme = () => { document.documentElement.dataset.theme = store.get('qchain.theme') || (system.matches ? 'dark' : 'light'); };
setTheme();
system.addEventListener('change', setTheme);
document.addEventListener('DOMContentLoaded', () => {
  document.querySelectorAll('[data-logo]').forEach((e) => { e.innerHTML = LOGO; });
  const b = $('theme');
  if (b) {
    b.innerHTML = '<svg width="20" height="20" viewBox="0 0 20 20" aria-hidden="true"><circle cx="10" cy="10" r="7.5" fill="none" stroke="currentColor" stroke-width="2"/><path fill="currentColor" d="M10 2.5a7.5 7.5 0 0 1 0 15z"/></svg>';
    b.onclick = () => { store.set('qchain.theme', document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark'); setTheme(); };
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
