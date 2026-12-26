// What a contract says about itself (contracts/ABOUT.md): its methods as forms, and bytes read the way it says. Shared by the explorer and the
// wallet. All of it is the contract's own claim, so every name and text is escaped, and pages say whose words they are.
const About = (() => {
  const SIZE = {u8: 1, u64: 8, coins: 8, block: 8, address: 32, hash: 32};
  const HINT = {u8: 'a number up to 255', u64: 'a whole number', get coins() { return MONEY.decimals ? 'a number of coins' : 'a whole number of coins'; }, block: 'the number of a block', address: '64 characters', hash: '64 characters', text: 'text', bytes: 'hex'};
  const plain = (name) => { const s = name.replace(/_/g, ' '); return s[0].toUpperCase() + s.slice(1); };
  const hexOf = (b) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
  const le = (n, bytes) => Array.from({length: bytes}, (_, i) => Number(n >> BigInt(8 * i) & 255n).toString(16).padStart(2, '0')).join('');
  const num = (h) => BigInt('0x' + (h.match(/../g).reverse().join('') || '0'));

  /** One value as the visitor typed it, as hex. Throws a sentence. */
  function bytes(f, text) {
    const s = f.type === 'text' ? text : text.trim(), bad = (why) => new Error(`${plain(f.name)}: ${why}`);
    if (f.type === 'text') return hexOf(new TextEncoder().encode(s));
    if (f.type === 'bytes') { const h = s.replace(/^0x/i, '').toLowerCase(); if (!/^([0-9a-f]{2})*$/.test(h)) throw bad('write bytes as hex, two characters each.'); return h; }
    if (f.times === 'maybe' && !s) return '';
    if (f.times === 'many') return s.split(/[\s,]+/).filter(Boolean).map((x) => bytes({...f, times: 'once'}, x)).join('');
    if (SIZE[f.type] === 32) {
      const h = window.QW && f.type === 'address' ? QW.readAddress(s.replace(/^0x/i, '')) : s.replace(/^0x/i, '').toLowerCase();
      if (/^[0-9a-f]{64}$/i.test(h) && h !== h.toLowerCase()) throw bad('it has a typing mistake: its capitals do not fit.');
      if (!/^[0-9a-f]{64}$/.test(h)) throw bad('it needs 64 characters, 0 to 9 and a to f.');
      return h;
    }
    const d = f.type === 'coins' ? String(unitsOf(s) ?? '') : s.replace(/[, ]/g, '');
    if (!/^[0-9]{1,20}$/.test(d) || BigInt(d) >= 1n << BigInt(8 * SIZE[f.type])) throw bad(`write ${HINT[f.type]}.`);
    return le(BigInt(d), SIZE[f.type]);
  }

  /** Bytes read as the fields say: [{name, type, value}], or null if they do not fit. */
  function read(fields, hex) {
    const out = []; let at = 0;
    for (const f of fields) {
      const one = () => {
        const n = SIZE[f.type] ? SIZE[f.type] * 2 : hex.length - at, h = hex.slice(at, at + n);
        if (h.length !== n) return false;
        at += n;
        let value = h;
        if (SIZE[f.type] && SIZE[f.type] < 32) value = num(h).toString();
        if (f.type === 'text') { try { value = new TextDecoder('utf-8', {fatal: true}).decode(Uint8Array.from(h.match(/../g) || [], (x) => parseInt(x, 16))); } catch { return false; } }
        out.push({name: f.name, type: f.type, value});
        return true;
      };
      if (f.times === 'maybe' && at === hex.length) continue;
      if (f.times === 'many') { while (at < hex.length) if (!one()) return null; continue; }
      if (!one()) return null;
    }
    return at === hex.length ? out : null;
  }

  // characters that are not seen or turn the text around, which a text from a contract could hide something with
  const HIDDEN = /[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]|[\u{e0000}-\u{e007f}]/gu;
  /** A value for reading. `link` makes a link of an address, `block` of a block's height. */
  function show(v, {link, block} = {}) {
    if (v.type === 'address') return v.value === NOBODY ? '<span class="muted">nobody (all zeros)</span>' : link ? link(v.value) : `<span class="mono break">${esc(v.value)}</span>`;
    if (v.type === 'hash' || v.type === 'bytes') return v.value ? `<span class="mono break">${esc(v.value)}</span>` : '<span class="muted">nothing</span>';
    if (v.type === 'text') return v.value ? `“${esc(safe(v.value))}”` : '<span class="muted">nothing</span>';
    if (v.type === 'block' && block && v.value !== '0') return block(v.value);
    return v.type === 'coins' ? inCoins(v.value) : units(v.value, 0);
  }
  /** Rows [name, html], values of the same name together. Null if the bytes do not fit. */
  function rows(fields, hex, how) {
    const got = read(fields, hex); if (!got) return null;
    const by = new Map();
    for (const v of got) by.set(v.name, [...(by.get(v.name) || []), show(v, how)]);
    return Array.from(by, ([k, v]) => [esc(plain(k)), v.join(v.length > 1 ? ', ' : '')]);
  }
  /** The fields to fill in for a method; their ids are `prefix` and a number. */
  const inputs = (m, prefix) => m.args.map((f, i) => `<label>${esc(plain(f.name))}<input id="${prefix}${i}"${SIZE[f.type] && SIZE[f.type] < 32 && f.times === 'once' ? ' inputmode="numeric"' : ' class="mono"'} spellcheck="false" autocomplete="off" placeholder="${HINT[f.type]}${f.times === 'maybe' ? ', or nothing' : f.times === 'many' ? ', several with commas' : ''}"></label>`).join('');
  /** What stands in them, as hex. The error names the field in `field`. */
  function gather(m, prefix) {
    return m.args.map((f, i) => { try { return bytes(f, $(prefix + i).value); } catch (e) { e.field = prefix + i; throw e; } }).join('');
  }
  const method = (about, name) => (about && about.methods.find((m) => m.name === name)) || null;
  const safe = (t) => t.replace(HIDDEN, '\ufffd');
  return {safe, plain, rows, read, bytes, inputs, gather, method};
})();
