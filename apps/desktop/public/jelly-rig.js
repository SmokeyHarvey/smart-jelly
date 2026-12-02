/* Jelly swimming rig.
   Bell contracts fast and refills slowly; three arms lag and curl on their
   own. Modes: "idle" drifts gently in place, "follow" swims after the
   pointer inside its canvas. A click gives one stronger stroke. */
(function () {
  const TAU = Math.PI * 2;
  const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
  const smooth = v => { v = clamp(v, 0, 1); return v * v * (3 - 2 * v); };
  const RES = 640, ROOT = 330, CENTER = 320;

  function contraction(p) {
    p = ((p % 1) + 1) % 1;
    if (p < .24) return smooth(p / .24);
    if (p < .78) return 1 - smooth((p - .24) / .54);
    return 0;
  }
  function splitAt(y) {
    const stops = [[318, 200], [360, 200], [400, 194], [450, 178], [512, 166]];
    for (let i = 1; i < stops.length; i++) if (y <= stops[i][0]) {
      const a = stops[i - 1], b = stops[i], t = clamp((y - a[0]) / (b[0] - a[0]), 0, 1);
      return a[1] + (b[1] - a[1]) * t;
    }
    return 166;
  }

  function mount(canvas, opts) {
    const o = Object.assign({ src: '', mode: 'idle', size: 220, drift: 1, clickStroke: true, speed: 1 }, opts || {});
    const ctx = canvas.getContext('2d');
    const body = document.createElement('canvas'); body.width = RES; body.height = RES;
    const bctx = body.getContext('2d');
    const reduced = matchMedia('(prefers-reduced-motion: reduce)');
    let W = canvas.clientWidth, H = canvas.clientHeight;
    const dpr = Math.min(devicePixelRatio || 1, 2);
    let image = null, armLayers = [];
    let x = 0, y = 0, tx = 0, ty = 0, vx = 0, vy = 0, angle = 0, time = 0, phase = 0;
    let last = 0, frame = 0, boost = 1, following = false, armLag = 0, turnRate = 0;
    const size = o.size;

    function fit() {
      W = canvas.clientWidth || W; H = canvas.clientHeight || H;
      canvas.width = Math.round(W * dpr); canvas.height = Math.round(H * dpr);
    }
    function buildRig(source) {
      // Normalise any source to the 512 grid the rig was authored on.
      const base = document.createElement('canvas'); base.width = 512; base.height = 512;
      base.getContext('2d').drawImage(source, 0, 0, 512, 512);
      image = base;
      armLayers = [0, 1, 2].map(index => {
        const layer = document.createElement('canvas'); layer.width = 512; layer.height = 512;
        const paint = layer.getContext('2d');
        for (let yy = 318; yy < 512; yy++) {
          const left = splitAt(yy), right = 512 - left;
          const x0 = index === 0 ? 0 : index === 1 ? left : right;
          const x1 = index === 0 ? left : index === 1 ? right : 512;
          paint.drawImage(image, x0, yy, x1 - x0, 1, x0, yy, x1 - x0, 1);
        }
        return layer;
      });
    }
    function drawBody(c) {
      bctx.clearRect(0, 0, RES, RES);
      const rest = reduced.matches;
      const roots = [157, 256, 355];
      const neck = 1 - c * .31;
      const rootY = 30 + ROOT * (1 + c * .14) - c * 14;
      for (const index of [0, 2, 1]) {
        const side = index - 1, root = roots[index];
        const delayed = rest ? 0 : contraction(phase - [.065, .12, .09][index]);
        const recovery = rest ? 0 : Math.sin(Math.PI * clamp((phase - .3) / .65, 0, 1));
        const stretch = 1 + .30 * delayed - .09 * recovery;
        const thickness = 1 - .20 * delayed;
        const anchor = CENTER + (root - 256) * neck;
        const curve = u => {
          const gather = side * (-78 * delayed + 28 * recovery) * u * u;
          const wave = rest ? 0 : Math.sin(TAU * phase - u * 3.5 + index * .72) * 20 * Math.pow(u, 1.7);
          const turn = -turnRate * 32 * u * u;
          return gather + wave + turn;
        };
        for (let sy = 318; sy < 512; sy += 2) {
          const u = clamp((sy - ROOT) / (512 - ROOT), 0, 1);
          const next = Math.min(1, u + .012);
          const offset = curve(u);
          const slope = next > u ? (curve(next) - offset) / ((next - u) * (512 - ROOT) * stretch) : 0;
          const cx = anchor + offset, cy = rootY + (sy - ROOT) * stretch;
          bctx.save(); bctx.translate(cx, cy); bctx.rotate(-Math.atan(slope));
          bctx.drawImage(armLayers[index], 0, sy, 512, Math.min(2, 512 - sy), -root * thickness, 0, 512 * thickness, 2 * stretch + .65);
          bctx.restore();
        }
      }
      const flare = rest ? 0 : Math.sin(Math.PI * clamp((phase - .40) / .50, 0, 1)) * .035;
      for (let sy = 0; sy < 360; sy += 2) {
        const rim = Math.pow(sy / 360, 1.8);
        const sx = 1 - c * (.06 + .25 * rim) + flare * rim;
        const dx = CENTER - 256 * sx;
        const dy = 30 + sy * (1 + c * .14) - c * 14;
        bctx.drawImage(image, 0, sy, 512, 2, dx, dy, 512 * sx, 2 * (1 + c * .14) + .5);
      }
    }
    function blit() {
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, W, H);
      ctx.save();
      ctx.translate(x + size / 2, y + size / 2);
      ctx.rotate(angle);
      ctx.drawImage(body, -size / 2, -size / 2, size, size);
      ctx.restore();
    }
    function bounds() {
      const m = size * .1;
      const maxX = Math.max(m, W - size - m), maxY = Math.max(m, H - size - m);
      tx = clamp(tx, m, maxX); ty = clamp(ty, m, maxY);
      if (x < m || x > maxX) { x = clamp(x, m, maxX); vx = 0; }
      if (y < m || y > maxY) { y = clamp(y, m, maxY); vy = 0; }
    }
    function home() { return [W / 2 - size / 2, H / 2 - size / 2]; }
    function tick(now) {
      frame = 0; if (document.hidden || reduced.matches || !image) return;
      const dt = Math.min((now - last) / 1000 || .016, .033) * o.speed; last = now; time += dt;
      if (!following) {
        const [hx, hy] = home();
        tx = hx + Math.sin(time * .27) * Math.min(38 * o.drift, W * .18);
        ty = hy - Math.sin(time * .39) * Math.min(24 * o.drift, H * .15);
        bounds();
      }
      const dx = tx - x, dy = ty - y, distance = Math.hypot(dx, dy);
      if (distance > 8) {
        const wanted = Math.atan2(dy, dx) + Math.PI / 2;
        const difference = Math.atan2(Math.sin(wanted - angle), Math.cos(wanted - angle));
        const turn = clamp(difference, -dt * 2, dt * 2);
        angle += turn; turnRate += (turn / dt - turnRate) * (1 - Math.exp(-dt * 5));
      }
      if (distance <= 8) { turnRate *= Math.exp(-dt * 5); angle *= Math.exp(-dt * 1.2); }
      const period = distance > 190 ? 1.28 : 1.72;
      phase += dt / period;
      if (phase >= 1) { phase %= 1; boost = 1; }
      const c = contraction(phase);
      armLag += (c - armLag) * (1 - Math.exp(-dt * 5));
      const jet = phase > .055 && phase < .31 ? Math.sin(Math.PI * (phase - .055) / .255) : 0;
      const arrival = smooth(distance / 85);
      const desiredAngle = Math.atan2(dy, dx) + Math.PI / 2;
      const alignment = Math.max(0, Math.cos(desiredAngle - angle));
      const force = jet * 620 * arrival * alignment * boost;
      vx += Math.sin(angle) * force * dt;
      vy -= Math.cos(angle) * force * dt;
      const drag = distance < 35 ? 3.8 : 1.55;
      vx *= Math.exp(-drag * dt); vy *= Math.exp(-drag * dt);
      x += vx * dt; y += vy * dt; bounds();
      if (distance < 2 && Math.hypot(vx, vy) < 2) { x = tx; y = ty; vx = vy = 0; }
      drawBody(c); blit();
      frame = requestAnimationFrame(tick);
    }
    function resume() { if (!frame && !document.hidden && image) { last = performance.now(); frame = requestAnimationFrame(tick); } }
    function guide(e) {
      if (o.mode !== 'follow') return;
      const r = canvas.getBoundingClientRect();
      const px = e.clientX - r.left, py = e.clientY - r.top;
      if (px < 0 || py < 0 || px > r.width || py > r.height) return;
      following = true;
      tx = px + 20; ty = py - size * .5;
      if (tx + size > W) tx = px - size - 20;
      bounds();
    }
    function stroke() {
      if (!o.clickStroke) return;
      phase = 0; boost = 1.5;
      if (Math.hypot(tx - x, ty - y) < 40) { tx = x + Math.sin(angle) * 100; ty = y - Math.cos(angle) * 100; bounds(); }
      resume();
    }
    const onVisibility = () => { if (document.hidden) { cancelAnimationFrame(frame); frame = 0; } else resume(); };
    canvas.addEventListener('click', stroke);
    window.addEventListener('pointermove', guide, { passive: true });
    document.addEventListener('visibilitychange', onVisibility);
    let alive = true;
    const img = new Image(); img.crossOrigin = 'anonymous';
    img.onload = () => { if (!alive) return; fit(); buildRig(img); const [hx, hy] = home(); x = tx = hx; y = ty = hy; drawBody(0); blit(); resume(); };
    img.src = o.src;
    fit();
    function destroy() {
      alive = false; image = null;
      cancelAnimationFrame(frame); frame = 0;
      canvas.removeEventListener('click', stroke);
      window.removeEventListener('pointermove', guide);
      document.removeEventListener('visibilitychange', onVisibility);
    }
    return { stroke, destroy, canvas };
  }
  window.JellyRig = { mount };
})();
