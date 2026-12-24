/* Cielon Horizon — Production homepage interactions & shaders */
/* Shared Cielon Horizon data, shaders & Wave Dock physics
   Derived directly from apps/zgx/ui/templates/cielon-horizon/ */

window.HORIZON_NAVIGATORS = [
  { id: "atlas",   num: 1,  name: "Atlas",   colorway: "Glacier Blue",     mission: "Passkey sign-in",    project: "Cielon",  status: "Needs review", tone: "warn", agents: 5, marks: ["openai", "claude", "antigravity"], img: "assets/horizon/navigators/01-glacier-blue.webp",     sky: ["#a1dcff", "#487ce3", "#473690", "#151933"], orbitTasks: [
    { role: "Auth audit", status: "Complete", state: "done", mark: "antigravity", diff: "read-only", note: "Mapped WebAuthn challenge & session endpoints." },
    { role: "Passkey API", status: "Needs review", state: "warn", mark: "claude", diff: "+148 -19", note: "Implemented Ed25519 challenge verification & recovery." },
    { role: "UI sheet", status: "Building", state: "work", mark: "openai", diff: "+84 -12", note: "Native passkey enrollment prompt in Settings." },
    { role: "E2E tests", status: "Queued", state: "wait", mark: "claude", diff: "queued", note: "Waiting on Passkey API approval to run suite." }
  ]},
  { id: "sol",     num: 6,  name: "Sol",     colorway: "Coral Sunset",     mission: "Desktop updater",    project: "Cielon",  status: "Needs input",  tone: "warn", agents: 3, marks: ["openai", "claude"], img: "assets/horizon/navigators/06-coral-sunset.webp",     sky: ["#ffda91", "#fc8059", "#a43d3b", "#371e25"], orbitTasks: [
    { role: "Release channel", status: "Needs input", state: "warn", mark: "claude", diff: "decision", note: "Choose stable or canary rollout for macOS 0.3.40." },
    { role: "Bundle verify", status: "Complete", state: "done", mark: "openai", diff: "+62 -8", note: "Verified Ed25519 manifest and SHA-256 signature." },
    { role: "Rollback guard", status: "Building", state: "work", mark: "antigravity", diff: "+91 -4", note: "Atomic swap fallback if launch fails." }
  ]},
  { id: "iris",    num: 4,  name: "Iris",    colorway: "Cyberpunk Violet", mission: "Usage insights",     project: "Console", status: "Working",      tone: "live", agents: 4, marks: ["claude", "antigravity", "openai"], img: "assets/horizon/navigators/04-cyberpunk-violet.webp", sky: ["#ffc6ea", "#b877ed", "#6d44ba", "#2c193e"], orbitTasks: [
    { role: "Cost rollup", status: "Building", state: "work", mark: "claude", diff: "+112 -24", note: "Aggregating Navigator and worker API cost trees." },
    { role: "Chart pass", status: "Building", state: "work", mark: "antigravity", diff: "+76 -9", note: "Per-harness token breakdown across local & Cloud." },
    { role: "Quota guard", status: "Complete", state: "done", mark: "openai", diff: "+43 -5", note: "Soft USD budget pause triggers cleanly." },
    { role: "CSV export", status: "Queued", state: "wait", mark: "claude", diff: "queued", note: "Scheduled for Wave 2." }
  ]},
  { id: "vega",    num: 14, name: "Vega",    colorway: "Cosmic Navy",      mission: "Cloud sync",         project: "Console", status: "Working",      tone: "live", agents: 5, marks: ["openai", "claude", "antigravity"], img: "assets/horizon/navigators/14-cosmic-navy.webp",      sky: ["#b9caff", "#6476d7", "#393589", "#13183a"], orbitTasks: [
    { role: "Planner", status: "Complete", state: "done", mark: "antigravity", diff: "read-only", note: "Mapped the cloud sync workflow and handed off to Frontend and Backend." },
    { role: "Frontend", status: "Building", state: "work", mark: "openai", diff: "+27 -2", note: "Added Retry failed files to the sync summary panel." },
    { role: "Backend", status: "Building", state: "work", mark: "claude", diff: "+134 -18", note: "Resumable chunk uploads on Cloudflare Durable Objects." },
    { role: "Tester", status: "Waiting", state: "wait", mark: "claude", diff: "6 passed", note: "Verifying offline reconnect and conflict replay." },
    { role: "Reviewer", status: "Queued", state: "wait", mark: "antigravity", diff: "gate on", note: "Independent cross-harness audit before landing." }
  ]},
  { id: "mint",    num: 3,  name: "Mint",    colorway: "Lime Mint",        mission: "Quick actions",      project: "Cielon",  status: "Working",      tone: "live", agents: 4, marks: ["openai", "claude", "antigravity"], img: "assets/horizon/navigators/03-lime-mint.webp",        sky: ["#eaffab", "#a9de4e", "#438244", "#132f24"], orbitTasks: [
    { role: "Command palette", status: "Needs review", state: "warn", mark: "openai", diff: "+84 -12", note: "Fuzzy ranking for Navigator & recent threads." },
    { role: "Search ranking", status: "Building", state: "work", mark: "claude", diff: "+142 -38", note: "Sub-millisecond index over local sessions." },
    { role: "Shortcut audit", status: "Verified", state: "done", mark: "antigravity", diff: "ready to land", note: "Verified macOS & Windows chord parity." },
    { role: "Focus handling", status: "Planned", state: "wait", mark: "openai", diff: "planned", note: "Restore composer caret after Escape." }
  ]},
  { id: "reef",    num: 8,  name: "Reef",    colorway: "Ocean Teal",       mission: "Search indexing",    project: "Cielon",  status: "Working",      tone: "live", agents: 2, marks: ["antigravity", "claude"], img: "assets/horizon/navigators/08-ocean-teal.webp",       sky: ["#aaf7d2", "#41c89f", "#11616e", "#0d262b"], orbitTasks: [
    { role: "Trigram index", status: "Building", state: "work", mark: "claude", diff: "+190 -44", note: "Incremental workspace indexing across worktrees." },
    { role: "Benchmarks", status: "Complete", state: "done", mark: "antigravity", diff: "0.8ms p99", note: "Verified latency under 200k files." }
  ]},
  { id: "aurelia", num: 2,  name: "Aurelia", colorway: "Golden Amber",     mission: "Release notes",      project: "Site",    status: "Ready",        tone: "idle", agents: 2, marks: ["claude", "openai"], img: "assets/horizon/navigators/02-golden-amber.webp",     sky: ["#fff2ab", "#ffb038", "#a76319", "#42250f"], orbitTasks: [] },
  { id: "onyx",    num: 9,  name: "Onyx",    colorway: "Cyber Charcoal",   mission: "Terminal history",   project: "Engine",  status: "Working",      tone: "live", agents: 3, marks: ["openai", "antigravity"], img: "assets/horizon/navigators/09-cyber-charcoal.webp",   sky: ["#7cd9ff", "#3274a0", "#183548", "#0e1a25"], orbitTasks: [] },
  { id: "sakura",  num: 5,  name: "Sakura",  colorway: "Sakura Pink",      mission: "Theme gallery",      project: "Horizon", status: "Ready",        tone: "idle", agents: 2, marks: ["claude", "antigravity"], img: "assets/horizon/navigators/05-sakura-pink.webp",      sky: ["#ffc6ed", "#fa8eb3", "#ac4865", "#451730"], orbitTasks: [] },
  { id: "fern",    num: 12, name: "Fern",    colorway: "Forest Moss",      mission: "Offline reading",    project: "Mobile",  status: "Working",      tone: "live", agents: 2, marks: ["claude", "openai"], img: "assets/horizon/navigators/12-forest-moss.webp",      sky: ["#c9e78c", "#79ad55", "#33663f", "#162a21"], orbitTasks: [] },
  { id: "brass",   num: 10, name: "Brass",   colorway: "Steampunk Bronze", mission: "Import settings",    project: "Engine",  status: "Ready",        tone: "idle", agents: 1, marks: ["openai"], img: "assets/horizon/navigators/10-steampunk-bronze.webp", sky: ["#edc695", "#b87643", "#684429", "#301f17"], orbitTasks: [] },
  { id: "luna",    num: 11, name: "Luna",    colorway: "Lavender Sky",     mission: "Focus mode",         project: "Horizon", status: "Working",      tone: "live", agents: 3, marks: ["antigravity", "claude"], img: "assets/horizon/navigators/11-lavender-sky.webp",     sky: ["#ebdeff", "#b4a1ff", "#7558b6", "#302147"], orbitTasks: [] },
  { id: "ember",   num: 7,  name: "Ember",   colorway: "Volcanic Ruby",    mission: "Build alerts",       project: "CI",      status: "Ready",        tone: "idle", agents: 2, marks: ["openai", "claude"], img: "assets/horizon/navigators/07-volcanic-ruby.webp",    sky: ["#ffae80", "#f44133", "#9b1f37", "#310f1b"], orbitTasks: [] },
  { id: "polar",   num: 13, name: "Polar",   colorway: "Snow White",       mission: "Language picker",    project: "Horizon", status: "Ready",        tone: "idle", agents: 2, marks: ["claude"], img: "assets/horizon/navigators/13-snow-white.webp",       sky: ["#f5faff", "#acbdde", "#5e7698", "#202936"], orbitTasks: [] },
  { id: "neo",     num: 16, name: "Neo",     colorway: "Matrix Green",     mission: "Log filters",        project: "Engine",  status: "Working",      tone: "live", agents: 3, marks: ["antigravity", "openai"], img: "assets/horizon/navigators/16-matrix-green.webp",     sky: ["#9effbf", "#28c274", "#105139", "#102820"], orbitTasks: [] },
  { id: "maple",   num: 15, name: "Maple",   colorway: "Autumn Amber",     mission: "Reading list",       project: "Docs",    status: "Ready",        tone: "idle", agents: 1, marks: ["claude"], img: "assets/horizon/navigators/15-autumn-amber.webp",     sky: ["#ffd489", "#e97b25", "#9a4512", "#412016"], orbitTasks: [] }
];

