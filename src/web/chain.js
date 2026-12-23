// The blocks as a row of solid blocks, drawn from the chain's own data. Height: how full a block is. Amber sides: it carries
// transactions. The top is cut into one cell for each validator, and a cell is lit when that validator signed. On the first
// page the row starts with the newest block and the outline of the next one; on a block's own page it stands around that block.
const Chain = (() => {
  const YAW = 0.6, PITCH = 0.36, STEP = 1.62;
  const [cy, sy, cp, sp] = [Math.cos(YAW), Math.sin(YAW), Math.cos(PITCH), Math.sin(PITCH)];
  const hex = (h) => [1, 3, 5].map((i) => parseInt(h.trim().slice(i, i + 2), 16));
  const ease = (t) => 1 - (1 - Math.min(1, Math.max(0, t))) ** 3;
  const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  // what is drawn: the blocks, newest first, and the one that stands at the origin (0, or the place of a page's own block)
  let v = null, running = 0;

  function view(w, h) {
    const phone = w < 760, one = v.focus !== null;
    const far = phone ? 6.6 : 7.4;
    const f = one ? (phone ? w * 1.3 : Math.min(1060, w * 0.8)) : phone ? w * 1.3 : Math.min(1180, w * 0.84);
    const ox = one ? w * (phone ? 0.36 : 0.56) : phone ? w * 0.3 : Math.max(210, w * 0.23);
    const oy = h - (phone ? (one ? 66 : 96) : one ? 76 : 118);
    // x runs along the chain, away to the right; y away from the viewer; z up
    return (x, y, z) => {
      const right = x * cy - y * sy, away = x * sy + y * cy, d = Math.max(1.2, far + away * cp); // upright edges stay upright: z does not count as nearer
      return [ox + f * right / d, oy - f * (z * cp + away * sp) / d, f / d];
    };
  }

  function draw(now) {
    const {box, blocks, validators, focus} = v, w = box.clientWidth, h = box.clientHeight;
    if (!w || !blocks.length) return;
    const p = view(w, h), bg = hex(getComputedStyle(document.documentElement).getPropertyValue('--band'));
    const age = now - v.born, shift = (1 - ease(age / 800)) * v.from, at = focus === null ? 0 : blocks.findIndex((b) => b.height === focus);
    const mix = (c, t) => { const a = hex(c); return `rgb(${a.map((q, i) => Math.round(q + (bg[i] - q) * t)).join(',')})`; };
    const pt = (x, y, z) => { const q = p(x, y, z); return q[0].toFixed(1) + ' ' + q[1].toFixed(1); };
    const face = (c, ...l) => `<path fill="${c}" d="M${l.map((q) => pt(...q)).join('L')}Z"/>`;
    // the ground: a lattice of points, as in the mathematics the signatures rest on
    let near = '', mid = '', out = '';
    for (let i = -7; i < 46; i++) for (let j = -4; j < 9; j++) {
      const q = p(i * STEP / 2 - shift * STEP % (STEP / 2), j * STEP / 2 - 0.31, 0);
      if (q[0] < -5 || q[0] > w + 5 || q[1] > h + 5) continue;
      const s = `M${q[0].toFixed(1)} ${q[1].toFixed(1)}h0`;
      if (q[2] > 95) near += s; else if (q[2] > 48) mid += s; else out += s;
    }
    const dots = (d, r, o) => `<path d="${d}" stroke="#9dbcbd" stroke-width="${r}" stroke-linecap="round" opacity="${o}"/>`;
    let s = dots(near, 3.2, 0.34) + dots(mid, 2.4, 0.26) + dots(out, 1.6, 0.16);
    const most = Math.max(focus === null ? 1 : 60, ...blocks.map((b) => b.txs)), n = Math.max(1, Math.ceil(Math.sqrt(validators)));
    for (let i = blocks.length - 1; i >= 0; i--) {
      const b = blocks[i], x = (i - at - shift) * STEP, own = focus !== null && i === at;
      const t = focus === null ? Math.min(0.86, Math.max(0, i - 1) / blocks.length * 1.05) : own ? 0 : Math.min(0.88, 0.42 + 0.1 * Math.abs(i - at));
      const fresh = focus === null && i < v.from, up = fresh ? ease((age - 250) / 650) : 1;
      if (fresh && up <= 0) continue;
      const z = (b.txs ? 0.58 + 0.74 * Math.sqrt(b.txs / most) : 0.4) * up, m = (c) => mix(c, t);
      const [front, left] = b.txs ? ['#f3a712', '#b97408'] : ['#2a6c74', '#1a4f56'];
      let g = '';
      // the link to the block before
      const joint = (c) => mix(c, focus === null ? t : 0.25);
      if (i < blocks.length - 1) g += face(joint('#23626a'), [x + 1, 0.4, 0.09], [x + STEP, 0.4, 0.09], [x + STEP, 0.4, 0], [x + 1, 0.4, 0]) + face(joint('#3f8a91'), [x + 1, 0.4, 0.09], [x + STEP, 0.4, 0.09], [x + STEP, 0.6, 0.09], [x + 1, 0.6, 0.09]);
      g += face(m(left), [x, 0, 0], [x, 1, 0], [x, 1, z], [x, 0, z]) + face(m(front), [x, 0, 0], [x + 1, 0, 0], [x + 1, 0, z], [x, 0, z]) + face(m('#0e3d44'), [x, 0, z], [x + 1, 0, z], [x + 1, 1, z], [x, 1, z]);
      const c = 1 / n, gap = n > 5 ? 0.015 : 0.035;
      for (let k = 0; k < Math.min(validators, n * n); k++) {
        const u = x + (k % n) * c + gap, y = 1 - (Math.floor(k / n) + 1) * c + gap, e = c - 2 * gap;
        const lit = k < b.votes && (!fresh || age > 850 + k * Math.min(130, 700 / validators));
        g += face(m(lit ? '#8ff0e4' : '#1d555c'), [u, y, z], [u + e, y, z], [u + e, y + e, z], [u, y + e, z]);
      }
      const q = p(x + 0.5, -0.22, 0), size = Math.min(19, q[2] * 0.125);
      if (size > 9.5 && up > 0.5 && !own) g += `<text x="${q[0].toFixed(1)}" y="${(q[1] + size * 0.5).toFixed(1)}" font-size="${size.toFixed(1)}" fill="${mix('#e6f1ef', Math.min(t, 0.5))}" text-anchor="middle">${b.height}</text>`;
      const what = `Block ${fmt(b.height)}: ${plural(b.txs, 'transaction')}, signed by ${b.votes} of ${validators} validators`;
      s += own ? `<g>${g}</g>` : `<a href="#/block/${b.height}" data-i="${i}" tabindex="${i < 8 ? 0 : -1}" aria-label="${what}">${g}</a>`;
    }
    // the block that is being made: its edges grow in the time a block usually takes
    if (v.next) {
      const x = -(1 + (v.from ? shift : 0)) * STEP, z = 0.5, seen = v.from ? ease((age - 700) / 500) : 1;
      if (seen > 0) {
        const line = (a, b, c) => `<path class="edge" pathLength="1" d="M${pt(...a)}L${pt(...b)}L${pt(...c)}"/>`;
        const o = [-STEP, 0, 0], d = (dx, dy, dz) => [o[0] + dx, o[1] + dy, dz];
        const wait = -Math.max(0, now - v.since) / 1000;
        if (shift < 0.02 || !v.from) s += `<g class="next" opacity="${seen.toFixed(2)}" style="--long:${(v.next / 1000).toFixed(2)}s;--ago:${wait.toFixed(2)}s">
          ${face('#8ff0e40d', d(0, 0, 0), d(1, 0, 0), d(1, 0, z), d(1, 1, z), d(0, 1, z), d(0, 1, 0))}
          ${line(d(0, 0, 0), d(1, 0, 0), d(1, 0, z))}${line(d(0, 0, 0), d(0, 1, 0), d(0, 1, z))}${line(d(0, 0, 0), d(0, 0, z), d(0, 1, z))}${line(d(0, 0, z), d(1, 0, z), d(1, 1, z))}${line(d(0, 1, z), d(0.5, 1, z), d(1, 1, z))}</g>`;
        const q = p(-STEP + 0.5, -0.22, 0);
        if (w >= 760) s += `<text class="soon" opacity="${seen.toFixed(2)}" x="${q[0].toFixed(1)}" y="${(q[1] + 9).toFixed(1)}" font-size="16" fill="#9dbcbd" text-anchor="middle">${v.waiting ? `${fmt(v.waiting)} waiting` : 'next block'}</text>`;
      }
    }
    box.innerHTML = `<svg width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" role="group" aria-label="${focus === null ? 'The newest blocks' : 'The blocks around this one'}">${s}</svg>`;
  }
  function loop(now) {
    draw(now);
    running = now - v.born < 1900 && v.from ? requestAnimationFrame(loop) : 0;
    if (!running) { v.from = 0; draw(now); }
  }
  const start = (from) => { v.from = from; v.born = performance.now(); cancelAnimationFrame(running); running = requestAnimationFrame(loop); };
  const plain = () => { cancelAnimationFrame(running); running = 0; v.from = 0; v.born = -1e9; draw(performance.now()); };

  return {
    /** The first page: `every` is the usual time between blocks in ms, `waiting` the number of transactions not in a block yet. */
    show(box, blocks, count, every, waiting) {
      const old = v && v.focus === null && v.box === box ? v : null, last = old && old.blocks.length ? old.blocks[0].height : null, tip = blocks.length ? blocks[0].height : null;
      if (old && tip === last && running) return;
      const added = last !== null && tip > last && !calm() ? Math.min(3, tip - last) : 0;
      v = {box, blocks, validators: Math.max(1, count), focus: null, next: every || 0, waiting, from: 0, born: -1e9, since: old && tip === last ? old.since : performance.now()};
      if (added) start(added); else plain();
    },
    /** A block's own page: the row around block `height`. Coming from a block near by, the row moves there. */
    around(box, blocks, count, height) {
      const was = v && v.focus !== null && document.contains(v.box) ? v.focus : v && v.last;
      v = {box, blocks, validators: Math.max(1, count), focus: height, next: 0, waiting: 0, from: 0, born: -1e9, since: 0};
      const steps = was ? height - was : 0;
      if (steps && Math.abs(steps) <= 3 && !calm()) start(steps); else plain();
    },
    /** No chain on this page. The last block looked at is kept, to move from there when the visitor goes on. */
    leave() { cancelAnimationFrame(running); running = 0; if (v) v = {box: document.createElement('i'), blocks: [], last: v.focus, focus: null}; },
    redraw() { if (v && v.blocks.length && !running) { v.from = 0; draw(performance.now()); } },
    block: (i) => v && v.blocks[i],
  };
})();
addEventListener('resize', () => Chain.redraw());
addEventListener('themechange', () => Chain.redraw());

/** The signatures of a block as small cells, one for each validator, as on top of the solid blocks. */
function cells(votes, validators) {
  if (validators > 12) return `${fmt(votes)} of ${fmt(validators)}`;
  return `<span class="cells" role="img" aria-label="${votes} of ${validators}" title="Signed by ${votes} of ${validators} validators">${Array.from({length: validators}, (_, k) => `<i${k < votes ? ' class="y"' : ''}></i>`).join('')}</span>`;
}
