// The newest blocks as a row of solid blocks, drawn from the chain's own data. Height: how full a block is. Amber sides: it
// carries transactions. The top is cut into one cell for each validator, and a cell is lit when that validator signed.
const Chain = (() => {
  const YAW = 0.6, PITCH = 0.36, STEP = 1.62;
  const [cy, sy, cp, sp] = [Math.cos(YAW), Math.sin(YAW), Math.cos(PITCH), Math.sin(PITCH)];
  const hex = (h) => [1, 3, 5].map((i) => parseInt(h.trim().slice(i, i + 2), 16));
  let blocks = [], validators = 4, box = null, running = 0, born = 0, from = 0;

  function view(w, h) {
    const phone = w < 760, far = phone ? 6.6 : 7.4, f = phone ? w * 1.34 : Math.min(1080, w * 0.8), ox = phone ? w * 0.25 : Math.max(150, w * 0.155), oy = h - (phone ? 92 : 104);
    // x runs along the chain, away to the right; y away from the viewer; z up
    return (x, y, z) => {
      const right = x * cy - y * sy, away = x * sy + y * cy, d = far + away * cp; // upright edges stay upright: z does not count as nearer
      return [ox + f * right / d, oy - f * (z * cp + away * sp) / d, f / d];
    };
  }
  const ease = (t) => 1 - (1 - Math.min(1, Math.max(0, t))) ** 3;

  function draw(now) {
    const w = box.clientWidth, h = box.clientHeight;
    if (!w || !blocks.length) return;
    const p = view(w, h), bg = hex(getComputedStyle(document.documentElement).getPropertyValue('--band'));
    const age = now - born, shift = (1 - ease(age / 800)) * from;
    const mix = (c, t) => { const a = hex(c); return `rgb(${a.map((v, i) => Math.round(v + (bg[i] - v) * t)).join(',')})`; };
    const pt = (x, y, z) => { const q = p(x, y, z); return q[0].toFixed(1) + ' ' + q[1].toFixed(1); };
    const face = (c, ...l) => `<path fill="${c}" d="M${l.map((q) => pt(...q)).join('L')}Z"/>`;
    // the ground: a lattice of points, as in the mathematics the signatures rest on
    let near = '', mid = '', out = '';
    for (let i = -4; i < 46; i++) for (let j = -3; j < 9; j++) {
      const q = p(i * STEP / 2 - shift * STEP % (STEP / 2), j * STEP / 2 - 0.31, 0);
      if (q[0] < -5 || q[0] > w + 5 || q[1] > h + 5) continue;
      const s = `M${q[0].toFixed(1)} ${q[1].toFixed(1)}h0`;
      if (q[2] > 95) near += s; else if (q[2] > 48) mid += s; else out += s;
    }
    const dots = (d, r, o) => `<path d="${d}" stroke="#9dbcbd" stroke-width="${r}" stroke-linecap="round" opacity="${o}"/>`;
    let s = dots(near, 3.2, 0.34) + dots(mid, 2.4, 0.26) + dots(out, 1.6, 0.16);
    const most = Math.max(1, ...blocks.map((b) => b.txs)), n = Math.max(1, Math.ceil(Math.sqrt(validators)));
    for (let i = blocks.length - 1; i >= 0; i--) {
      const b = blocks[i], x = (i - shift) * STEP, t = Math.min(0.86, Math.max(0, i - 1) / blocks.length * 1.05);
      const fresh = i < from, up = fresh ? ease((age - 250) / 650) : 1;
      if (fresh && up <= 0) continue;
      const z = (b.txs ? 0.58 + 0.78 * Math.sqrt(b.txs / most) : 0.4) * up, m = (c) => mix(c, t);
      const [front, left] = b.txs ? ['#f3a712', '#b97408'] : ['#2a6c74', '#1a4f56'];
      let g = '';
      // the link to the block before
      if (i < blocks.length - 1) g += face(m('#1a4f56'), [x + 1, 0.4, 0.09], [x + STEP, 0.4, 0.09], [x + STEP, 0.4, 0], [x + 1, 0.4, 0]) + face(m('#3f8a91'), [x + 1, 0.4, 0.09], [x + STEP, 0.4, 0.09], [x + STEP, 0.6, 0.09], [x + 1, 0.6, 0.09]);
      g += face(m(left), [x, 0, 0], [x, 1, 0], [x, 1, z], [x, 0, z]) + face(m(front), [x, 0, 0], [x + 1, 0, 0], [x + 1, 0, z], [x, 0, z]) + face(m('#0e3d44'), [x, 0, z], [x + 1, 0, z], [x + 1, 1, z], [x, 1, z]);
      const c = 1 / n, gap = n > 5 ? 0.015 : 0.035;
      for (let k = 0; k < Math.min(validators, n * n); k++) {
        const u = x + (k % n) * c + gap, v = 1 - (Math.floor(k / n) + 1) * c + gap, e = c - 2 * gap;
        const lit = k < b.votes && (!fresh || age > 850 + k * Math.min(130, 700 / validators));
        g += face(m(lit ? '#8ff0e4' : '#1d555c'), [u, v, z], [u + e, v, z], [u + e, v + e, z], [u, v + e, z]);
      }
      const q = p(x + 0.5, -0.22, 0), size = Math.min(19, q[2] * 0.125);
      if (size > 9.5 && up > 0.5) g += `<text x="${q[0].toFixed(1)}" y="${(q[1] + size * 0.5).toFixed(1)}" font-size="${size.toFixed(1)}" fill="${m('#e6f1ef')}" text-anchor="middle">${b.height}</text>`;
      s += `<a href="#/block/${b.height}" tabindex="${i < 8 ? 0 : -1}" aria-label="Block ${b.height}"><title>Block ${fmt(b.height)}: ${plural(b.txs, 'transaction')}, signed by ${b.votes} of ${validators} validators</title>${g}</a>`;
    }
    box.innerHTML = `<svg width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" role="group" aria-label="The newest blocks">${s}</svg>`;
  }
  function loop(now) {
    draw(now);
    running = now - born < 1900 && from ? requestAnimationFrame(loop) : 0;
  }
  return {
    show(el, list, count) {
      box = el; validators = Math.max(1, count);
      const last = blocks.length ? blocks[0].height : null, tip = list.length ? list[0].height : null;
      const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
      if (tip === last && blocks.length && running) return;
      const added = last !== null && tip > last && !still ? Math.min(3, tip - last) : 0;
      blocks = list;
      if (added) { from = added; born = performance.now(); cancelAnimationFrame(running); running = requestAnimationFrame(loop); }
      else if (!running) { from = 0; born = -1e9; draw(performance.now()); }
    },
    redraw() { if (box && !running) { from = 0; draw(performance.now()); } },
  };
})();
addEventListener('resize', () => Chain.redraw());
addEventListener('themechange', () => Chain.redraw());