window.HORIZON_SWATCHES = [
  { id: "lavender", label: "Lavender", hex: "#c9c8ff", rgb: [201, 200, 255] },
  { id: "ice",      label: "Ice",      hex: "#a1d0ff", rgb: [161, 208, 255] },
  { id: "teal",     label: "Teal",     hex: "#8fded5", rgb: [143, 222, 213] },
  { id: "mint",     label: "Mint",     hex: "#c5ee9f", rgb: [197, 238, 159] },
  { id: "amber",    label: "Amber",    hex: "#ffcb8a", rgb: [255, 203, 138] },
  { id: "rose",     label: "Rose",     hex: "#ffafcd", rgb: [255, 175, 205] }
];

window.HORIZON_HARNESSES = [
  { name: "Claude Code", mark: "claude", invert: false },
  { name: "Codex",       mark: "openai", invert: true },
  { name: "Antigravity", mark: "antigravity", invert: false },
  { name: "Cursor",      mark: "cursor", invert: true },
  { name: "OpenCode",    mark: "opencode", invert: true },
  { name: "Devin",       mark: "devin", invert: true },
  { name: "Grok",        mark: "grok", invert: true },
  { name: "Hermes",      mark: "hermes", invert: true },
  { name: "Pi",          mark: "pi", invert: true },
  { name: "Muse Code",   mark: "muse", invert: false },
  { name: "Oh My Pi",    mark: "omp", invert: true },
  { name: "fx",          mark: "fx", invert: true }
];

/* Exact port of mission_control.luau SKY WGSL shader to 2D Canvas */
window.drawHorizonSky = function drawHorizonSky(canvas, hexColor, intensity) {
  if (!canvas) return;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = canvas.clientWidth || 1200;
  const h = canvas.clientHeight || 420;
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
  const ctx = canvas.getContext("2d");
  if (!ctx) return;

  const hex = (hexColor || "#c9c8ff").replace("#", "");
  const r = parseInt(hex.slice(0, 2), 16) || 201;
  const g = parseInt(hex.slice(2, 4), 16) || 200;
  const b = parseInt(hex.slice(4, 6), 16) || 255;
  const alphaScale = (intensity == null ? 0.85 : intensity);

  ctx.clearRect(0, 0, canvas.width, canvas.height);
  const img = ctx.createImageData(canvas.width, canvas.height);
  const data = img.data;
  const cw = canvas.width;
  const ch = canvas.height;
  const smoothstep = (e0, e1, x) => {
    const t = Math.max(0, Math.min(1, (x - e0) / (e1 - e0)));
    return t * t * (3 - 2 * t);
  };

  for (let y = 0; y < ch; y++) {
    const uy = y / Math.max(ch, 1);
    const fadeY = 1 - smoothstep(0.34, 1.0, uy);
    if (fadeY <= 0.001) continue;
    const pyCss = y / dpr;
    for (let x = 0; x < cw; x++) {
      const ux = x / Math.max(cw, 1);
      const px = (ux - 0.8) * 1.45;
      const py = uy - 0.23 + (ux - 0.8) * 0.52;
      const g1x = px * 1.9, g1y = py * 6.0;
      const glow = Math.exp(-(g1x * g1x + g1y * g1y)) * 0.34;
      const b1x = px * 2.4, b1y = py * 19.0;
      const band = Math.exp(-(b1x * b1x + b1y * b1y)) * 0.25;
      const dist = Math.abs(py - 1.43 * px * px - 0.055) * (ch / dpr);
      const line = (1 - smoothstep(0.45, 1.6, dist)) * 0.44;

      const gx = Math.floor((x / dpr) / 14);
      const gy = Math.floor(pyCss / 14);
      const star = Math.abs(Math.sin(gx * 127.1 + gy * 311.7) * 43758.5453) % 1;
      let grain = 0;
      if (star > 0.968) {
        const fx = ((x / dpr) % 14) - 7;
        const fy = (pyCss % 14) - 7;
        grain = (1 - smoothstep(0.2, 1.35, Math.hypot(fx, fy))) * 0.65;
      }

      const a = Math.min(1, (glow + band + line + grain) * fadeY * alphaScale);
      if (a > 0.003) {
        const idx = (y * cw + x) * 4;
        data[idx] = r;
        data[idx + 1] = g;
        data[idx + 2] = b;
        data[idx + 3] = Math.round(a * 255);
      }
    }
  }
  ctx.putImageData(img, 0, 0);
};

/* Faithful Gaussian Wave Magnification Dock from mission_control.luau */
window.attachWaveDock = function attachWaveDock(dockEl, opts = {}) {
  if (!dockEl) return;
  const items = Array.from(dockEl.querySelectorAll("[data-dock-btn]"));
  if (!items.length) return;
  const reduced = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches || document.documentElement.dataset.motion === "minimal";
  const sigma = () => document.documentElement.dataset.motion === "expressive" ? 54 : 44;

  function applyPointer(clientX) {
    if (reduced() || clientX == null) {
      items.forEach(btn => {
        const face = btn.querySelector("[data-dock-face]") || btn;
        const glow = btn.querySelector("[data-dock-glow]");
        face.style.transform = "";
        if (glow) glow.style.opacity = "0";
      });
      return;
    }
    const sig = sigma();
    items.forEach(btn => {
      const rect = btn.getBoundingClientRect();
      const cx = rect.left + rect.width / 2;
      const dx = cx - clientX;
      const strength = Math.exp(-0.5 * Math.pow(dx / sig, 2));
      const tx = dx * 0.24 * strength;
      const ty = -12.5 * strength;
      const sc = 1 + 0.28 * strength;
      const face = btn.querySelector("[data-dock-face]") || btn;
      const glow = btn.querySelector("[data-dock-glow]");
      face.style.transform = `translate3d(${tx.toFixed(2)}px, ${ty.toFixed(2)}px, 0) scale(${sc.toFixed(3)})`;
      if (glow) glow.style.opacity = String(Math.pow(strength, 3).toFixed(3));
    });
  }

  dockEl.addEventListener("pointermove", (e) => applyPointer(e.clientX));
  dockEl.addEventListener("pointerleave", () => applyPointer(null));
};

/* Helper: generate Navigator card sky gradient + 4 tilted elliptical orbit rings SVG */
window.navCardSkyStyle = function navCardSkyStyle(sky) {
  const [c0, c1, c2, c3] = sky;
  return `
    background:
      radial-gradient(52% 64% at 95% 12%, ${c0}bf 0%, transparent 100%),
      radial-gradient(58% 77% at 88% 19%, ${c1}e8 0%, transparent 100%),
      radial-gradient(88% 75% at 91% 16%, ${c2}d9 0%, transparent 100%),
      linear-gradient(180deg, ${c3} 0%, #17181f 62%, #15161c 100%);
  `;
};

window.NAV_CARD_ORBITS_SVG = `
  <svg class="nav-card__orbits" viewBox="0 0 360 244" fill="none" aria-hidden="true">
    <g transform="translate(262 55) rotate(-22)">
      <ellipse rx="123" ry="60" stroke="rgba(255,255,255,0.20)" stroke-width="1"/>
      <ellipse rx="145" ry="79" stroke="rgba(255,255,255,0.15)" stroke-width="1"/>
      <ellipse rx="167" ry="98" stroke="rgba(255,255,255,0.11)" stroke-width="1"/>
      <ellipse rx="189" ry="117" stroke="rgba(255,255,255,0.07)" stroke-width="1"/>
    </g>
  </svg>
`;


