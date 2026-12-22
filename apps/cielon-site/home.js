(() => {
  'use strict';

  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  // --- ORIGINAL CIELON CELESTIAL COMPASS ASTROLABE & WORKTREE ORBIT HERO ---
  const heroSection = document.getElementById('hero');
  const astrolabeCanvas = document.getElementById('astrolabe-canvas');
  const heroHdg = document.getElementById('hero-hdg');
  const orbitNodes = Array.from(document.querySelectorAll('.orbit-node'));

  const SLOT_ANGLES = {
    nw: -152 * (Math.PI / 180),
    w: 180 * (Math.PI / 180),
    sw: 152 * (Math.PI / 180),
    ne: -28 * (Math.PI / 180),
    e: 0,
    se: 28 * (Math.PI / 180)
  };

  const SLOT_COLORS = {
    nw: '#5C98FF',
    w: '#D49B4B',
    sw: '#6DE6F8',
    ne: '#FFA64F',
    e: '#62D96B',
    se: '#B49BFF'
  };

  // Sparse architectural celestial star coordinates
  const STARS = Array.from({ length: 52 }, (_, i) => {
    const s1 = Math.sin(i * 127.1 + 3.1) * 43758.5453;
    const s2 = Math.sin(i * 311.7 + 9.4) * 43758.5453;
    const s3 = Math.sin(i * 74.7 + 1.7) * 43758.5453;
    return {
      nx: s1 - Math.floor(s1),
      ny: s2 - Math.floor(s2),
      r: 0.65 + (s3 - Math.floor(s3)) * 1.15,
      phase: (s1 - Math.floor(s1)) * Math.PI * 2,
      speed: 0.6 + (s3 - Math.floor(s3)) * 1.1
    };
  });

  // 6 orbital worktree pulses gliding calmly around the astrolabe rings
  const ORBIT_ARCS = [
    { start: -0.9, span: 0.62, ring: 0.80, speed: 0.14, color: '#5C98FF' },
    { start: 0.4, span: 0.54, ring: 0.80, speed: -0.11, color: '#D49B4B' },
    { start: 2.1, span: 0.72, ring: 0.80, speed: 0.12, color: '#6DE6F8' },
    { start: -2.4, span: 0.48, ring: 0.94, speed: -0.09, color: '#62D96B' },
    { start: 1.3, span: 0.44, ring: 0.94, speed: 0.10, color: '#FFA64F' },
    { start: -0.2, span: 0.36, ring: 0.62, speed: 0.16, color: '#B49BFF' }
  ];

  const astroState = {
    w: 1440,
    h: 900,
    cx: 720,
    cy: 450,
    R: 380,
    rx: 520,
    ry: 270,
    visible: true,
    time: 2.4,
    lastNow: performance.now(),
    targetAngle: -0.72,
    angle: -0.72,
    pointerInside: false,
    activeSlot: 'w',
    pulsePackets: []
  };

  function layoutOrbitNodes() {
    if (!heroSection) return;
    const rect = heroSection.getBoundingClientRect();
    const w = Math.max(320, rect.width);
    const h = Math.max(580, rect.height);
    astroState.w = w;
    astroState.h = h;
    astroState.cx = w * 0.5;
    astroState.cy = h * 0.49;
    astroState.R = w < 720
      ? Math.min(w * 0.64, h * 0.43)
      : Math.min(w * 0.38, h * 0.46, 415);
    astroState.rx = Math.min(w * 0.425, 585);
    astroState.ry = Math.min(h * 0.33, 275);

    orbitNodes.forEach((node) => {
      const slot = node.dataset.slot;
      const a = SLOT_ANGLES[slot];
      if (a === undefined) return;
      const x = astroState.cx + Math.cos(a) * astroState.rx;
      const y = astroState.cy + Math.sin(a) * astroState.ry;
      node.style.setProperty('--ox', `${x.toFixed(1)}px`);
      node.style.setProperty('--oy', `${y.toFixed(1)}px`);
    });
  }

  function emitWorktreePulse(slot) {
    if (reducedMotion || !SLOT_ANGLES[slot]) return;
    astroState.pulsePackets.push({
      slot,
      t: 0,
      color: SLOT_COLORS[slot] || '#D49B4B'
    });
  }

  function sampleQuad(p0, p1, p2, u) {
    const m = 1 - u;
    return {
      x: m * m * p0.x + 2 * m * u * p1.x + u * u * p2.x,
      y: m * m * p0.y + 2 * m * u * p1.y + u * u * p2.y
    };
  }

  function drawAstrolabe(now) {
    if (!astrolabeCanvas || !heroSection) return;
    const dt = Math.min(0.05, (now - astroState.lastNow) / 1000);
    astroState.lastNow = now;
    if (!reducedMotion && astroState.visible) astroState.time += dt;

    // Smooth shortest-arc angular lerp for compass azimuth needle
    let diff = astroState.targetAngle - astroState.angle;
    while (diff > Math.PI) diff -= Math.PI * 2;
    while (diff < -Math.PI) diff += Math.PI * 2;
    astroState.angle += diff * (reducedMotion ? 1 : 0.12);

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.round(astroState.w);
    const h = Math.round(astroState.h);
    if (astrolabeCanvas.width !== Math.round(w * dpr) || astrolabeCanvas.height !== Math.round(h * dpr)) {
      astrolabeCanvas.width = Math.round(w * dpr);
      astrolabeCanvas.height = Math.round(h * dpr);
    }

    const ctx = astrolabeCanvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const { cx, cy, R, rx, ry, time } = astroState;

    // 1. Subtle deep-celestial lighting field (midnight cobalt + glacier glow + warm horizon whisper)
    const g1 = ctx.createRadialGradient(cx - R * 0.72, cy - R * 0.45, 0, cx - R * 0.72, cy - R * 0.45, R * 1.45);
    g1.addColorStop(0, 'rgba(42, 92, 188, 0.24)');
    g1.addColorStop(0.55, 'rgba(20, 48, 102, 0.08)');
    g1.addColorStop(1, 'rgba(6, 8, 14, 0)');
    ctx.fillStyle = g1;
    ctx.fillRect(0, 0, w, h);

    const g2 = ctx.createRadialGradient(cx + R * 0.78, cy - R * 0.2, 0, cx + R * 0.78, cy - R * 0.2, R * 1.25);
    g2.addColorStop(0, 'rgba(48, 166, 206, 0.14)');
    g2.addColorStop(1, 'rgba(6, 8, 14, 0)');
    ctx.fillStyle = g2;
    ctx.fillRect(0, 0, w, h);

    const g3 = ctx.createRadialGradient(cx, h * 0.96, 0, cx, h * 0.96, R * 1.35);
    g3.addColorStop(0, 'rgba(212, 155, 75, 0.16)');
    g3.addColorStop(0.5, 'rgba(138, 86, 36, 0.05)');
    g3.addColorStop(1, 'rgba(6, 8, 14, 0)');
    ctx.fillStyle = g3;
    ctx.fillRect(0, 0, w, h);

    // 2. Sparse crisp stars in outer dark space
    STARS.forEach((st) => {
      const x = st.nx * w;
      const y = st.ny * h;
      const distCenter = Math.hypot((x - cx) / 1.4, y - cy);
      if (distCenter < R * 0.56) return;
      const alpha = 0.14 + 0.26 * (0.5 + 0.5 * Math.sin(time * st.speed + st.phase));
      ctx.fillStyle = `rgba(226, 236, 255, ${alpha.toFixed(3)})`;
      ctx.beginPath();
      ctx.arc(x, y, st.r, 0, Math.PI * 2);
      ctx.fill();
    });

    // 3. Architectural meridian crosshairs (ultra-fine)
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.045)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(cx, 0);
    ctx.lineTo(cx, h);
    ctx.moveTo(0, cy);
    ctx.lineTo(w, cy);
    ctx.stroke();

    // 4. Concentric Celestial Compass Rings (slow mechanical chronometer rotation)
    const slowRot = time * 0.012;
    const counterRot = -time * 0.018;

    // Outer calibrated compass ring
    ctx.save();
    ctx.translate(cx, cy);
    ctx.rotate(slowRot);
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.095)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(0, 0, R, 0, Math.PI * 2);
    ctx.stroke();

    // 72 precision 5-degree ticks around the compass bezel
    for (let i = 0; i < 72; i++) {
      const a = (i / 72) * Math.PI * 2;
      const isCardinal = i % 18 === 0;
      const isMajor = i % 6 === 0;
      const len = isCardinal ? 14 : (isMajor ? 8 : 4);
      ctx.strokeStyle = isCardinal
        ? 'rgba(212, 155, 75, 0.72)'
        : (isMajor ? 'rgba(255, 255, 255, 0.28)' : 'rgba(255, 255, 255, 0.10)');
      ctx.beginPath();
      ctx.moveTo(Math.cos(a) * (R - len), Math.sin(a) * (R - len));
      ctx.lineTo(Math.cos(a) * R, Math.sin(a) * R);
      ctx.stroke();
    }
    ctx.restore();

    // Degree bearing labels at fixed cardinal points (desktop & tablet only so mobile copy stays spotless)
    if (w >= 720) {
      ctx.font = '400 10px "JetBrains Mono", monospace';
      ctx.fillStyle = 'rgba(212, 155, 75, 0.68)';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('000° N', cx, Math.max(82, cy - R - 14));
      ctx.fillText('180° S', cx, Math.min(h - 58, cy + R + 14));
    }

    // Middle elliptical orbital track connecting the 6 Navigator stations (desktop)
    if (w > 1120) {
      ctx.strokeStyle = 'rgba(255, 255, 255, 0.06)';
      ctx.setLineDash([2, 8]);
      ctx.beginPath();
      ctx.ellipse(cx, cy, rx, ry, 0, 0, Math.PI * 2);
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // Inner counter-rotating astrolabe ring
    ctx.save();
    ctx.translate(cx, cy);
    ctx.rotate(counterRot);
    ctx.strokeStyle = 'rgba(212, 155, 75, 0.14)';
    ctx.lineWidth = 1;
    ctx.setLineDash([4, 10]);
    ctx.beginPath();
    ctx.arc(0, 0, R * 0.80, 0, Math.PI * 2);
    ctx.stroke();
    ctx.setLineDash([]);

    ctx.strokeStyle = 'rgba(255, 255, 255, 0.045)';
    ctx.beginPath();
    ctx.arc(0, 0, R * 0.62, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();

    // 5. Luminous orbital trajectory arcs + gliding starlight beads
    ctx.globalCompositeOperation = 'lighter';
    const arcAlphaScale = w < 720 ? 0.55 : 1;
    ORBIT_ARCS.forEach((arc) => {
      const r = R * arc.ring;
      const a0 = arc.start + time * arc.speed;
      const a1 = a0 + arc.span;
      const hx = cx + Math.cos(a1) * r;
      const hy = cy + Math.sin(a1) * r;
      const tx = cx + Math.cos(a0) * r;
      const ty = cy + Math.sin(a0) * r;

      const grad = ctx.createLinearGradient(tx, ty, hx, hy);
      grad.addColorStop(0, 'rgba(255,255,255,0)');
      grad.addColorStop(0.7, arc.color);
      grad.addColorStop(1, '#FFFFFF');

      ctx.strokeStyle = grad;
      ctx.globalAlpha = 0.55 * arcAlphaScale;
      ctx.lineWidth = 1.4;
      ctx.beginPath();
      ctx.arc(cx, cy, r, a0, a1);
      ctx.stroke();

      // Leading starlight node
      ctx.fillStyle = '#FFFFFF';
      ctx.globalAlpha = 0.85 * arcAlphaScale;
      ctx.beginPath();
      ctx.arc(hx, hy, 2, 0, Math.PI * 2);
      ctx.fill();
    });

    // 6. Git Worktree Convergence Curves from the 6 Orbital Stations down to bottom-center `main` meridian
    if (w > 1120) {
      const mergeTarget = { x: cx, y: h - 44 };
      Object.entries(SLOT_ANGLES).forEach(([slot, angle], idx) => {
        const sx = cx + Math.cos(angle) * rx;
        const sy = cy + Math.sin(angle) * ry;
        const isSelected = slot === astroState.activeSlot;
        const side = sx < cx ? -1 : 1;
        const ctrl = { x: sx + side * -90, y: Math.max(sy + 140, h * 0.84) };
        const color = SLOT_COLORS[slot];

        ctx.strokeStyle = isSelected ? color : 'rgba(255, 255, 255, 0.14)';
        ctx.globalAlpha = isSelected ? 0.42 : 0.12;
        ctx.lineWidth = isSelected ? 1.35 : 1;
        ctx.beginPath();
        ctx.moveTo(sx, sy);
        ctx.quadraticCurveTo(ctrl.x, ctrl.y, mergeTarget.x, mergeTarget.y);
        ctx.stroke();

        // Calm periodic worktree diff pulse traveling from station to main
        const u = (time * 0.20 + idx * 0.17) % 1;
        const pt = sampleQuad({ x: sx, y: sy }, ctrl, mergeTarget, u);
        ctx.fillStyle = color;
        ctx.globalAlpha = isSelected ? 0.9 : 0.52;
        ctx.beginPath();
        ctx.arc(pt.x, pt.y, isSelected ? 2.4 : 1.6, 0, Math.PI * 2);
        ctx.fill();
      });

      // Click-triggered fast worktree merge packets
      for (let i = astroState.pulsePackets.length - 1; i >= 0; i--) {
        const p = astroState.pulsePackets[i];
        p.t += dt * 1.15;
        if (p.t > 1) {
          astroState.pulsePackets.splice(i, 1);
          continue;
        }
        const a = SLOT_ANGLES[p.slot];
        const sx = cx + Math.cos(a) * rx;
        const sy = cy + Math.sin(a) * ry;
        const side = sx < cx ? -1 : 1;
        const ctrl = { x: sx + side * -90, y: Math.max(sy + 140, h * 0.84) };
        const head = sampleQuad({ x: sx, y: sy }, ctrl, mergeTarget, p.t);
        const tail = sampleQuad({ x: sx, y: sy }, ctrl, mergeTarget, Math.max(0, p.t - 0.16));
        const grad = ctx.createLinearGradient(tail.x, tail.y, head.x, head.y);
        grad.addColorStop(0, 'rgba(255,255,255,0)');
        grad.addColorStop(0.65, p.color);
        grad.addColorStop(1, '#FFFFFF');
        ctx.strokeStyle = grad;
        ctx.globalAlpha = 0.95;
        ctx.lineWidth = 2.4;
        ctx.beginPath();
        ctx.moveTo(tail.x, tail.y);
        ctx.lineTo(head.x, head.y);
        ctx.stroke();
      }
    }

    // 7. Interactive Pointer Azimuth Bearing Marker on Outer Compass Bezel
    const bx0 = cx + Math.cos(astroState.angle) * (R * 0.80);
    const by0 = cy + Math.sin(astroState.angle) * (R * 0.80);
    const bx1 = cx + Math.cos(astroState.angle) * (R + 8);
    const by1 = cy + Math.sin(astroState.angle) * (R + 8);
    ctx.strokeStyle = '#D49B4B';
    ctx.globalAlpha = astroState.pointerInside ? 0.58 : 0.24;
    ctx.lineWidth = 1.25;
    ctx.beginPath();
    ctx.moveTo(bx0, by0);
    ctx.lineTo(bx1, by1);
    ctx.stroke();

    ctx.fillStyle = '#F5D08A';
    ctx.globalAlpha = astroState.pointerInside ? 0.95 : 0.45;
    ctx.beginPath();
    ctx.arc(cx + Math.cos(astroState.angle) * R, cy + Math.sin(astroState.angle) * R, 2.6, 0, Math.PI * 2);
    ctx.fill();

    ctx.globalCompositeOperation = 'source-over';
    ctx.globalAlpha = 1;

    if (!reducedMotion) {
      window.requestAnimationFrame(drawAstrolabe);
    }
  }

  if (heroSection) {
    layoutOrbitNodes();
    window.addEventListener('resize', layoutOrbitNodes);

    if (!reducedMotion) {
      heroSection.addEventListener('pointermove', (e) => {
        const r = heroSection.getBoundingClientRect();
        const mx = e.clientX - r.left;
        const my = e.clientY - r.top;
        astroState.pointerInside = true;
        astroState.targetAngle = Math.atan2(my - astroState.cy, mx - astroState.cx);
        if (heroHdg) {
          const deg = Math.round(((astroState.targetAngle * 180 / Math.PI) + 450) % 360);
          heroHdg.textContent = `HDG ${String(deg).padStart(3, '0')}°`;
        }
      });
      heroSection.addEventListener('pointerleave', () => {
        astroState.pointerInside = false;
      });
    }

    if ('IntersectionObserver' in window) {
      new IntersectionObserver((entries) => {
        astroState.visible = Boolean(entries[0]?.isIntersecting);
      }, { rootMargin: '180px 0px' }).observe(heroSection);
    }

    window.requestAnimationFrame(drawAstrolabe);
  }

  // --- CLOSING SECTION CELESTIAL COMPASS HORIZON CANVAS ---
  const closingSection = document.getElementById('get');
  const closingCanvas = document.getElementById('closing-astrolabe');
  let closingVisible = true;
  let closingTime = 1.2;
  let closingLast = performance.now();

  function drawClosingAstrolabe(now) {
    if (!closingCanvas || !closingSection) return;
    const dt = Math.min(0.05, (now - closingLast) / 1000);
    closingLast = now;
    if (!reducedMotion && closingVisible) closingTime += dt;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const r = closingSection.getBoundingClientRect();
    const w = Math.max(320, Math.round(r.width));
    const h = Math.max(320, Math.round(r.height));
    if (closingCanvas.width !== Math.round(w * dpr) || closingCanvas.height !== Math.round(h * dpr)) {
      closingCanvas.width = Math.round(w * dpr);
      closingCanvas.height = Math.round(h * dpr);
    }

    const ctx = closingCanvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const cx = w * 0.5;
    const cy = h * 0.92;
    const baseR = Math.min(w * 0.56, 680);

    // Subtle warm-gold & sapphire celestial horizon glow
    const horizonGlow = ctx.createRadialGradient(cx, h * 0.44, 0, cx, h * 0.44, baseR * 0.85);
    horizonGlow.addColorStop(0, 'rgba(38, 86, 174, 0.24)');
    horizonGlow.addColorStop(0.55, 'rgba(212, 155, 75, 0.12)');
    horizonGlow.addColorStop(1, 'rgba(6, 8, 14, 0)');
    ctx.fillStyle = horizonGlow;
    ctx.fillRect(0, 0, w, h);

    // Concentric compass horizon arcs
    [0.52, 0.74, 0.96].forEach((mult, idx) => {
      const rad = baseR * mult;
      ctx.save();
      ctx.translate(cx, cy);
      ctx.rotate(closingTime * (idx % 2 === 0 ? 0.01 : -0.014));
      ctx.strokeStyle = idx === 1 ? 'rgba(212, 155, 75, 0.20)' : 'rgba(255, 255, 255, 0.075)';
      ctx.lineWidth = 1;
      if (idx === 1) ctx.setLineDash([3, 12]);
      ctx.beginPath();
      ctx.arc(0, 0, rad, 0, Math.PI * 2);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.restore();
    });

    // Two gentle horizon starlight beads gliding along the middle arc
    ctx.globalCompositeOperation = 'lighter';
    [0, 1].forEach((k) => {
      const rad = baseR * 0.74;
      const a = -Math.PI * 0.82 + ((closingTime * 0.09 + k * 0.5) % 1) * (Math.PI * 0.64);
      const px = cx + Math.cos(a) * rad;
      const py = cy + Math.sin(a) * rad;
      ctx.fillStyle = k === 0 ? '#D49B4B' : '#6DE6F8';
      ctx.globalAlpha = 0.75;
      ctx.beginPath();
      ctx.arc(px, py, 2.2, 0, Math.PI * 2);
      ctx.fill();
    });
    ctx.globalCompositeOperation = 'source-over';
    ctx.globalAlpha = 1;

    if (!reducedMotion) {
      window.requestAnimationFrame(drawClosingAstrolabe);
    }
  }

  if (closingSection && 'IntersectionObserver' in window) {
    new IntersectionObserver((entries) => {
      closingVisible = Boolean(entries[0]?.isIntersecting);
    }, { rootMargin: '180px 0px' }).observe(closingSection);
  }
  if (closingCanvas) window.requestAnimationFrame(drawClosingAstrolabe);

  // --- Fixed Glass Nav + Visibility Pause Observer ---
  const siteNav = document.getElementById('site-nav');
  function syncNav() {
    if (!siteNav) return;
    siteNav.classList.toggle('is-glass', window.scrollY > 36);
  }
  syncNav();
  window.addEventListener('scroll', syncNav, { passive: true });

  if ('IntersectionObserver' in window) {
    const pauseIo = new IntersectionObserver((entries) => {
      entries.forEach((e) => e.target.classList.toggle('is-paused', !e.isIntersecting));
    }, { rootMargin: '200px 0px' });
    document.querySelectorAll('[data-observe-pause]').forEach((el) => pauseIo.observe(el));
  }

  // --- Progressive Scroll-Choreographed Reveals across the Main Page ---
  const revealNodes = Array.from(document.querySelectorAll('[data-reveal]'));
  const deckGrid = document.getElementById('deck-grid');

  if (!reducedMotion && 'IntersectionObserver' in window) {
    document.body.classList.add('has-reveal-io');

    const revealIo = new IntersectionObserver((entries, io) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          entry.target.classList.add('is-in');
          io.unobserve(entry.target);
        }
      });
    }, { threshold: 0.02, rootMargin: '0px 0px -12px 0px' });

    revealNodes.forEach((el) => {
      if (el.getBoundingClientRect().top < window.innerHeight * 0.96) {
        el.classList.add('is-in');
      } else {
        revealIo.observe(el);
      }
    });
    const panelEl = document.getElementById('router-panel');
    if (panelEl) {
      if (panelEl.getBoundingClientRect().top < window.innerHeight * 0.96) {
        panelEl.classList.add('is-in');
      } else {
        revealIo.observe(panelEl);
      }
    }
  }

  // Subtle scroll-linked parallax drift on footer wordmark
  const footerWordmark = document.querySelector('.footer__wordmark');
  if (footerWordmark && !reducedMotion) {
    let wmRaf = 0;
    function updateWordmark() {
      wmRaf = 0;
      const r = footerWordmark.getBoundingClientRect();
      const vh = window.innerHeight || 900;
      if (r.top < vh && r.bottom > 0) {
        const progress = Math.max(0, Math.min(1, (vh - r.top) / (vh + r.height)));
        const shift = (1 - progress) * 18;
        footerWordmark.style.setProperty('--wm-shift', `${shift.toFixed(1)}px`);
      }
    }
    window.addEventListener('scroll', () => {
      if (!wmRaf) wmRaf = window.requestAnimationFrame(updateWordmark);
    }, { passive: true });
    updateWordmark();
  }

  // --- AutoRouter Glowing Colored Fibres + Draggable Spring-Physics Corner Handle ---
  const fibresCanvas = document.getElementById('fibres-canvas');
  const routerPanel = document.getElementById('router-panel');
  const routerStage = document.querySelector('.router-stage');
  const dragChip = document.getElementById('rp-corner-chip');

  const HUE_HEX = {
    blue: '#5C98FF',
    orange: '#FFA64F',
    green: '#62D96B',
    violet: '#B49BFF'
  };
  const STRAND_COLORS = ['#5C98FF', '#6DE6F8', '#9C62FF', '#FFA64F', '#62D96B', '#FF6FAE'];
  const STRANDS = Array.from({ length: 56 }, (_, i) => {
    const t = i / 55;
    return {
      t,
      color: STRAND_COLORS[i % STRAND_COLORS.length],
      spread: (t - 0.5) * 2,
      phase: (i * 0.37) % 1,
      speed: 0.28 + ((i * 17) % 10) * 0.022
    };
  });

  const burstSparks = [];
  let activeHueHex = HUE_HEX.blue;

  function triggerFiberBurst(hex) {
    if (reducedMotion) return;
    for (let i = 0; i < 12; i++) {
      burstSparks.push({
        strandIdx: Math.floor((i / 12) * STRANDS.length),
        u: -i * 0.025,
        speed: 0.95 + (i % 4) * 0.14,
        color: hex
      });
    }
  }

  const spring = {
    dragging: false,
    startX: 0,
    startY: 0,
    x: 0,
    y: 0,
    vx: 0,
    vy: 0
  };

  if (dragChip && routerPanel && !reducedMotion) {
    dragChip.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      spring.dragging = true;
      spring.startX = e.clientX;
      spring.startY = e.clientY;
      spring.vx = 0;
      spring.vy = 0;
      routerPanel.classList.add('is-dragging');
      dragChip.setPointerCapture(e.pointerId);
    });

    dragChip.addEventListener('pointermove', (e) => {
      if (!spring.dragging) return;
      const dx = e.clientX - spring.startX;
      const dy = e.clientY - spring.startY;
      spring.x = Math.tanh(dx / 95) * 34;
      spring.y = Math.tanh(dy / 85) * 26;
      routerPanel.style.setProperty('--pull-x', `${spring.x.toFixed(2)}px`);
      routerPanel.style.setProperty('--pull-y', `${spring.y.toFixed(2)}px`);
    });

    function releaseDrag(e) {
      if (!spring.dragging) return;
      spring.dragging = false;
      routerPanel.classList.remove('is-dragging');
      if (e && dragChip.hasPointerCapture(e.pointerId)) {
        dragChip.releasePointerCapture(e.pointerId);
      }
      triggerFiberBurst(activeHueHex);
    }

    dragChip.addEventListener('pointerup', releaseDrag);
    dragChip.addEventListener('pointercancel', releaseDrag);
  }

  function sampleCubic(p0, p1, p2, p3, u) {
    const m = 1 - u;
    const m2 = m * m;
    const u2 = u * u;
    return {
      x: m2 * m * p0.x + 3 * m2 * u * p1.x + 3 * m * u2 * p2.x + u2 * u * p3.x,
      y: m2 * m * p0.y + 3 * m2 * u * p1.y + 3 * m * u2 * p2.y + u2 * u * p3.y
    };
  }

  let fibresVisible = true;
  let fibresTime = 4.0;
  let lastFrame = performance.now();

  function drawFibres(now) {
    if (!fibresCanvas || !routerStage) return;
    const dt = Math.min(0.05, (now - lastFrame) / 1000);
    lastFrame = now;

    if (!spring.dragging && (Math.abs(spring.x) > 0.05 || Math.abs(spring.y) > 0.05 || Math.abs(spring.vx) > 0.05 || Math.abs(spring.vy) > 0.05)) {
      const k = 220;
      const damping = 18;
      const ax = -k * spring.x - damping * spring.vx;
      const ay = -k * spring.y - damping * spring.vy;
      spring.vx += ax * dt;
      spring.vy += ay * dt;
      spring.x += spring.vx * dt;
      spring.y += spring.vy * dt;
      if (Math.abs(spring.x) < 0.08 && Math.abs(spring.vx) < 0.2) { spring.x = 0; spring.vx = 0; }
      if (Math.abs(spring.y) < 0.08 && Math.abs(spring.vy) < 0.2) { spring.y = 0; spring.vy = 0; }
      if (routerPanel) {
        routerPanel.style.setProperty('--pull-x', `${spring.x.toFixed(2)}px`);
        routerPanel.style.setProperty('--pull-y', `${spring.y.toFixed(2)}px`);
      }
    }

    const pullMag = Math.hypot(spring.x, spring.y) / 34;
    if (!reducedMotion && fibresVisible) fibresTime += dt * (1 + pullMag * 0.9);

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const sRect = routerStage.getBoundingClientRect();
    const w = Math.max(320, Math.round(sRect.width));
    const h = Math.max(400, Math.round(sRect.height));
    if (fibresCanvas.width !== Math.round(w * dpr) || fibresCanvas.height !== Math.round(h * dpr)) {
      fibresCanvas.width = Math.round(w * dpr);
      fibresCanvas.height = Math.round(h * dpr);
    }

    const ctx = fibresCanvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const pRect = routerPanel ? routerPanel.getBoundingClientRect() : null;
    const anchorX = pRect ? (pRect.left - sRect.left + pRect.width * 0.56) : w * 0.68;
    const anchorY = pRect ? (pRect.bottom - sRect.top - 12) : h * 0.45;
    const pinchX = w * 0.63 + spring.x * 1.45;
    const pinchY = Math.min(h - 90, anchorY + 130) + spring.y * 1.1;
    const endX = w * 0.78;
    const endY = h + 16;

    ctx.lineCap = 'round';
    ctx.globalCompositeOperation = 'lighter';

    const curves = new Array(STRANDS.length);

    STRANDS.forEach((s, idx) => {
      const p0 = { x: anchorX + s.spread * 110, y: anchorY - 40 + Math.abs(s.spread) * 28 };
      const p1 = { x: anchorX + s.spread * (155 + pullMag * 32) + spring.x * 0.7, y: anchorY + 70 + spring.y * 0.6 };
      const p2 = { x: pinchX + s.spread * (24 + pullMag * 12), y: pinchY };
      const p3 = { x: endX + s.spread * 130, y: endY };
      curves[idx] = [p0, p1, p2, p3];

      const isActiveMatch = s.color.toLowerCase() === activeHueHex.toLowerCase();
      ctx.strokeStyle = s.color;
      ctx.globalAlpha = isActiveMatch ? 0.34 : 0.21;
      ctx.lineWidth = isActiveMatch ? 1.25 : 1.05;
      ctx.beginPath();
      ctx.moveTo(p0.x, p0.y);
      ctx.bezierCurveTo(p1.x, p1.y, p2.x, p2.y, p3.x, p3.y);
      ctx.stroke();

      const headU = (s.phase + fibresTime * s.speed) % 1;
      const tailU = Math.max(0, headU - 0.14);
      const a = sampleCubic(p0, p1, p2, p3, tailU);
      const b = sampleCubic(p0, p1, p2, p3, headU);
      const grad = ctx.createLinearGradient(a.x, a.y, b.x, b.y);
      grad.addColorStop(0, 'rgba(255,255,255,0)');
      grad.addColorStop(0.65, s.color);
      grad.addColorStop(1, '#FFFFFF');

      ctx.strokeStyle = grad;
      ctx.globalAlpha = isActiveMatch ? 0.88 : 0.66;
      ctx.lineWidth = isActiveMatch ? 1.9 : 1.55;
      ctx.beginPath();
      for (let step = 0; step <= 8; step++) {
        const u = tailU + (headU - tailU) * (step / 8);
        const pt = sampleCubic(p0, p1, p2, p3, u);
        if (step === 0) ctx.moveTo(pt.x, pt.y);
        else ctx.lineTo(pt.x, pt.y);
      }
      ctx.stroke();
    });

    for (let i = burstSparks.length - 1; i >= 0; i--) {
      const sp = burstSparks[i];
      sp.u += dt * sp.speed;
      if (sp.u > 1.18) {
        burstSparks.splice(i, 1);
        continue;
      }
      if (sp.u <= 0) continue;
      const [p0, p1, p2, p3] = curves[sp.strandIdx % curves.length];
      const headU = Math.min(1, sp.u);
      const tailU = Math.max(0, headU - 0.18);
      const a = sampleCubic(p0, p1, p2, p3, tailU);
      const b = sampleCubic(p0, p1, p2, p3, headU);
      const grad = ctx.createLinearGradient(a.x, a.y, b.x, b.y);
      grad.addColorStop(0, 'rgba(255,255,255,0)');
      grad.addColorStop(0.55, sp.color);
      grad.addColorStop(1, '#FFFFFF');

      ctx.strokeStyle = grad;
      ctx.globalAlpha = 0.95 * (1 - Math.max(0, sp.u - 0.95) / 0.23);
      ctx.lineWidth = 2.3;
      ctx.beginPath();
      for (let step = 0; step <= 8; step++) {
        const u = tailU + (headU - tailU) * (step / 8);
        const pt = sampleCubic(p0, p1, p2, p3, u);
        if (step === 0) ctx.moveTo(pt.x, pt.y);
        else ctx.lineTo(pt.x, pt.y);
      }
      ctx.stroke();
    }

    ctx.globalCompositeOperation = 'source-over';
    ctx.globalAlpha = 1;

    if (!reducedMotion) {
      window.requestAnimationFrame(drawFibres);
    }
  }

  if (routerStage && 'IntersectionObserver' in window) {
    new IntersectionObserver((entries) => {
      fibresVisible = Boolean(entries[0]?.isIntersecting);
    }, { rootMargin: '160px 0px' }).observe(routerStage);
  }
  window.requestAnimationFrame(drawFibres);

  // --- Live Role-Routing Demo (clean native Mission Board rows) ---
  const ROUTES = [
    {
      hue: 'blue',
      wave: 'Wave 1 · Scout',
      prompt: 'Audit desktop and web OAuth callback handlers and map refresh token migration boundaries.',
      mark: 'assets/marks/antigravity.svg',
      invertMark: false,
      model: 'Antigravity · Gemini Neon XHigh',
      branch: 'shared checkout · read-only',
      rows: [
        { mark: 'assets/marks/antigravity.svg', invert: false, title: 'Map 6 OAuth callback handlers across apps/zgx and edge/src', stat: 'read-only', status: 'done' },
        { mark: 'assets/marks/claude.svg', invert: false, title: 'Implement PKCE S256 verifier & fallback refresh store', stat: '+142 -18', diff: true, status: 'working' },
        { mark: 'assets/marks/openai.svg', invert: true, title: 'Cross-harness review on commit 8f4a21c before merge', stat: 'queued', status: 'queued' }
      ],
      fleet: 'Auto Fleet ▾',
      state: 'Routing…'
    },
    {
      hue: 'orange',
      wave: 'Wave 2 · Implementer',
      prompt: 'Implement PKCE S256 verifier persistence and keep legacy refresh tokens backwards-compatible.',
      mark: 'assets/marks/claude.svg',
      invertMark: false,
      model: 'Claude Code · Sonnet 4',
      branch: 'cielon/swift-raven · isolated worktree',
      rows: [
        { mark: 'assets/marks/claude.svg', invert: false, title: 'PKCE verifier & state persistence store', stat: '+142 -18', diff: true, status: 'working' },
        { mark: 'assets/marks/openai.svg', invert: true, title: 'Refresh token backwards-compatibility tests', stat: '+86 -12', diff: true, status: 'working' },
        { mark: 'assets/marks/antigravity.svg', invert: false, title: 'Scout audit of OAuth callback routes', stat: '+19 -4', diff: true, status: 'done' }
      ],
      fleet: 'Cross-Review ▾',
      state: '2 worktrees'
    },
    {
      hue: 'green',
      wave: 'Wave 2 · Reviewer',
      prompt: 'Audit exact commit 8f4a21c on cielon/swift-raven for token replay, race conditions, and rollback safety.',
      mark: 'assets/marks/openai.svg',
      invertMark: true,
      model: 'Codex · GPT-6.3 Astra Max',
      branch: 'cross-harness audit · read-only',
      rows: [
        { mark: 'assets/marks/openai.svg', invert: true, title: 'Cross-harness diff audit on commit 8f4a21c', stat: 'APPROVED', status: 'done' },
        { mark: 'assets/marks/claude.svg', invert: false, title: 'Sequential merge & worktree hibernation', stat: 'ready', status: 'working' },
        { mark: 'assets/marks/antigravity.svg', invert: false, title: 'Integration suite & lint verification', stat: '44/44', status: 'done' }
      ],
      fleet: 'Reviewer On ▾',
      state: 'APPROVED'
    },
    {
      hue: 'violet',
      wave: 'Multiplayer · Shared thread',
      prompt: 'Maya (Viewer) whispered: "Reuse the original idempotency key on retry so gateway drops never double-charge."',
      mark: 'assets/marks/claude.svg',
      invertMark: false,
      model: 'Team Whisper · Promoted to draft',
      branch: 'edge.cielon.dev · Ed25519 link',
      rows: [
        { mark: 'assets/marks/claude.svg', invert: false, title: 'Checkout retry wrapper in src/checkout.ts', stat: '+14 -3', diff: true, status: 'done' },
        { mark: 'assets/marks/openai.svg', invert: true, title: 'Await human approval: npm test -- --pkce', stat: 'needs you', status: 'working' },
        { mark: 'assets/marks/antigravity.svg', invert: false, title: 'Teammates inspect live diffs as Viewer by default', stat: '2 online', status: 'done' }
      ],
      fleet: 'Multiplayer ▾',
      state: 'Needs you'
    }
  ];

  const routeTabs = Array.from(document.querySelectorAll('[data-route-idx]'));
  const rpRoleBar = document.getElementById('rp-role-bar');
  const rpWave = document.getElementById('rp-wave');
  const rpPrompt = document.getElementById('rp-prompt');
  const rpMark = document.getElementById('rp-mark');
  const rpModel = document.getElementById('rp-model');
  const rpBranch = document.getElementById('rp-branch');
  const rpRows = Array.from(document.querySelectorAll('.rp-row'));
  const rpNote = document.getElementById('rp-foot-note');
  const rpCornerState = document.getElementById('rp-corner-state');

  let currentRoute = 0;
  let routeTimer = null;

  function syncRoleBar(instant) {
    const activeTab = routeTabs[currentRoute];
    if (!rpRoleBar || !activeTab) return;
    if (instant) rpRoleBar.style.transition = 'none';
    rpRoleBar.style.width = `${activeTab.offsetWidth}px`;
    rpRoleBar.style.transform = `translate3d(${activeTab.offsetLeft}px, 0, 0)`;
    if (instant) {
      rpRoleBar.getBoundingClientRect();
      rpRoleBar.style.transition = '';
    }
  }

  function formatStat(el, text, isDiff) {
    if (!el) return;
    if (isDiff) {
      const parts = text.split(' ');
      el.innerHTML = `<em class="add">${parts[0]}</em> <em class="del">${parts[1] || ''}</em>`;
    } else {
      el.textContent = text;
    }
  }

  function applyRoute(idx, stopAuto) {
    currentRoute = ((idx % ROUTES.length) + ROUTES.length) % ROUTES.length;
    const r = ROUTES[currentRoute];
    activeHueHex = HUE_HEX[r.hue] || HUE_HEX.blue;

    if (routerPanel) routerPanel.dataset.hue = r.hue;
    routeTabs.forEach((btn, i) => {
      const active = i === currentRoute;
      btn.classList.toggle('is-active', active);
      btn.setAttribute('aria-selected', active ? 'true' : 'false');
    });
    syncRoleBar();

    if (rpWave) rpWave.textContent = r.wave;
    if (rpPrompt) {
      if (!reducedMotion) {
        rpPrompt.classList.add('is-fading');
        window.setTimeout(() => {
          rpPrompt.textContent = r.prompt;
          rpPrompt.classList.remove('is-fading');
        }, 120);
      } else {
        rpPrompt.textContent = r.prompt;
      }
    }
    if (rpMark) {
      rpMark.src = r.mark;
      rpMark.classList.toggle('mark-invert', r.invertMark);
    }
    if (rpModel) rpModel.textContent = r.model;
    if (rpBranch) rpBranch.textContent = r.branch;
    if (rpNote) rpNote.textContent = r.fleet;
    if (rpCornerState) rpCornerState.textContent = r.state;

    r.rows.forEach((row, i) => {
      const rowEl = rpRows[i];
      const markEl = document.getElementById(`rp-r${i + 1}-mark`);
      const titleEl = document.getElementById(`rp-v${i + 1}`);
      const statEl = document.getElementById(`rp-s${i + 1}`);
      const stEl = document.getElementById(`rp-st${i + 1}`);
      if (markEl) {
        markEl.src = row.mark;
        markEl.classList.toggle('mark-invert', row.invert);
      }
      if (titleEl) titleEl.textContent = row.title;
      formatStat(statEl, row.stat, row.diff);
      if (stEl) stEl.className = `rp-status is-${row.status}`;
      if (rowEl && !reducedMotion) {
        rowEl.classList.add('is-entering');
        window.setTimeout(() => rowEl.classList.remove('is-entering'), 50 + i * 70);
      }
    });

    triggerFiberBurst(activeHueHex);

    if (stopAuto && routeTimer) {
      window.clearInterval(routeTimer);
      routeTimer = null;
    }
  }

  routeTabs.forEach((btn, i) => btn.addEventListener('click', () => applyRoute(i, true)));
  syncRoleBar(true);
  document.fonts?.ready.then(() => syncRoleBar(true));
  window.addEventListener('resize', () => syncRoleBar(true));

  if (!reducedMotion) {
    routeTimer = window.setInterval(() => {
      if (fibresVisible && !spring.dragging) applyRoute(currentRoute + 1, false);
    }, 5200);
  }

  // --- 16 Robot Navigators Precision Flight Deck ---
  const CAPTAINS = [
    { file: '01-glacier-blue.webp', name: 'Glacier Blue', fleet: 'Auto Fleet', desc: 'Steady polar navigator keeping long multi-wave refactors calm, ordered, and cleanly merged.' },
    { file: '02-golden-amber.webp', name: 'Golden Amber', fleet: 'Cross-Review Fleet', desc: 'Sunlit observatory strategist mapping architecture changes before a single edit lands.' },
    { file: '03-lime-mint.webp', name: 'Lime Mint', fleet: 'Auto Fleet', desc: 'Crisp test-first captain spotting edge cases and keeping verification suites green.' },
    { file: '04-cyberpunk-violet.webp', name: 'Cyberpunk Violet', fleet: 'Cloud Parallel Fleet', desc: 'High-speed parallel orchestrator coordinating concurrent worktrees through neon night runs.' },
    { file: '05-sakura-pink.webp', name: 'Sakura Pink', fleet: 'Cross-Review Fleet', desc: 'Detail-minded craft captain focused on typography, animation curves, and UI polish.' },
    { file: '06-coral-sunset.webp', name: 'Coral Sunset', fleet: 'Auto Fleet', desc: 'Coastal lighthouse captain keeping multiplayer threads warm, readable, and unblocked.' },
    { file: '07-volcanic-ruby.webp', name: 'Volcanic Ruby', fleet: 'Cross-Review Fleet', desc: 'Relentless debugger diving deep into race conditions and stubborn build failures.' },
    { file: '08-ocean-teal.webp', name: 'Ocean Teal', fleet: 'Cloud Parallel Fleet', desc: 'Deep-water systems navigator specializing in sync protocols, RPCs, and data safety.' },
    { file: '09-cyber-charcoal.webp', name: 'Cyber Charcoal', fleet: 'Cross-Review Fleet', desc: 'No-nonsense server-room engineer auditing permissions, worktree safety, and lock order.' },
    { file: '10-steampunk-bronze.webp', name: 'Steampunk Bronze', fleet: 'Auto Fleet', desc: 'Chartroom veteran pairing precision tooling with clean git history and recovery refs.' },
    { file: '11-lavender-sky.webp', name: 'Lavender Sky', fleet: 'Cross-Review Fleet', desc: 'Calm cross-harness mediator routing work smoothly between Claude, Codex, and Antigravity.' },
    { file: '12-forest-moss.webp', name: 'Forest Moss', fleet: 'Auto Fleet', desc: 'Patient maintainer tending migrations, dependency upgrades, and cleanup waves.' },
    { file: '13-snow-white.webp', name: 'Snow White', fleet: 'Auto Fleet', desc: 'Quiet aurora specialist keeping docs, release manifests, and installers spotless.' },
    { file: '14-cosmic-navy.webp', name: 'Cosmic Navy', fleet: 'Cross-Review Fleet', desc: 'Deep-space mission commander orchestrating multi-wave refactors and cross-harness reviews end to end.' },
    { file: '15-autumn-amber.webp', name: 'Autumn Amber', fleet: 'Auto Fleet', desc: 'Warm studio collaborator turning private team whispers into crisp implementation briefs.' },
    { file: '16-matrix-green.webp', name: 'Matrix Green', fleet: 'Cloud Parallel Fleet', desc: 'Terminal-native specialist living in CLI flags, benchmarks, and shell verification.' }
  ];

  const deckReticle = document.getElementById('deck-reticle');
  const spotImg = document.getElementById('spot-img');
  const spotCode = document.getElementById('spot-code');
  const spotName = document.getElementById('spot-name');
  const spotDesc = document.getElementById('spot-desc');
  const spotFleet = document.getElementById('spot-fleet');
  const spotAssign = document.getElementById('spot-assign');
  const spotBtnLabel = document.getElementById('spot-btn-label');
  const heroCapImg = document.getElementById('hero-cap-img');
  const heroCapLabel = document.getElementById('hero-cap-label');

  let selectedIdx = 13; // Cosmic Navy default
  let deckCells = [];
  let scrambleTimer = null;

  function moveReticle(cell, instant) {
    if (!deckReticle || !cell) return;
    if (instant) deckReticle.style.transition = 'none';
    deckReticle.style.width = `${cell.offsetWidth}px`;
    deckReticle.style.height = `${cell.offsetHeight}px`;
    deckReticle.style.transform = `translate3d(${cell.offsetLeft}px, ${cell.offsetTop}px, 0)`;
    if (instant) {
      deckReticle.getBoundingClientRect();
      deckReticle.style.transition = '';
    }
  }

  function decodeCode(targetText) {
    if (!spotCode) return;
    if (scrambleTimer) window.clearInterval(scrambleTimer);
    if (reducedMotion) {
      spotCode.textContent = targetText;
      return;
    }
    const chars = '0123456789ABCDEF/';
    let frame = 0;
    const total = 8;
    scrambleTimer = window.setInterval(() => {
      frame += 1;
      const locked = Math.floor((frame / total) * targetText.length);
      let out = '';
      for (let i = 0; i < targetText.length; i++) {
        out += i < locked || targetText[i] === ' ' ? targetText[i] : chars[(frame * 7 + i * 3) % chars.length];
      }
      spotCode.textContent = out;
      if (frame >= total) {
        spotCode.textContent = targetText;
        window.clearInterval(scrambleTimer);
        scrambleTimer = null;
      }
    }, 28);
  }

  function syncActiveCaptain(idx) {
    const c = CAPTAINS[idx];
    const src = `assets/navigators/${c.file}`;
    if (heroCapImg) heroCapImg.src = src;
    if (heroCapLabel) heroCapLabel.textContent = `${c.name} on deck · 16 Navigators · 12 coding agents`;
    document.querySelectorAll('.sync-cap-img').forEach((el) => { el.src = src; });
  }

  function selectCaptain(idx, animateSwap) {
    selectedIdx = ((idx % CAPTAINS.length) + CAPTAINS.length) % CAPTAINS.length;
    const c = CAPTAINS[selectedIdx];
    const src = `assets/navigators/${c.file}`;
    const codeText = `NAVIGATOR ${String(selectedIdx + 1).padStart(2, '0')} / 16`;

    if (animateSwap && spotImg && !reducedMotion) {
      spotImg.classList.add('is-swapping');
      window.setTimeout(() => {
        spotImg.src = src;
        spotImg.alt = `${c.name} Navigator`;
        spotImg.classList.remove('is-swapping');
      }, 130);
    } else if (spotImg) {
      spotImg.src = src;
      spotImg.alt = `${c.name} Navigator`;
    }

    if (animateSwap) decodeCode(codeText);
    else if (spotCode) spotCode.textContent = codeText;

    if (spotName) spotName.textContent = c.name;
    if (spotDesc) spotDesc.textContent = c.desc;
    if (spotFleet) spotFleet.textContent = c.fleet;

    deckCells.forEach((cell, i) => {
      cell.setAttribute('aria-selected', i === selectedIdx ? 'true' : 'false');
    });
    moveReticle(deckCells[selectedIdx]);
  }

  // Wire Hero Orbital Navigator Stations <-> Astrolabe & Flight Deck
  orbitNodes.forEach((node) => {
    const slot = node.dataset.slot;
    const capIdx = Number(node.dataset.capIdx);

    node.addEventListener('pointerenter', () => {
      astroState.activeSlot = slot;
      orbitNodes.forEach((n) => n.classList.toggle('is-active', n === node));
      emitWorktreePulse(slot);
    });

    node.addEventListener('click', () => {
      astroState.activeSlot = slot;
      orbitNodes.forEach((n) => n.classList.toggle('is-active', n === node));
      emitWorktreePulse(slot);
      if (!Number.isNaN(capIdx)) {
        selectCaptain(capIdx, true);
        syncActiveCaptain(capIdx);
      }
    });
  });

  if (deckGrid) {
    CAPTAINS.forEach((c, idx) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'nav-cell';
      btn.setAttribute('role', 'option');
      btn.setAttribute('aria-selected', idx === selectedIdx ? 'true' : 'false');
      const row = Math.floor(idx / 4);
      const col = idx % 4;
      btn.style.setProperty('--stagger', `${(row + col) * 32}ms`);
      btn.innerHTML = `<img src="assets/navigators/${c.file}" width="62" height="62" alt="" loading="lazy"><span>${c.name}</span>`;
      btn.addEventListener('click', () => selectCaptain(idx, true));

      btn.addEventListener('keydown', (e) => {
        const cols = window.innerWidth <= 720 ? 2 : 4;
        let next = null;
        if (e.key === 'ArrowRight') next = (idx + 1) % CAPTAINS.length;
        else if (e.key === 'ArrowLeft') next = (idx - 1 + CAPTAINS.length) % CAPTAINS.length;
        else if (e.key === 'ArrowDown') next = (idx + cols) % CAPTAINS.length;
        else if (e.key === 'ArrowUp') next = (idx - cols + CAPTAINS.length) % CAPTAINS.length;
        if (next !== null) {
          e.preventDefault();
          selectCaptain(next, true);
          deckCells[next]?.focus();
        }
      });

      btn.addEventListener('pointermove', (e) => {
        if (reducedMotion) return;
        const r = btn.getBoundingClientRect();
        const px = (e.clientX - r.left) / r.width;
        const py = (e.clientY - r.top) / r.height;
        btn.style.setProperty('--mx', `${(px * 100).toFixed(1)}%`);
        btn.style.setProperty('--my', `${(py * 100).toFixed(1)}%`);
        btn.style.setProperty('--tilt-y', `${((px - 0.5) * 14).toFixed(2)}deg`);
        btn.style.setProperty('--tilt-x', `${((0.5 - py) * 14).toFixed(2)}deg`);
      });
      btn.addEventListener('pointerleave', () => {
        btn.style.setProperty('--tilt-x', '0deg');
        btn.style.setProperty('--tilt-y', '0deg');
      });

      deckGrid.appendChild(btn);
      deckCells.push(btn);
    });

    moveReticle(deckCells[selectedIdx], true);
    document.fonts?.ready.then(() => moveReticle(deckCells[selectedIdx], true));
    if ('ResizeObserver' in window) {
      new ResizeObserver(() => moveReticle(deckCells[selectedIdx], true)).observe(deckGrid);
    }
    window.addEventListener('resize', () => moveReticle(deckCells[selectedIdx], true));

    if (!reducedMotion && 'IntersectionObserver' in window) {
      const rect = deckGrid.getBoundingClientRect();
      if (rect.top > window.innerHeight * 0.96) {
        deckGrid.classList.add('is-awaiting');
        const deckRevealIo = new IntersectionObserver((entries, io) => {
          if (entries[0]?.isIntersecting) {
            deckGrid.classList.remove('is-awaiting');
            io.unobserve(deckGrid);
          }
        }, { threshold: 0.12 });
        deckRevealIo.observe(deckGrid);
      }
    }

    let deckHovering = false;
    let deckVisible = false;
    let patrolIdx = 0;
    deckGrid.addEventListener('pointerenter', () => {
      deckHovering = true;
      deckCells.forEach((c) => c.classList.remove('is-patrol'));
    });
    deckGrid.addEventListener('pointerleave', () => { deckHovering = false; });

    if ('IntersectionObserver' in window) {
      new IntersectionObserver((entries) => {
        deckVisible = Boolean(entries[0]?.isIntersecting);
      }, { threshold: 0.2 }).observe(deckGrid);
    }

    if (!reducedMotion) {
      window.setInterval(() => {
        if (!deckVisible || deckHovering || !deckCells.length) return;
        deckCells.forEach((c) => c.classList.remove('is-patrol'));
        const next = deckCells[patrolIdx % deckCells.length];
        if (next && next.getAttribute('aria-selected') !== 'true') {
          next.style.setProperty('--mx', '50%');
          next.style.setProperty('--my', '42%');
          next.classList.add('is-patrol');
          window.setTimeout(() => next.classList.remove('is-patrol'), 1200);
        }
        patrolIdx = (patrolIdx + 3) % deckCells.length;
      }, 2400);
    }
  }

  spotAssign?.addEventListener('click', () => {
    const c = CAPTAINS[selectedIdx];
    syncActiveCaptain(selectedIdx);
    triggerFiberBurst(activeHueHex);
    if (spotBtnLabel) {
      spotBtnLabel.textContent = `${c.name} active on router`;
      window.setTimeout(() => { spotBtnLabel.textContent = 'Assign captain to router'; }, 2200);
    }
  });
})();