/** One block alone, for its own page. */
function blockSolid(b, validators) {
  const n = Math.max(1, Math.ceil(Math.sqrt(validators))), z = b.txs ? 0.5 + 0.6 * Math.min(1, Math.sqrt(b.txs / 300)) : 0.4;
  const pt = (x, y, h) => { const r = x * 0.825 - y * 0.565, a = x * 0.565 + y * 0.825; return `${(92 + r * 104).toFixed(1)} ${(170 - (h * 0.92 + a * 0.4) * 104).toFixed(1)}`; };
  const face = (c, ...l) => `<path fill="${c}" d="M${l.map((q) => pt(...q)).join('L')}Z"/>`;
  const [front, left] = b.txs ? ['#f3a712', '#b97408'] : ['#2a6c74', '#1a4f56'];
  let g = face(left, [0, 0, 0], [0, 1, 0], [0, 1, z], [0, 0, z]) + face(front, [0, 0, 0], [1, 0, 0], [1, 0, z], [0, 0, z]) + face('#0e3d44', [0, 0, z], [1, 0, z], [1, 1, z], [0, 1, z]);
  const c = 1 / n, gap = n > 5 ? 0.015 : 0.035, e = c - 2 * gap;
  for (let k = 0; k < Math.min(validators, n * n); k++) {
    const u = (k % n) * c + gap, v = 1 - (Math.floor(k / n) + 1) * c + gap;
    g += face(k < b.votes ? '#8ff0e4' : '#1d555c', [u, v, z], [u + e, v, z], [u + e, v + e, z], [u, v + e, z]);
  }
  return `<svg width="200" height="190" viewBox="20 0 170 178" aria-hidden="true">${g}</svg>`;
}