(function () {
  const animate = window.Motion && window.Motion.animate;

  // =====================================================================
  // 0. DETAILS VAULT: TOP MORPHING NAVIGATION (vault:top-morphing-navigation)
  // Canonical Motion animate() implementation with exact timing/easing,
  // spring mark & scroll-hide physics, focus trap, and preview crossfade
  // =====================================================================
  function morphingVideoNavigation(scope = document) {
    const root = scope.querySelector('[data-nav-view="top-morphing-navigation"]');
    if (!root || !animate) return;
    root.navigationCleanup?.();
    const events = new AbortController();
    const on = (node, event, callback, options = {}) => node.addEventListener(event, callback, { ...options, signal: events.signal });
    const panel = root.querySelector('[data-panel]');
    const content = root.querySelector('[data-content]');
    const header = root.querySelector('[data-header]');
    const home = root.querySelector('[data-home]');
    const toggle = root.querySelector('[data-toggle]');
    const mark = root.querySelector('[data-mark]');
    const top = root.querySelector('[data-top]');
    const bottom = root.querySelector('[data-bottom]');
    const previews = [...root.querySelectorAll('[data-preview]')];
    const images = previews.map(preview => preview.querySelector('img'));
    const entries = [...content.querySelectorAll('[data-enter]')];
    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
    const ease = [.75, 0, .25, 1];
    const revealEase = [.165, .84, .44, 1];
    const controls = new Map();
    const initialStyles = [panel, content, header, home, toggle, mark, top, bottom, ...previews, ...images, ...entries].map(node => [node, node.getAttribute('style')]);
    const savedOverflow = [document.documentElement.style.overflow, document.body.style.overflow];
    let open = false;
    let geometry;
    let resizeFrame;
    let hover = false;
    let activePreview = 0;
    let previewLayer = 0;
    let lastScroll = window.scrollY;
    let direction;

    function move(key, target, values, options) {
      controls.get(key)?.stop();
      const animation = animate(target, values, reducedMotion.matches
        ? { duration: 0, delay: 0, onComplete: options.onComplete }
        : options);
      controls.set(key, animation);
      return animation;
    }
    function sizePanel(instant = false) {
      move('width', panel, {
        width: open ? geometry.width : geometry.closed,
        borderRadius: open && geometry.mobile ? 0 : 12,
      }, { duration: instant ? 0 : .73, delay: instant || open ? 0 : .21, ease });
      move('height', panel, { height: open ? geometry.height : 60 }, {
        duration: instant ? 0 : open ? .73 : .49,
        delay: !instant && open ? .23 : 0,
        ease,
        onComplete: () => {
          if (!open) {
            content.scrollTop = 0;
            showPreview(0, true);
          }
        },
      });
      move('header', header, { y: open && geometry.mobile ? -geometry.pad : 0 }, {
        duration: instant ? 0 : .73, delay: instant || open ? 0 : .21, ease,
      });
    }
    function layout() {
      const w = window.innerWidth;
      const mobile = w < 768;
      const pad = mobile ? 16 : 24;
      const closed = mobile ? w - pad * 2 : 330;
      const width = mobile ? w : Math.min(750, w - pad * 2);
      content.style.width = `${width}px`;
      const height = mobile ? window.innerHeight : content.offsetHeight + 60;
      geometry = { width, height, closed, mobile, pad };
      sizePanel(true);
    }
    function paintMark() {
      move('mark', mark, { rotate: 0, scale: hover ? .91 : 1 }, { type: 'spring', stiffness: 203, damping: 25, mass: .9 });
    }
    function showPreview(index, instant = false) {
      if (!previews[index] || (!instant && index === activePreview)) return;
      activePreview = index;
      if (instant) {
        previewLayer = 0;
        previews.forEach((preview, item) => {
          controls.get(`preview-${item}`)?.stop();
          controls.get(`image-${item}`)?.stop();
          preview.style.opacity = item === index ? '1' : '0';
          preview.style.zIndex = item === index ? '1' : '0';
          images[item].style.transform = 'none';
        });
        return;
      }
      const opacity = Number(getComputedStyle(previews[index]).opacity);
      previews[index].style.zIndex = String(++previewLayer + 1);
      move(`preview-${index}`, previews[index], { opacity: [opacity, 1] }, {
        duration: .2, ease: [.25, .46, .45, .94],
        onComplete: () => {
          if (activePreview !== index) return;
          previews.forEach((preview, item) => {
            if (item === index) return;
            controls.get(`preview-${item}`)?.stop();
            controls.get(`image-${item}`)?.stop();
            preview.style.opacity = '0';
          });
        },
      });
      move(`image-${index}`, images[index], { scale: [1.1, 1] }, {
        duration: .6, ease: [.215, .61, .355, 1],
      });
    }
    function setOpen(next) {
      if (next === open) return;
      open = next;
      root.dataset.open = String(open);
      content.inert = !open;
      content.setAttribute('aria-hidden', String(!open));
      toggle.setAttribute('aria-expanded', String(open));
      toggle.setAttribute('aria-label', open ? 'Close menu' : 'Open menu');
      document.documentElement.style.overflow = open ? 'hidden' : savedOverflow[0];
      document.body.style.overflow = open ? 'hidden' : savedOverflow[1];
      if (!open) toggle.focus({ preventScroll: true });
      sizePanel();
      entries.forEach((entry, index) => {
        move(`entry-${index}`, entry, entry.dataset.enter === 'fade' ? {
          opacity: open ? 1 : 0,
        } : {
          y: open ? 0 : 20,
          opacity: open ? 1 : 0,
          filter: open ? 'blur(0px)' : 'blur(4px)',
        }, {
          duration: open ? .73 : .3,
          delay: open ? .5 + (entry.dataset.enter === 'fade' ? 0 : index * .065) : (entries.length - 1 - index) * .03,
          ease: open ? (entry.dataset.enter === 'fade' ? ease : revealEase) : 'easeIn',
        });
      });
      const iconMotion = { duration: .49, ease };
      move('top', top, { top: open ? '50%' : '42%', rotate: open ? 45 : 0 }, iconMotion);
      move('bottom', bottom, { top: open ? '50%' : '58%', rotate: open ? -45 : 0 }, iconMotion);
      paintMark();
    }

    entries.forEach((entry, index) => {
      move(`entry-${index}`, entry, entry.dataset.enter === 'fade'
        ? { opacity: 0 }
        : { y: 20, opacity: 0, filter: 'blur(4px)' }, { duration: 0 });
    });
    layout();
    document.fonts.ready.then(() => { if (!events.signal.aborted) layout(); });
    on(toggle, 'click', () => setOpen(!open));
    on(root.querySelector('[data-backdrop]'), 'click', () => setOpen(false));
    root.querySelectorAll('[data-close]').forEach(link => on(link, 'click', () => setOpen(false)));
    on(home, 'pointerenter', () => { hover = true; paintMark(); });
    on(home, 'pointerleave', () => { hover = false; paintMark(); });
    root.querySelectorAll('[data-preview-link]').forEach(link => {
      const show = () => showPreview(Number(link.dataset.previewLink));
      on(link, 'pointerenter', event => { if (event.pointerType !== 'touch') show(); });
      on(link, 'focus', show);
    });
    on(window, 'resize', () => { cancelAnimationFrame(resizeFrame); resizeFrame = requestAnimationFrame(layout); });
    on(window, 'scroll', () => {
      const current = window.scrollY;
      const next = current > lastScroll ? 'down' : 'up';
      if (!open && Math.abs(current - lastScroll) > 10 && next !== direction) {
        direction = next;
        move('header', header, { y: direction === 'down' ? -100 : 0 }, { type: 'spring', stiffness: 303, damping: 30.2, mass: .5 });
      }
      lastScroll = Math.max(0, current);
    }, { passive: true });
    on(window, 'keydown', event => {
      if (!open) return;
      if (event.key === 'Escape') { event.preventDefault(); setOpen(false); }
      if (event.key === 'Tab') {
        const focusable = [...panel.querySelectorAll('a[href], button')];
        const first = focusable[0];
        const last = focusable.at(-1);
        const outside = !panel.contains(document.activeElement);
        if (event.shiftKey && (document.activeElement === first || outside)) { event.preventDefault(); last.focus(); }
        else if (!event.shiftKey && (document.activeElement === last || outside)) { event.preventDefault(); first.focus(); }
      }
    });
    on(root, 'touchmove', event => {
      if (open && !content.contains(event.target) && event.touches.length < 2) event.preventDefault();
    }, { passive: false });

    root.navigationCleanup = () => {
      events.abort();
      cancelAnimationFrame(resizeFrame);
      controls.forEach(control => control.stop());
      document.documentElement.style.overflow = savedOverflow[0];
      document.body.style.overflow = savedOverflow[1];
      initialStyles.forEach(([node, style]) => style === null ? node.removeAttribute('style') : node.setAttribute('style', style));
      root.dataset.open = 'false';
      content.inert = true;
      content.setAttribute('aria-hidden', 'true');
      toggle.setAttribute('aria-expanded', 'false');
      toggle.setAttribute('aria-label', 'Open menu');
      delete root.navigationCleanup;
    };
    on(window, 'pagehide', root.navigationCleanup);

  }
  morphingVideoNavigation();

  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  let currentAccent = "#c9c8ff";
  function hexToRgb(hex) {
    const h = hex.replace("#", "");
    return [parseInt(h.slice(0, 2), 16) || 201, parseInt(h.slice(2, 4), 16) || 200, parseInt(h.slice(4, 6), 16) || 255];
  }

  // =====================================================================
  // 1. LIVING CURVED PLANETARY HORIZON HERO CANVAS (pauses offscreen)
  // =====================================================================
  const heroEl = document.getElementById("top");
  const heroCanvas = document.getElementById("edolus-horizon");
  const hCtx = heroCanvas.getContext("2d");
  let heroVisible = true;
  let ptrX = 0, ptrY = 0, smoothX = 0, smoothY = 0;
  let heroTick = 0;

  if ("IntersectionObserver" in window) {
    new IntersectionObserver((entries) => {
      heroVisible = entries[0].isIntersecting;
    }, { threshold: 0.02 }).observe(heroEl);
  }

  heroEl.addEventListener("pointermove", (e) => {
    if (reducedMotion()) return;
    const r = heroEl.getBoundingClientRect();
    ptrX = ((e.clientX - r.left) / Math.max(1, r.width) - 0.5) * 2;
    ptrY = ((e.clientY - r.top) / Math.max(1, r.height) - 0.5) * 2;
  });

  function drawEdolusHorizon(t) {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = heroCanvas.clientWidth || window.innerWidth || 1440;
    const h = heroCanvas.clientHeight || window.innerHeight || 900;
    if (heroCanvas.width !== Math.round(w * dpr) || heroCanvas.height !== Math.round(h * dpr)) {
      heroCanvas.width = Math.round(w * dpr);
      heroCanvas.height = Math.round(h * dpr);
    }
    smoothX += (ptrX - smoothX) * 0.06;
    smoothY += (ptrY - smoothY) * 0.06;
    const [ar, ag, ab] = hexToRgb(currentAccent);

    hCtx.save();
    hCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
    hCtx.fillStyle = "#060609";
    hCtx.fillRect(0, 0, w, h);

    // Starfield with ultra-subtle pointer drift
    for (let i = 0; i < 185; i++) {
      const bx = ((Math.sin(i * 127.1) * 43758.5453) % 1 + 1) % 1 * w;
      const by = ((Math.sin(i * 311.7) * 19381.23) % 1 + 1) % 1 * (h * 0.78);
      const depth = (i % 4 + 1) * 2.2;
      const sx = bx - smoothX * depth;
      const sy = by - smoothY * depth;
      const sr = (i % 6 === 0) ? 1.45 : 0.85;
      const sa = 0.15 + (i % 7) * 0.065;
      hCtx.fillStyle = `rgba(${Math.min(255, ar + 30)}, ${Math.min(255, ag + 30)}, 255, ${sa})`;
      hCtx.beginPath();
      hCtx.arc(sx, sy, sr, 0, Math.PI * 2);
      hCtx.fill();
    }

    // Planetary horizon sweeping diagonally behind headline (tuned for both desktop & mobile)
    const isNarrow = w < 640;
    const radius = isNarrow ? Math.max(w * 1.9, h * 1.1) : Math.max(w * 1.15, h * 1.35);
    const cx = (isNarrow ? w * 0.7 : w * 0.78) + smoothX * 14;
    const cy = (isNarrow ? h * 0.38 : h * 0.34) + radius + smoothY * 10;

    // Atmospheric scatter tinted by active Design Mode accent
    const halo = hCtx.createRadialGradient(cx, cy, radius * 0.96, cx, cy, radius * 1.16);
    halo.addColorStop(0, `rgba(${ar}, ${ag}, ${ab}, 0)`);
    halo.addColorStop(0.16, `rgba(${ar}, ${ag}, ${ab}, 0.44)`);
    halo.addColorStop(0.36, `rgba(${Math.round(ar * 0.7)}, ${Math.round(ag * 0.72)}, ${Math.round(ab * 0.96)}, 0.20)`);
    halo.addColorStop(0.7, `rgba(${Math.round(ar * 0.35)}, ${Math.round(ag * 0.38)}, ${Math.round(ab * 0.65)}, 0.06)`);
    halo.addColorStop(1, "rgba(6, 6, 9, 0)");
    hCtx.fillStyle = halo;
    hCtx.fillRect(0, 0, w, h);

    const aurora = hCtx.createRadialGradient(w * 0.72, h * 0.28, 10, w * 0.72, h * 0.28, w * 0.48);
    aurora.addColorStop(0, `rgba(${ar}, ${ag}, ${ab}, 0.22)`);
    aurora.addColorStop(0.55, `rgba(${ar}, ${ag}, ${ab}, 0.06)`);
    aurora.addColorStop(1, "rgba(6, 6, 9, 0)");
    hCtx.fillStyle = aurora;
    hCtx.fillRect(0, 0, w, h);

    // Dark limb fill
    const limb = hCtx.createRadialGradient(w * 0.62, h * 0.32, 30, cx, cy, radius);
    limb.addColorStop(0, `rgba(${Math.round(ar * 0.22)}, ${Math.round(ag * 0.24)}, ${Math.round(ab * 0.34)}, 1)`);
    limb.addColorStop(0.24, "#131526");
    limb.addColorStop(0.56, "#0b0c14");
    limb.addColorStop(1, "#060609");
    hCtx.fillStyle = limb;
    hCtx.beginPath();
    hCtx.arc(cx, cy, radius, 0, Math.PI * 2);
    hCtx.fill();

    // Luminous horizon rim filament
    hCtx.strokeStyle = `rgba(${Math.min(255, ar + 35)}, ${Math.min(255, ag + 35)}, ${Math.min(255, ab + 35)}, 0.82)`;
    hCtx.lineWidth = 1.6;
    hCtx.shadowColor = `rgba(${ar}, ${ag}, ${ab}, 0.92)`;
    hCtx.shadowBlur = 22;
    hCtx.beginPath();
    hCtx.arc(cx, cy, radius, Math.PI * 1.12, Math.PI * 1.78);
    hCtx.stroke();

    // Slowly drifting orbital degree ticks above limb
    hCtx.shadowBlur = 0;
    hCtx.strokeStyle = `rgba(${ar}, ${ag}, ${ab}, 0.17)`;
    hCtx.lineWidth = 1;
    hCtx.beginPath();
    hCtx.arc(cx, cy, radius + 44, Math.PI * 1.14, Math.PI * 1.76);
    hCtx.stroke();
    const drift = reducedMotion() ? 0 : (t * 0.000012) % (Math.PI * 0.04);
    for (let i = 0; i <= 44; i++) {
      const a = Math.PI * 1.16 + (i / 44) * Math.PI * 0.56 + drift;
      hCtx.beginPath();
      hCtx.moveTo(cx + Math.cos(a) * (radius + 40), cy + Math.sin(a) * (radius + 40));
      hCtx.lineTo(cx + Math.cos(a) * (radius + 48), cy + Math.sin(a) * (radius + 48));
      hCtx.stroke();
    }
    hCtx.restore();
  }

  function animateHero(t) {
    if (heroVisible) {
      drawEdolusHorizon(t);
    }
    if (!reducedMotion()) {
      requestAnimationFrame(animateHero);
    }
  }
  drawEdolusHorizon(0);
  if (!reducedMotion()) {
    requestAnimationFrame(animateHero);
  }

  // =====================================================================
  // 2. DETAILS VAULT: ORBITAL SCROLL CARDS + ALL-16 ROSTER MODAL
  // =====================================================================
  const featuredIds = ["atlas", "sol", "iris", "vega", "mint", "reef", "aurelia", "luna"];
  const featured = featuredIds.map(id => window.HORIZON_NAVIGATORS.find(n => n.id === id));
  const camera = document.getElementById("orbital-camera");
  const orbitRoot = document.querySelector("[data-orbital-scroll-cards]");
  const scene = orbitRoot.querySelector("[data-scene]");

  featured.forEach((nav) => {
    const orbit = document.createElement("div");
    orbit.className = "orbit";
    orbit.setAttribute("data-orbit", "");
    orbit.innerHTML = `
      <div class="card" data-card>
        <div class="portrait" role="button" tabindex="0" aria-label="Inspect ${nav.name} in Fleet Observatory">
          <div class="orbit-card-canvas" style="${window.navCardSkyStyle(nav.sky)}">
            ${window.NAV_CARD_ORBITS_SVG}
            <div class="orbit-card-canvas__top">
              <span>${nav.status}</span>
              <span style="font-family:var(--font-mono); opacity:0.88;">${nav.agents} agents</span>
            </div>
            <img class="nav-hero-img" src="${nav.img}" alt="${nav.name} — ${nav.colorway}" draggable="false" />
            <div class="orbit-card-canvas__bot">
              <span>${nav.mission}</span>
              <span>${nav.project} ↗</span>
            </div>
          </div>
        </div>
        <p class="name" data-name>${nav.name}<span>${nav.colorway}</span></p>
      </div>
    `;
    const pEl = orbit.querySelector(".portrait");
    const launch = () => {
      selectObservatoryCaptain(nav);
      setStageView("orbit", 1);
      document.getElementById("observatory").scrollIntoView({ behavior: "smooth" });
    };
    pEl.addEventListener("click", launch);
    pEl.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); launch(); } });
    camera.appendChild(orbit);
  });

  // Exact Vault Orbital Scroll Cards math with widened center caption plateau for readability
  const orbits = Array.from(orbitRoot.querySelectorAll("[data-orbit]"));
  const duration = 0.5;
  const stagger = 0.091;
  const totalDuration = duration + (orbits.length - 1) * stagger;
  orbitRoot.style.setProperty("--scroll-ratio", String(totalDuration / 0.955));

  function easePower1InOut(t) {
    return t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
  }

  function applyOrbitProgress(rawProgress) {
    const time = rawProgress * totalDuration;
    orbits.forEach((orbit, i) => {
      const tOrbit = Math.max(0, Math.min(1, (time - i * stagger) / duration));
      const rot = 30.15 + (-60.3) * easePower1InOut(tOrbit);
      orbit.style.transform = `rotate(${rot.toFixed(3)}deg)`;

      const nameEl = orbit.querySelector("[data-name]");
      const center = duration / 2 + i * stagger;
      const halfWindow = stagger * 0.72;
      const plateau = stagger * 0.24;
      const dist = time - center;
      let opacity = 0;
      let xPct = 19.8;
      if (Math.abs(dist) <= plateau) {
        opacity = 1;
        xPct = -(dist / halfWindow) * 19.8;
      } else if (dist > -halfWindow && dist < -plateau) {
        const p = (dist + halfWindow) / (halfWindow - plateau);
        opacity = p;
        xPct = 19.8 * (1 - p);
      } else if (dist > plateau && dist < halfWindow) {
        const p = (dist - plateau) / (halfWindow - plateau);
        opacity = 1 - p;
        xPct = -19.8 * p;
      }
      nameEl.style.opacity = opacity.toFixed(3);
      nameEl.style.transform = `translateX(${xPct.toFixed(2)}%)`;
    });
  }

  function updateOrbitalScroll() {
    if (reducedMotion()) return;
    const rect = scene.getBoundingClientRect();
    const vh = window.innerHeight;
    const phone = window.matchMedia("(max-width: 767px)").matches;
    const endPx = phone ? vh * 0.4 : 0;
    const startY = vh;
    const travel = rect.height + startY - endPx;
    const rawProgress = Math.max(0, Math.min(1, (startY - rect.top) / Math.max(1, travel)));
    applyOrbitProgress(rawProgress);
  }
  window.addEventListener("scroll", () => requestAnimationFrame(updateOrbitalScroll), { passive: true });
  window.addEventListener("resize", () => requestAnimationFrame(updateOrbitalScroll));
  updateOrbitalScroll();

  // All-16 Navigators Roster Modal
  const rosterModal = document.getElementById("roster-modal");
  const rosterGrid = document.getElementById("roster-grid");
  window.HORIZON_NAVIGATORS.forEach(nav => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "roster-tile";
    b.innerHTML = `<img src="${nav.img}" alt="${nav.name}"><strong>${nav.name}</strong><span>${nav.colorway}</span>`;
    b.addEventListener("click", () => {
      rosterModal.classList.remove("is-open");
      selectObservatoryCaptain(nav);
      setStageView("orbit", 1);
      document.getElementById("observatory").scrollIntoView({ behavior: "smooth" });
    });
    rosterGrid.appendChild(b);
  });
  document.getElementById("open-roster").addEventListener("click", () => rosterModal.classList.add("is-open"));
  document.getElementById("close-roster").addEventListener("click", () => rosterModal.classList.remove("is-open"));
  rosterModal.addEventListener("click", (e) => { if (e.target === rosterModal) rosterModal.classList.remove("is-open"); });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape") rosterModal.classList.remove("is-open"); });

  // =====================================================================
  // 3. M.V.P. FROSTED HARNESSES: PINNED LIGHT-CORRIDOR CANVAS + SPLIT REVEAL
  // =====================================================================
  const hAll = document.getElementById("harness-all");
  window.HORIZON_HARNESSES.slice(5).forEach(h => {
    const span = document.createElement("span");
    span.className = "h-mini";
    span.innerHTML = h.mark === "fx"
      ? `<img src="assets/marks/fx.svg" alt="fx" style="width:19px;height:15px;">`
      : `<img src="assets/marks/${h.mark}.svg" alt=""><span>${h.name}</span>`;
    hAll.appendChild(span);
  });

  const mvpSection = document.getElementById("harnesses");
  const mvpCanvas = document.getElementById("mvp-corridor-canvas");
  const mCtx = mvpCanvas.getContext("2d");
  let mvpVisible = false;
  let mvpSpotX = 0.5, mvpSpotY = 0.55, mvpSpotActive = 0;
  let mvpCurX = 0.5, mvpCurY = 0.55, mvpCurActive = 0;

  // Pointer-tracked optical glass bevel & volumetric behind-glass light pull
  const mvpCards = [...document.querySelectorAll(".mvp-card")];
  mvpCards.forEach((card) => {
    const setSpotFromCard = (clientX, clientY) => {
      const r = card.getBoundingClientRect();
      card.style.setProperty("--mx", `${(clientX - r.left).toFixed(1)}px`);
      card.style.setProperty("--my", `${(clientY - r.top).toFixed(1)}px`);
      const sr = mvpCanvas.getBoundingClientRect();
      if (sr.width > 0 && sr.height > 0) {
        mvpSpotX = (clientX - sr.left) / sr.width;
        mvpSpotY = (clientY - sr.top) / sr.height;
        mvpSpotActive = 1;
      }
    };
    card.addEventListener("pointermove", (e) => setSpotFromCard(e.clientX, e.clientY));
    card.addEventListener("pointerenter", (e) => setSpotFromCard(e.clientX, e.clientY));
    card.addEventListener("focus", () => {
      const r = card.getBoundingClientRect();
      setSpotFromCard(r.left + r.width * 0.5, r.top + r.height * 0.5);
    });
    card.addEventListener("pointerleave", () => { mvpSpotActive = 0; });
    card.addEventListener("blur", () => { mvpSpotActive = 0; });
  });

  if ("IntersectionObserver" in window) {
    new IntersectionObserver((entries) => {
      mvpVisible = entries[0].isIntersecting;
    }, { threshold: 0.01 }).observe(mvpSection);
  } else {
    mvpVisible = true;
  }

  // Live architectural light-corridor & three-beam horizon canvas matched to M.V.P. frames 1–7
  function drawMvpCorridor(t) {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = mvpCanvas.clientWidth || window.innerWidth || 1440;
    const h = mvpCanvas.clientHeight || window.innerHeight || 900;
    if (mvpCanvas.width !== Math.round(w * dpr) || mvpCanvas.height !== Math.round(h * dpr)) {
      mvpCanvas.width = Math.round(w * dpr);
      mvpCanvas.height = Math.round(h * dpr);
    }
    const [ar, ag, ab] = hexToRgb(currentAccent);
    const phase = reducedMotion() ? 0.34 : (Math.sin(t * 0.00048 - Math.PI * 0.25) + 1) * 0.5;
    const travel = reducedMotion() ? 0.32 : (t * 0.00018) % 1;

    mCtx.save();
    mCtx.setTransform(dpr, 0, 0, dpr, 0, 0);

    // 1. Deep obsidian-slate ambient backdrop (shifts from cool steel mist to deep midnight)
    const baseGrad = mCtx.createLinearGradient(0, 0, 0, h);
    const topBright = 1 - phase * 0.82;
    baseGrad.addColorStop(0, `rgb(${Math.round(18 * topBright + 5)}, ${Math.round(21 * topBright + 6)}, ${Math.round(30 * topBright + 9)})`);
    baseGrad.addColorStop(0.52, `rgb(${Math.round(26 * (1 - phase * 0.55) + 7)}, ${Math.round(30 * (1 - phase * 0.55) + 8)}, ${Math.round(42 * (1 - phase * 0.5) + 12)})`);
    baseGrad.addColorStop(1, "#07080d");
    mCtx.fillStyle = baseGrad;
    mCtx.fillRect(0, 0, w, h);

    const vx = w * 0.5;
    const vy = h * 0.56;

    // 2. Architectural perspective corridor bays & ceiling truss lines (M.V.P. frames 1–4)
    const corridorAlpha = Math.max(0.08, 1 - phase * 0.88);
    mCtx.save();
    mCtx.globalAlpha = corridorAlpha;

    // Overhead luminous ceiling light strip sweeping smoothly across corridor
    const stripY = h * (0.14 + Math.sin(travel * Math.PI * 2) * 0.05);
    const ceilGlow = mCtx.createLinearGradient(0, stripY - h * 0.16, 0, stripY + h * 0.22);
    ceilGlow.addColorStop(0, "rgba(215, 224, 245, 0)");
    ceilGlow.addColorStop(0.42, `rgba(${Math.round(190 + ar * 0.24)}, ${Math.round(198 + ag * 0.22)}, 255, 0.38)`);
    ceilGlow.addColorStop(0.50, "rgba(244, 247, 255, 0.58)");
    ceilGlow.addColorStop(0.62, `rgba(${ar}, ${ag}, ${ab}, 0.20)`);
    ceilGlow.addColorStop(1, "rgba(18, 22, 34, 0)");
    mCtx.fillStyle = ceilGlow;
    mCtx.fillRect(0, 0, w, h * 0.56);

    // Perspective steel ribs & converging floor/ceiling rails
    mCtx.strokeStyle = `rgba(${Math.round(170 + ar * 0.25)}, ${Math.round(176 + ag * 0.25)}, 220, 0.22)`;
    mCtx.lineWidth = 1.25;
    for (let i = -5; i <= 5; i++) {
      const tx = vx + i * (w * 0.18);
      mCtx.beginPath();
      mCtx.moveTo(tx, 0);
      mCtx.lineTo(vx + i * (w * 0.045), vy);
      mCtx.stroke();
    }
    // Moving depth cross-beams drifting toward viewer
    for (let i = 0; i < 6; i++) {
      const d = ((i / 6) + travel) % 1;
      const easeD = d * d;
      const yTop = vy - easeD * (vy + 40);
      const halfW = w * (0.14 + easeD * 0.55);
      mCtx.strokeStyle = `rgba(220, 226, 246, ${(0.08 + easeD * 0.22).toFixed(3)})`;
      mCtx.lineWidth = 1 + easeD * 3.5;
      mCtx.beginPath();
      mCtx.moveTo(vx - halfW, yTop);
      mCtx.lineTo(vx + halfW, yTop);
      mCtx.stroke();
    }

    // Side architectural vertical wall slats (subtle frosted refraction texture on left & right)
    mCtx.strokeStyle = "rgba(210, 218, 242, 0.11)";
    mCtx.lineWidth = 2;
    for (let s = 0; s < 14; s++) {
      const f = s / 14;
      const lx = f * (w * 0.26);
      const rx = w - lx;
      const topY = vy - (1 - f) * (h * 0.18);
      const botY = h;
      mCtx.beginPath(); mCtx.moveTo(lx, topY); mCtx.lineTo(lx, botY); mCtx.stroke();
      mCtx.beginPath(); mCtx.moveTo(rx, topY); mCtx.lineTo(rx, botY); mCtx.stroke();
    }
    mCtx.restore();

    // 3. Three symmetric luminous lower-horizon beams & wet-floor reflections (M.V.P. frames 5–7)
    const beamStrength = 0.42 + phase * 0.58;
    const beamY = h * 0.72;
    const beamXs = [w * 0.20, w * 0.50, w * 0.80];

    // Wide cool atmospheric horizon haze right across middle-bottom
    const haze = mCtx.createRadialGradient(vx, beamY - h * 0.04, 20, vx, beamY, w * 0.62);
    haze.addColorStop(0, `rgba(${Math.round(168 + ar * 0.3)}, ${Math.round(174 + ag * 0.3)}, 255, ${(0.34 * beamStrength).toFixed(3)})`);
    haze.addColorStop(0.45, `rgba(${ar}, ${ag}, ${ab}, ${(0.18 * beamStrength).toFixed(3)})`);
    haze.addColorStop(1, "rgba(8, 9, 15, 0)");
    mCtx.fillStyle = haze;
    mCtx.fillRect(0, h * 0.24, w, h * 0.76);

    // Individual light bays + glossy floor reflections
    beamXs.forEach((bx, idx) => {
      const sway = Math.sin(t * 0.0007 + idx * 1.9) * (reducedMotion() ? 0 : 12);
      const px = bx + sway;
      // Soft lamp flare
      const flare = mCtx.createRadialGradient(px, beamY, 4, px, beamY, w * 0.18);
      flare.addColorStop(0, `rgba(255, 245, 232, ${(0.52 * beamStrength).toFixed(3)})`);
      flare.addColorStop(0.28, `rgba(${Math.round(ar * 0.72 + 70)}, ${Math.round(ag * 0.72 + 62)}, ${Math.round(ab * 0.8 + 45)}, ${(0.28 * beamStrength).toFixed(3)})`);
      flare.addColorStop(1, "rgba(0, 0, 0, 0)");
      mCtx.fillStyle = flare;
      mCtx.fillRect(px - w * 0.2, beamY - h * 0.22, w * 0.4, h * 0.46);

      // Silky elliptical floor light bloom (zero hard rectangular edges)
      mCtx.save();
      const ry = (h - beamY) * 0.92;
      const rx = w * 0.14;
      mCtx.translate(px, beamY + ry * 0.36);
      mCtx.scale(rx / Math.max(1, ry), 1);
      const refl = mCtx.createRadialGradient(0, -ry * 0.25, 2, 0, 0, ry);
      refl.addColorStop(0, `rgba(255, 238, 218, ${(0.34 * beamStrength).toFixed(3)})`);
      refl.addColorStop(0.42, `rgba(${ar}, ${ag}, ${ab}, ${(0.18 * beamStrength).toFixed(3)})`);
      refl.addColorStop(1, "rgba(8, 8, 12, 0)");
      mCtx.fillStyle = refl;
      mCtx.beginPath();
      mCtx.arc(0, 0, ry, 0, Math.PI * 2);
      mCtx.fill();
      mCtx.restore();
    });

    // Subtle horizontal specular horizon filament
    const rim = mCtx.createLinearGradient(w * 0.05, 0, w * 0.95, 0);
    rim.addColorStop(0, "rgba(255,255,255,0)");
    rim.addColorStop(0.22, `rgba(${ar}, ${ag}, ${ab}, ${(0.28 * beamStrength).toFixed(3)})`);
    rim.addColorStop(0.5, `rgba(245, 246, 255, ${(0.46 * beamStrength).toFixed(3)})`);
    rim.addColorStop(0.78, `rgba(${ar}, ${ag}, ${ab}, ${(0.28 * beamStrength).toFixed(3)})`);
    rim.addColorStop(1, "rgba(255,255,255,0)");
    mCtx.fillStyle = rim;
    mCtx.fillRect(0, beamY - 1, w, 2);

    // 4. Cursor-steered behind-glass optical light bloom (physically refracts through frosted cards)
    if (!reducedMotion()) {
      mvpCurX += (mvpSpotX - mvpCurX) * 0.08;
      mvpCurY += (mvpSpotY - mvpCurY) * 0.08;
      mvpCurActive += (mvpSpotActive - mvpCurActive) * 0.09;
    }
    if (mvpCurActive > 0.01) {
      const sx = mvpCurX * w;
      const sy = mvpCurY * h;
      const rad = Math.max(w * 0.24, 240);
      const spot = mCtx.createRadialGradient(sx, sy, 8, sx, sy, rad);
      spot.addColorStop(0, `rgba(${Math.min(255, ar + 38)}, ${Math.min(255, ag + 38)}, 255, ${(0.42 * mvpCurActive).toFixed(3)})`);
      spot.addColorStop(0.45, `rgba(${ar}, ${ag}, ${ab}, ${(0.18 * mvpCurActive).toFixed(3)})`);
      spot.addColorStop(1, "rgba(8, 8, 12, 0)");
      mCtx.fillStyle = spot;
      mCtx.beginPath();
      mCtx.arc(sx, sy, rad, 0, Math.PI * 2);
      mCtx.fill();
    }

    mCtx.restore();
  }

  function animateMvp(t) {
    if (mvpVisible) {
      drawMvpCorridor(t);
    }
    if (!reducedMotion()) {
      requestAnimationFrame(animateMvp);
    }
  }
  drawMvpCorridor(0);
  if (!reducedMotion()) {
    requestAnimationFrame(animateMvp);
  }

  // Desktop vertical character reveal (M.V.P. lines 4582–4604: scaleY 0->1, origin 50% 0%, 0.5s, back ease, 0.03s stagger)
  const mvpTitleEl = document.querySelector("[data-mvp-split]");
  if (mvpTitleEl && window.innerWidth > 1024 && !reducedMotion() && animate) {
    const lines = mvpTitleEl.innerHTML.split(/<br\s*\/?>/i);
    mvpTitleEl.innerHTML = lines.map(line =>
      line.trim().split(/\s+/).map(word =>
        `<span class="mvp-word">${[...word].map(ch => `<span class="mvp-char">${ch}</span>`).join("")}</span>`
      ).join(" ")
    ).join("<br>");
    const chars = [...mvpTitleEl.querySelectorAll(".mvp-char")];
    chars.forEach(c => { c.style.transform = "scaleY(0)"; c.style.opacity = "0"; });

    let titleRevealed = false;
    const checkMvpTitle = () => {
      if (titleRevealed) return;
      const r = mvpTitleEl.getBoundingClientRect();
      const center = r.top + r.height / 2;
      if (center <= window.innerHeight * 0.95) {
        titleRevealed = true;
        chars.forEach((ch, idx) => {
          animate(ch, { scaleY: [0, 1], opacity: [0, 1] }, {
            duration: 0.5,
            delay: idx * 0.03,
            ease: [0.34, 1.56, 0.64, 1]
          });
        });
        window.removeEventListener("scroll", checkMvpTitle);
      }
    };
    window.addEventListener("scroll", checkMvpTitle, { passive: true });
    checkMvpTitle();
  }

  // =====================================================================
  // 3.5. DETAILS VAULT: GRADIENT SWEEP TEXT REVEAL (vault:text-reveal-06)
  // Canonical IntersectionObserver + scoped destroy contract
  // =====================================================================
  function textReveal06(scope = document) {
    const config = { threshold: 0.5, duration: 1.2, delay: 0.1 };
    const root = scope === document ? document.documentElement : scope;
    const elements = [...scope.querySelectorAll("[data-reveal-06]")];
    const settings = new Map(
      elements.map((element) => {
        const thresholdValue = Number.parseFloat(element.dataset.threshold);
        const durationValue = Number.parseFloat(element.dataset.duration);
        const delayValue = Number.parseFloat(element.dataset.delay);
        const threshold = Number.isNaN(thresholdValue)
          ? config.threshold
          : Math.min(Math.max(thresholdValue, 0), 1);
        const duration = Number.isNaN(durationValue)
          ? config.duration
          : Math.max(durationValue, 0);
        const delay = Number.isNaN(delayValue)
          ? config.delay
          : Math.max(delayValue, 0);

        element.style.setProperty("--reveal-duration", `${duration}s`);
        element.style.setProperty("--reveal-delay", `${delay}s`);
        if (element.dataset.restingColor) {
          element.style.setProperty("--reveal-resting-color", element.dataset.restingColor);
        }
        return [element, { threshold }];
      })
    );
    const thresholds = [...new Set([...settings.values()].map(({ threshold }) => threshold))];
    root.textReveal06Destroy?.();

    if (!("IntersectionObserver" in window)) {
      elements.forEach((el) => el.classList.add("is-revealed"));
      return () => {};
    }

    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          const { threshold } = settings.get(entry.target);
          if (!entry.isIntersecting || entry.intersectionRatio < threshold) return;
          entry.target.classList.add("is-revealed");
          observer.unobserve(entry.target);
        });
      },
      { threshold: thresholds }
    );
    elements.forEach((element) => {
      if (!element.classList.contains("is-revealed")) observer.observe(element);
    });

    const destroy = () => {
      observer.disconnect();
      if (root.textReveal06Destroy === destroy) delete root.textReveal06Destroy;
    };
    root.textReveal06Destroy = destroy;
    return destroy;
  }
  textReveal06();

  // =====================================================================
  // 4. INTERACTIVE SPLIT LIVE HORIZON STAGE
  // =====================================================================
  let activeCaptain = window.HORIZON_NAVIGATORS[3]; // Vega
  let orbitAngle = 0;
  let selectedSat = 0;

  function renderLiveSky() {
    window.drawHorizonSky(document.getElementById("live-sky"), currentAccent, 0.85);
  }
  renderLiveSky();
  window.addEventListener("resize", () => requestAnimationFrame(renderLiveSky));

  // Populate Mission Control mini cards
  const miniCards = document.getElementById("lw-mini-cards");
  [0, 1, 2].forEach(idx => {
    const nav = window.HORIZON_NAVIGATORS[idx];
    const c = document.createElement("button");
    c.type = "button";
    c.className = "mc-card";
    c.setAttribute("style", window.navCardSkyStyle(nav.sky));
    c.innerHTML = `
      ${window.NAV_CARD_ORBITS_SVG}
      <img class="mc-cap" src="${nav.img}" alt="${nav.name}">
      <span style="position:relative; z-index:2; font-size:11.5px; display:inline-flex; align-items:center; gap:6px;">
        <i style="width:6px; height:6px; border-radius:50%; background:${nav.tone === "warn" ? "#ffd296" : "#74e9c5"}; display:inline-block;"></i>
        ${nav.status}
      </span>
      <span style="position:relative; z-index:2;">
        <strong style="display:block; font-size:19px; font-weight:500;">${nav.name}</strong>
        <span style="display:block; font-size:12px; color:#dcdce5;">${nav.mission}</span>
      </span>
    `;
    c.addEventListener("click", () => {
      selectObservatoryCaptain(nav);
      setStageView("orbit", 1);
    });
    miniCards.appendChild(c);
  });

  // Decision approval toggles
  document.querySelectorAll("[data-lw-decision]").forEach(row => {
    row.addEventListener("click", () => {
      const done = row.classList.toggle("is-done");
      row.querySelector("[data-btn-text]").textContent = done ? "Approved ✓" : (row.dataset.lwDecision === "0" ? "Approve ›" : "Choose ›");
      const left = document.querySelectorAll("[data-lw-decision]:not(.is-done)").length;
      document.getElementById("lw-pending-badge").textContent = String(left);
    });
  });

  function selectObservatoryCaptain(nav) {
    activeCaptain = nav;
    selectedSat = 0;
    renderLiveOrbit();
  }

  const obsWrap = document.getElementById("lw-obs-wrap");
  const obsSvg = document.getElementById("lw-obs-svg");
  const obsSats = document.getElementById("lw-obs-sats");

  function renderLiveOrbit() {
    const nav = activeCaptain;
    document.getElementById("lw-orbit-tab").textContent = `${nav.name} · Observatory`;
    document.getElementById("lw-obs-title").textContent = nav.mission;
    document.getElementById("lw-obs-sub").textContent = `${nav.project} · ${nav.agents} agent chats · Wave 2`;
    document.getElementById("lw-obs-img").src = nav.img;
    document.getElementById("lw-obs-name").textContent = nav.name;

    const tasks = nav.orbitTasks && nav.orbitTasks.length ? nav.orbitTasks : window.HORIZON_NAVIGATORS[3].orbitTasks;
    if (selectedSat >= tasks.length) selectedSat = 0;

    const narrow = window.innerWidth <= 980;
    const cx = narrow ? 380 : 252;
    const cy = narrow ? 150 : 196;
    const rx = narrow ? 230 : 172;
    const ry = narrow ? 96 : 134;

    let ticks = "";
    for (let i = 0; i < 64; i++) {
      const a = (i / 64) * Math.PI * 2 + orbitAngle * 0.25;
      ticks += `<line x1="${(cx + Math.cos(a)*(rx+10)).toFixed(1)}" y1="${(cy + Math.sin(a)*(ry+8)).toFixed(1)}" x2="${(cx + Math.cos(a)*(rx+16)).toFixed(1)}" y2="${(cy + Math.sin(a)*(ry+12)).toFixed(1)}" stroke="rgba(255,255,255,0.16)" stroke-width="1"/>`;
    }
    let beams = "";
    obsSats.innerHTML = "";
    tasks.forEach((t, i) => {
      const a = orbitAngle + (i / tasks.length) * Math.PI * 2 - Math.PI * 0.56;
      const px = cx + Math.cos(a) * rx;
      const py = cy + Math.sin(a) * ry;
      beams += `<line x1="${cx}" y1="${cy}" x2="${px.toFixed(1)}" y2="${py.toFixed(1)}" stroke="${i === selectedSat ? currentAccent : "rgba(255,255,255,0.16)"}" stroke-dasharray="3 5" stroke-width="${i === selectedSat ? 1.5 : 1}"/>`;
      beams += `<circle cx="${(cx + Math.cos(a)*rx*0.64).toFixed(1)}" cy="${(cy + Math.sin(a)*ry*0.64).toFixed(1)}" r="3.2" fill="${t.state === "warn" ? "#ffd296" : t.state === "done" ? "#74e9c5" : currentAccent}"/>`;

      const sat = document.createElement("button");
      sat.type = "button";
      sat.className = "obs-sat" + (i === selectedSat ? " is-selected" : "");
      sat.style.left = ((px / 760) * 100).toFixed(2) + "%";
      sat.style.top = ((py / 390) * 100).toFixed(2) + "%";
      const inv = t.mark === "openai" ? "inv" : "";
      sat.innerHTML = `
        <span class="obs-sat__mark"><img src="assets/marks/${t.mark}.svg" class="${inv}" alt=""></span>
        <span>
          <strong style="display:block; font-size:12.5px; font-weight:500;">${t.role}</strong>
          <span style="display:block; font-size:11px; color:#9a9ca8; font-family:var(--font-mono);">${t.status} · ${t.diff}</span>
        </span>
      `;
      sat.addEventListener("click", (e) => {
        e.stopPropagation();
        selectedSat = i;
        renderLiveOrbit();
      });
      obsSats.appendChild(sat);
    });

    obsSvg.innerHTML = `
      <defs>
        <radialGradient id="lwHalo" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="${currentAccent}" stop-opacity="0.18"/>
          <stop offset="100%" stop-color="${currentAccent}" stop-opacity="0"/>
        </radialGradient>
      </defs>
      <ellipse cx="${cx}" cy="${cy}" rx="${rx+12}" ry="${ry+12}" fill="url(#lwHalo)"/>
      <ellipse cx="${cx}" cy="${cy}" rx="${rx+12}" ry="${ry+10}" fill="none" stroke="rgba(255,255,255,0.14)" stroke-width="1"/>
      <ellipse cx="${cx}" cy="${cy}" rx="${Math.round(rx*0.72)}" ry="${Math.round(ry*0.72)}" fill="none" stroke="rgba(255,255,255,0.08)" stroke-width="1"/>
      <ellipse cx="${cx}" cy="${cy}" rx="${Math.round(rx*0.44)}" ry="${Math.round(ry*0.44)}" fill="none" stroke="rgba(255,255,255,0.08)" stroke-width="1"/>
      ${ticks}
      ${beams}
    `;

    const cur = tasks[selectedSat];
    document.getElementById("lw-ins-title").textContent = `${cur.role} · ${cur.status}`;
    document.getElementById("lw-ins-note").textContent = cur.note;
  }

  let dragX = null;
  obsWrap.addEventListener("pointerdown", e => { dragX = e.clientX; obsWrap.setPointerCapture(e.pointerId); });
  obsWrap.addEventListener("pointermove", e => {
    if (dragX == null) return;
    orbitAngle += (e.clientX - dragX) * 0.006;
    dragX = e.clientX;
    renderLiveOrbit();
  });
  obsWrap.addEventListener("pointerup", () => { dragX = null; });
  renderLiveOrbit();

  const steps = Array.from(document.querySelectorAll("[data-step-idx]"));
  function setStageView(viewKey, stepIdx) {
    const realView = viewKey === "orbit-inspect" ? "orbit" : viewKey;
    document.querySelectorAll("[data-lw-view]").forEach(v => v.classList.toggle("is-active", v.dataset.lwView === realView));
    document.querySelectorAll("[data-lw-tab]").forEach(b => b.classList.toggle("is-current", b.dataset.lwTab === realView));
    if (stepIdx != null) {
      steps.forEach((s, i) => {
        const active = i === stepIdx;
        s.classList.toggle("is-active", active);
        const trig = s.querySelector(".acc-trigger");
        if (trig) trig.setAttribute("aria-expanded", String(active));
      });
    }
    if (viewKey === "orbit-inspect") { selectedSat = 1; }
    if (realView === "orbit") renderLiveOrbit();
  }

  steps.forEach((s, idx) => {
    const trig = s.querySelector(".acc-trigger") || s;
    trig.addEventListener("click", () => setStageView(s.dataset.stageView, idx));
  });
  document.querySelectorAll("[data-lw-tab]").forEach(tab => {
    tab.addEventListener("click", () => {
      const map = { mission: 0, orbit: 1, changes: 3 };
      setStageView(tab.dataset.lwTab, map[tab.dataset.lwTab]);
    });
  });
  document.getElementById("lw-ins-open").addEventListener("click", () => setStageView("changes", 3));

  // =====================================================================
  // 4.5. DETAILS VAULT: FOOTER 2 SCROLL MECHANICS + DOCK AUTO-HIDE
  // Exact vault:footer-2 geometry, film scrub, panel rise, callout fade,
  // one-time masked arrival, and smart Wave Dock auto-hide over footer
  // =====================================================================
  const f2Root = document.querySelector("[data-footer-2]");
  const f2Stage = f2Root.querySelector("[data-footer-stage]");
  const f2Scene = f2Root.querySelector("[data-footer-scene]");
  const f2Film = f2Root.querySelector("[data-footer-film]");
  const f2Dim = f2Root.querySelector("[data-footer-dim]");
  const f2Callout = f2Root.querySelector("[data-footer-callout]");
  const f2Panel = f2Root.querySelector("[data-footer-panel]");
  const dockWrap = document.getElementById("site-dock-wrap");

  const F2_RISE = 196;
  const F2_SCALE = 1.1;
  let f2Arrived = false;

  if (reducedMotion()) {
    f2Scene.classList.add("is-lit");
    f2Panel.dataset.arrive = "done";
    f2Arrived = true;
  } else {
    f2Panel.dataset.arrive = "waiting";
  }

  function computeCalloutFadeStart(travel) {
    const panelH = f2Panel.offsetHeight;
    const offset = F2_RISE - (F2_SCALE - 1) * panelH;
    const sceneTop = f2Scene.getBoundingClientRect().top;
    const children = Array.from(f2Callout.children);
    const bottom = children.length
      ? Math.max(...children.map(c => c.getBoundingClientRect().bottom - sceneTop))
      : f2Scene.offsetHeight * 0.65;
    return Math.max(0, Math.round((f2Scene.offsetHeight + offset - bottom) / (1 + offset / Math.max(1, travel))));
  }

  function updateFooter2() {
    if (reducedMotion()) {
      f2Scene.classList.add("is-lit");
      f2Panel.dataset.arrive = "done";
      const pTop = f2Panel.getBoundingClientRect().top;
      dockWrap.classList.toggle("is-hidden", pTop < window.innerHeight - 24);
      return;
    }

    const vh = window.innerHeight;
    const rect = f2Stage.getBoundingClientRect();

    // 1. Light up scene when stage top reaches 35% of viewport
    f2Scene.classList.toggle("is-lit", rect.top <= vh * 0.35);

    // 2. Film parallax drift (top bottom -> top top)
    const pFilm = Math.max(0, Math.min(1, (vh - rect.top) / Math.max(1, vh)));
    const filmScale = 1.1 - 0.1 * pFilm;
    const filmY = -12 * (1 - pFilm);
    f2Film.style.transform = `translate3d(0, ${filmY.toFixed(3)}%, 0) scale(${filmScale.toFixed(4)})`;

    // 3. Panel rise & scene dim (top top -> bottom bottom)
    const travel = Math.max(1, f2Stage.offsetHeight - vh);
    const scrolled = Math.max(0, Math.min(travel, -rect.top));
    const pRise = scrolled / travel;
    const py = F2_RISE * (1 - pRise);
    const ps = 1 + (F2_SCALE - 1) * (1 - pRise);
    f2Panel.style.transform = `translate3d(0, ${py.toFixed(2)}px, 0) scale(${ps.toFixed(4)})`;
    f2Dim.style.opacity = (0.26 * pRise).toFixed(3);

    // 4. Callout fade right as rising panel top reaches callout bottom
    const startPx = computeCalloutFadeStart(travel);
    const endPx = Math.max(startPx + 1, travel);
    const pFade = Math.max(0, Math.min(1, (scrolled - startPx) / (endPx - startPx)));
    const alpha = 1 - pFade;
    f2Callout.style.opacity = alpha.toFixed(3);
    f2Callout.style.visibility = alpha <= 0.01 ? "hidden" : "visible";
    f2Callout.style.pointerEvents = alpha <= 0.35 ? "none" : "auto";

    // 5. One-time masked arrival once panel has risen 60% of its height
    if (!f2Arrived && scrolled >= Math.round(f2Panel.offsetHeight * 0.55)) {
      f2Arrived = true;
      f2Panel.dataset.arrive = "done";
    }

    // 6. Auto-hide floating Wave Dock cleanly whenever frosted footer panel enters viewport
    const panelRect = f2Panel.getBoundingClientRect();
    const hideDock = panelRect.height > 0 && panelRect.top < vh - 28;
    dockWrap.classList.toggle("is-hidden", hideDock);
    if (hideDock) {
      const pop = document.getElementById("design-popover");
      const dBtn = document.getElementById("dock-design-btn");
      if (pop) pop.classList.remove("is-open");
      if (dBtn) { dBtn.classList.remove("is-active"); dBtn.setAttribute("aria-expanded", "false"); }
    }
  }

  f2Root.querySelectorAll("[data-footer-top]").forEach(link => {
    link.addEventListener("click", (e) => {
      e.preventDefault();
      window.scrollTo({ top: 0, behavior: reducedMotion() ? "auto" : "smooth" });
    });
  });

  window.addEventListener("scroll", () => requestAnimationFrame(updateFooter2), { passive: true });
  window.addEventListener("resize", () => requestAnimationFrame(updateFooter2));
  if (document.fonts && document.fonts.ready) {
    document.fonts.ready.then(() => requestAnimationFrame(updateFooter2));
  }
  updateFooter2();

  // =====================================================================
  // 5. FLOATING WAVE DOCK + SCROLL SPY + DESIGN MODE ACCENT POPOVER
  // =====================================================================
  window.attachWaveDock(document.getElementById("site-wave-dock"));

  // Scroll-spy active highlight on Wave Dock
  const dockSections = Array.from(document.querySelectorAll("[data-dock-section]"));
  const dockLinks = Array.from(document.querySelectorAll("[data-dock-target]"));
  if ("IntersectionObserver" in window) {
    const spy = new IntersectionObserver((entries) => {
      entries.forEach(en => {
        if (en.isIntersecting) {
          const id = en.target.dataset.dockSection;
          dockLinks.forEach(a => a.classList.toggle("is-active", a.dataset.dockTarget === id));
        }
      });
    }, { rootMargin: "-35% 0px -45% 0px", threshold: 0.01 });
    dockSections.forEach(s => spy.observe(s));
  }

  // Design Mode Accent Swatches in Dock Popover
  const popover = document.getElementById("design-popover");
  const designBtn = document.getElementById("dock-design-btn");
  const swRow = document.getElementById("dock-swatches");

  window.HORIZON_SWATCHES.forEach((sw, i) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "swatch-dot" + (i === 0 ? " is-active" : "");
    b.style.background = sw.hex;
    b.title = sw.label;
    b.setAttribute("aria-label", sw.label);
    b.addEventListener("click", () => {
      currentAccent = sw.hex;
      document.documentElement.style.setProperty("--accent", sw.hex);
      swRow.querySelectorAll(".swatch-dot").forEach(x => x.classList.remove("is-active"));
      b.classList.add("is-active");
      drawEdolusHorizon(performance.now());
      drawMvpCorridor(performance.now());
      renderLiveSky();
      renderLiveOrbit();
    });
    swRow.appendChild(b);
  });

  designBtn.addEventListener("click", () => {
    const open = popover.classList.toggle("is-open");
    designBtn.classList.toggle("is-active", open);
    designBtn.setAttribute("aria-expanded", String(open));
  });
  document.addEventListener("click", (e) => {
    if (!popover.contains(e.target) && !designBtn.contains(e.target)) {
      popover.classList.remove("is-open");
      designBtn.classList.remove("is-active");
      designBtn.setAttribute("aria-expanded", "false");
    }
  });
})();
