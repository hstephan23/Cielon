export const W = 512;
export const H = 314;
const TILT = 9;
export const HOLOS = ["aurora", "reverse", "secret", "starlight", "glyph"];

export const THEMES = {
  dark: { window: "#0e0e10", caption: "rgba(237,237,239,0.42)" },
  light: { window: "#f6f6f7", caption: "rgba(27,27,29,0.45)" }
};

export const BADGE_STYLES = { maintainer: "ink", "cloud-tester": "outline", "v3-beta": "outline" };
export const BADGE_GLYPHS = { hash: "#", at: "@", sparkle: "+", star: "x", plus: "+", dot: ".", dash: "-" };

const C_MARK_PATH =
  "M848.08,410.00 C825.24,328.10 775.67,257.74 708.45,211.80 " +
  "C641.22,165.85 560.82,147.37 481.93,159.75 C403.05,172.13 330.95,214.53 278.82,279.21 " +
  "C226.69,343.88 198.00,426.51 198.00,512.00 C198.00,597.49 226.69,680.12 278.82,744.79 " +
  "C330.95,809.47 403.05,851.87 481.93,864.25 C560.82,876.63 641.22,858.15 708.45,812.20 " +
  "C775.67,766.26 825.24,695.90 848.08,614.00 L693.06,614.00 C673.19,655.26 641.85,687.81 603.96,706.52 " +
  "C566.08,725.23 523.80,729.05 483.81,717.36 C443.81,705.67 408.36,679.15 383.05,641.97 " +
  "C357.74,604.79 344.00,559.06 344.00,512.00 C344.00,464.94 357.74,419.21 383.05,382.03 " +
  "C408.36,344.85 443.81,318.33 483.81,306.64 C523.80,294.95 566.08,298.77 603.96,317.48 " +
  "C641.85,336.19 673.19,368.74 693.06,410.00 Z";

// Exact mirror of apps/zgx/ui/ds/member_card.luau & apps/zgx/ui/account/navigator.luau
export const NAVIGATORS = [
  { id: "navigator_agent_01_glacier_blue", label: "Glacier Blue", px: 0.79492, py: 0.65820, glowRgb: "61, 217, 255", glow: "#3dd9ff", bg: "#071824", bg2: "#103249", accent2: "#6ee7b7" },
  { id: "navigator_agent_02_golden_amber", label: "Golden Amber", px: 0.80469, py: 0.60742, glowRgb: "255, 184, 46", glow: "#ffb82e", bg: "#1a1106", bg2: "#3b260c", accent2: "#fb923c" },
  { id: "navigator_agent_03_lime_mint", label: "Lime Mint", px: 0.80176, py: 0.68555, glowRgb: "107, 240, 143", glow: "#6bf08f", bg: "#071a12", bg2: "#0f3825", accent2: "#5eead4" },
  { id: "navigator_agent_04_cyberpunk_violet", label: "Cyberpunk Violet", px: 0.78613, py: 0.67969, glowRgb: "61, 224, 255", glow: "#3de0ff", bg: "#140b24", bg2: "#2c154a", accent2: "#c084fc" },
  { id: "navigator_agent_05_sakura_pink", label: "Sakura Pink", px: 0.79688, py: 0.69922, glowRgb: "255, 115, 189", glow: "#ff73bd", bg: "#1c0d1b", bg2: "#3b1b38", accent2: "#c4b5fd" },
  { id: "navigator_agent_06_coral_sunset", label: "Coral Sunset", px: 0.79785, py: 0.66992, glowRgb: "255, 143, 92", glow: "#ff8f5c", bg: "#1e0e0b", bg2: "#421f18", accent2: "#f472b6" },
  { id: "navigator_agent_07_volcanic_ruby", label: "Volcanic Ruby", px: 0.82617, py: 0.65625, glowRgb: "255, 82, 61", glow: "#ff523d", bg: "#1d0809", bg2: "#3e1315", accent2: "#fb923c" },
  { id: "navigator_agent_08_ocean_teal", label: "Ocean Teal", px: 0.79785, py: 0.62109, glowRgb: "66, 235, 250", glow: "#42ebfa", bg: "#06191c", bg2: "#0e353b", accent2: "#818cf8" },
  { id: "navigator_agent_09_cyber_charcoal", label: "Cyber Charcoal", px: 0.80566, py: 0.62109, glowRgb: "61, 209, 255", glow: "#3dd1ff", bg: "#0b0e14", bg2: "#1a2230", accent2: "#94a3b8" },
  { id: "navigator_agent_10_steampunk_bronze", label: "Steampunk Bronze", px: 0.78906, py: 0.68945, glowRgb: "250, 173, 61", glow: "#faad3d", bg: "#181008", bg2: "#362413", accent2: "#f59e0b" },
  { id: "navigator_agent_11_lavender_sky", label: "Lavender Sky", px: 0.80176, py: 0.66992, glowRgb: "219, 143, 255", glow: "#db8fff", bg: "#130e24", bg2: "#2a1e4b", accent2: "#93c5fd" },
  { id: "navigator_agent_12_forest_moss", label: "Forest Moss", px: 0.81055, py: 0.61523, glowRgb: "112, 235, 133", glow: "#70eb85", bg: "#08170e", bg2: "#14331f", accent2: "#a3e635" },
  { id: "navigator_agent_13_snow_white", label: "Snow White", px: 0.80273, py: 0.66211, glowRgb: "115, 214, 255", glow: "#73d6ff", bg: "#0e1420", bg2: "#1f2c42", accent2: "#e2e8f0" },
  { id: "navigator_agent_14_cosmic_navy", label: "Cosmic Navy", px: 0.79395, py: 0.64844, glowRgb: "71, 219, 255", glow: "#47dbff", bg: "#080d1f", bg2: "#132046", accent2: "#a78bfa" },
  { id: "navigator_agent_15_autumn_amber", label: "Autumn Amber", px: 0.79590, py: 0.69336, glowRgb: "250, 158, 61", glow: "#fa9e3d", bg: "#1c0e07", bg2: "#3c1e10", accent2: "#fbbf24" },
  { id: "navigator_agent_16_matrix_green", label: "Matrix Green", px: 0.80469, py: 0.63770, glowRgb: "61, 255, 97", glow: "#3dff61", bg: "#06140c", bg2: "#0e2b19", accent2: "#34d399" }
];

const NAV_INDEX_BY_ID = new Map(NAVIGATORS.map((n, i) => [n.id, i]));

const fmix32 = (h) => {
  let x = h >>> 0;
  x ^= x >>> 16;
  x = Math.imul(x, 0x85ebca6b) >>> 0;
  x ^= x >>> 13;
  x = Math.imul(x, 0xc2b2ae35) >>> 0;
  x ^= x >>> 16;
  return x >>> 0;
};

const fnv1aMix = (s) => {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return fmix32(h);
};

export function pickFleet(card) {
  let h;
  if (card.sky != null && Number.isFinite(Number(card.sky))) {
    const sc = Math.max(0, Math.floor(Number(card.scene) || 0));
    const sk = Number(card.sky) >>> 0;
    h = fmix32((sk ^ Math.imul(sc + 1, 0x9e3779b1)) >>> 0);
  } else if (typeof card.seed === "string" && card.seed !== "") {
    h = fnv1aMix(card.seed);
  } else {
    const num = Math.floor(Number(card.userNumber) || 0);
    const key = card.username || card.firstName || "builder";
    h = fnv1aMix(`${num}:${key}`);
  }
  let leadIdx = h % NAVIGATORS.length;
  if (typeof card.navigator === "string" && NAV_INDEX_BY_ID.has(card.navigator)) {
    leadIdx = NAV_INDEX_BY_ID.get(card.navigator);
  }
  const lead = NAVIGATORS[leadIdx];
  const pool = NAVIGATORS.filter((_, i) => i !== leadIdx);
  const crew = [];
  let s = h;
  for (let i = 0; i < 3; i++) {
    s = fmix32((s ^ 0x9e3779b9) >>> 0);
    const idx = s % pool.length;
    crew.push(pool.splice(idx, 1)[0]);
  }
  return { lead, crew };
}

export function sinceOf(joinedOn) {
  const s = String(joinedOn || "");
  const iso = /^(\d{4})-(\d{2})-\d{2}$/.exec(s);
  if (iso) {
    const months = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
    const m = Number(iso[2]);
    if (m >= 1 && m <= 12) return `${months[m - 1]} ${iso[1]}`;
  }
  const d = new Date(`${s}T00:00:00Z`);
  if (!Number.isNaN(d.getTime())) {
    return d.toLocaleDateString("en-US", { month: "short", year: "numeric", timeZone: "UTC" }).toUpperCase();
  }
  return s.toUpperCase();
}

export function serial(n) {
  const v = Math.max(0, Math.trunc(Number(n) || 0));
  return `#${String(v).padStart(4, "0")}`;
}

export function artFor(manifest, scene, base = "/card/art") {
  const scenes = [...manifest].sort((a, b) => a.number - b.number);
  const s = scenes[((scene % scenes.length) + scenes.length) % scenes.length];
  return {
    slug: s.slug,
    number: s.number,
    title: s.title,
    finish: s.finish,
    layers: s.layers.map((l) => ({ src: `${base}/${l.file}`, depth: l.depth }))
  };
}

export function captionOf(art) {
  return art && art.title ? `${String(art.number).padStart(2, "0")} — ${art.title} · ${art.finish}` : "";
}

function badgeOf(b) {
  const style = b.style || BADGE_STYLES[b.id] || "outline";
  const glyph = b.glyph || (b.icon ? BADGE_GLYPHS[b.icon] || null : null);
  return {
    id: b.id ? String(b.id) : "",
    label: String(b.name || b.label || b.id || ""),
    style,
    glyph: glyph ? [...glyph][0] : null
  };
}

export function layoutCard(card) {
  const name = card.firstName || `@${card.username}`;
  const handle = `@${card.username}`;
  const number = serial(card.userNumber);
  const since = sinceOf(card.joinedOn);
  const { lead, crew } = pickFleet(card);
  const badges = (card.badges || []).map(badgeOf);
  const visibleBadges = badges.slice(0, 2);
  return {
    width: W,
    height: H,
    name,
    handle,
    number,
    since,
    footer: since ? `${since} · ${lead.label.toUpperCase()}` : lead.label.toUpperCase(),
    navigator: lead,
    crew,
    badges,
    visibleBadges
  };
}

const svgEl = (tag, attrs = {}) => {
  const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, String(v));
  return el;
};

const div = (className, text = "") => {
  const el = document.createElement("div");
  if (className) el.className = className;
  if (text) el.textContent = text;
  return el;
};

const hexAlpha = (hex, a) => `${hex}${a}`;

function buildOrbitSvg(lead, uid) {
  const svg = svgEl("svg", { viewBox: "0 0 512 314", width: 512, height: 314, class: "cc-orbit-svg", "aria-hidden": "true" });
  const defs = svgEl("defs");

  const arcGrad = svgEl("linearGradient", { id: `hArc-${uid}`, x1: "0", y1: "0", x2: "1", y2: "0" });
  arcGrad.append(
    svgEl("stop", { offset: "0%", "stop-color": lead.glow, "stop-opacity": "0" }),
    svgEl("stop", { offset: "48%", "stop-color": lead.glow, "stop-opacity": "0.72" }),
    svgEl("stop", { offset: "100%", "stop-color": lead.accent2, "stop-opacity": "0" })
  );

  const glowGrad = svgEl("radialGradient", { id: `aGlow-${uid}`, cx: "50%", cy: "100%", r: "54%" });
  glowGrad.append(
    svgEl("stop", { offset: "0%", "stop-color": lead.glow, "stop-opacity": "0.22" }),
    svgEl("stop", { offset: "100%", "stop-color": lead.glow, "stop-opacity": "0" })
  );

  defs.append(arcGrad, glowGrad);
  svg.append(
    defs,
    svgEl("rect", { width: 512, height: 314, fill: `url(#aGlow-${uid})` }),
    svgEl("path", { d: "M -20 322 Q 256 268 532 322", fill: "none", stroke: `url(#hArc-${uid})`, "stroke-width": 1.6 }),
    svgEl("circle", { cx: 364, cy: 158, r: 102, fill: "none", stroke: `rgba(${lead.glowRgb}, 0.24)`, "stroke-width": 1, "stroke-dasharray": "3 5" }),
    svgEl("circle", { cx: 364, cy: 158, r: 78, fill: "none", stroke: `rgba(${lead.glowRgb}, 0.34)`, "stroke-width": 1.1 }),
    svgEl("circle", { cx: 54, cy: 92, r: 1.2, fill: "#e2e8f0", opacity: "0.48" }),
    svgEl("circle", { cx: 152, cy: 46, r: 1, fill: "#e2e8f0", opacity: "0.4" }),
    svgEl("circle", { cx: 222, cy: 84, r: 1.3, fill: lead.glow, opacity: "0.55" }),
    svgEl("circle", { cx: 478, cy: 68, r: 1.2, fill: "#ffffff", opacity: "0.52" }),
    svgEl("circle", { cx: 486, cy: 248, r: 1, fill: lead.glow, opacity: "0.45" }),
    svgEl("circle", { cx: 196, cy: 258, r: 1, fill: "#e2e8f0", opacity: "0.4" })
  );
  return svg;
}

function buildCMark() {
  const svg = svgEl("svg", { width: 15, height: 15, viewBox: "150 130 740 760", fill: "none", "aria-hidden": "true" });
  svg.append(svgEl("path", { fill: "#f5f8ff", d: C_MARK_PATH }));
  return svg;
}

const CREW_SLOTS = [
  { right: 226, top: 76 },
  { right: 228, top: 210 },
  { right: 24, top: 140 }
];

let uidCounter = 0;

export function mountCard(container, card, options = {}) {
  const opts = {
    theme: "auto",
    caption: false,
    arrive: false,
    still: "auto",
    scale: "fit",
    navBase: "/card/navigators",
    rig: null,
    ...options
  };

  const reduced = typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;
  const still = opts.still === "auto" ? reduced : !!opts.still;
  const layout = layoutCard(card);
  const { navigator: lead, crew } = layout;
  const navBase = String(opts.navBase).replace(/\/$/, "");
  const uid = `cc${++uidCounter}`;

  const wrap = div("cielon-card-wrap");
  const el = div(still ? "cielon-card" : "cielon-card cc-card-live");
  el.style.background = `radial-gradient(ellipse at 74% 46%, ${lead.bg2} 0%, ${lead.bg} 62%, #05070e 100%)`;
  el.style.boxShadow = `var(--card-shadow), 0 0 68px rgba(${lead.glowRgb}, 0.16), inset 0 1px 0 rgba(255, 255, 255, 0.26)`;
  el.style.setProperty("--cc-glow-ring", `rgba(${lead.glowRgb}, 0.40)`);
  el.style.setProperty("--cc-glow-soft", `rgba(${lead.glowRgb}, 0.22)`);
  el.style.setProperty("--cc-glow-halo", `rgba(${lead.glowRgb}, 0.28)`);
  el.style.setProperty("--cc-glow-faint", `rgba(${lead.glowRgb}, 0.08)`);
  el.style.setProperty("--cc-bg-alpha", hexAlpha(lead.bg, "dd"));

  const images = [];
  const trackImg = (img, src, className, alt = "") => {
    img.src = src;
    img.className = className;
    img.alt = alt;
    img.decoding = "sync";
    images.push(img);
    return img;
  };

  const scenic = trackImg(document.createElement("img"), `${navBase}/${lead.id}.jpg`, "cc-scenic");
  const scrim = div("cc-scrim");
  scrim.style.background = `linear-gradient(96deg, ${lead.bg} 0%, ${lead.bg} 34%, ${hexAlpha(lead.bg, "d4")} 54%, ${hexAlpha(lead.bg, "66")} 78%, ${hexAlpha(lead.bg, "44")} 100%)`;

  const portal = div("cc-portal");
  const rig = div("cc-rig");
  const rigGlow = div("cc-rig-glow");
  const hand = trackImg(document.createElement("img"), `${navBase}/waving/${lead.id}_hand.webp`, "cc-rig-hand");
  hand.style.left = `${(186 * (lead.px - 0.25)).toFixed(1)}px`;
  hand.style.top = `${(186 * (lead.py - 0.25)).toFixed(1)}px`;
  const body = trackImg(document.createElement("img"), `${navBase}/waving/${lead.id}_body.webp`, "cc-rig-body");
  rig.append(rigGlow, hand, body);
  portal.append(rig);

  const chipEls = crew.map((member, i) => {
    const slot = CREW_SLOTS[i];
    const chip = trackImg(document.createElement("img"), `${navBase}/${member.id}.jpg`, "cc-crew-chip");
    chip.style.right = `${slot.right}px`;
    chip.style.top = `${slot.top}px`;
    chip.style.border = `1.5px solid ${hexAlpha(member.glow, "cc")}`;
    chip.style.boxShadow = `0 4px 14px rgba(0, 0, 0, 0.52), 0 0 12px ${hexAlpha(member.glow, "44")}`;
    return chip;
  });

  const rim = div("cc-rim");
  rim.style.background = `linear-gradient(135deg, rgba(255, 255, 255, 0.14) 0%, transparent 26%, transparent 78%, rgba(${lead.glowRgb}, 0.16) 100%)`;

  const sheen = div("cc-sheen");

  const content = div("cc-content");
  const header = div("cc-header");
  const brand = div("cc-brand");
  brand.append(buildCMark(), div("cc-wordmark", "Cielon"), div("cc-fleet", "· FLEET"));
  const numPill = div("cc-pill cc-serial", layout.number);
  numPill.style.borderColor = `rgba(${lead.glowRgb}, 0.34)`;
  header.append(brand, numPill);

  const identity = div("cc-identity");
  identity.append(div("cc-name", layout.name));
  if (layout.name !== layout.handle) {
    identity.append(div("cc-sub", layout.handle));
  }
  if (layout.visibleBadges.length) {
    const badgeRow = div("cc-badges");
    layout.visibleBadges.forEach((b, i) => {
      const pill = div("cc-pill");
      if (i === 0) {
        pill.style.background = "rgba(0, 0, 0, 0.28)";
        pill.style.borderColor = `rgba(${lead.glowRgb}, 0.42)`;
        const spark = div("cc-badge-spark", "✦");
        spark.style.color = lead.glow;
        pill.append(spark);
      } else if (b.style === "ink") {
        pill.style.background = "rgba(22, 22, 22, 0.5)";
      }
      const txt = document.createElement("span");
      txt.textContent = b.label;
      pill.append(txt);
      badgeRow.append(pill);
    });
    identity.append(badgeRow);
  }

  const footer = div("cc-footer", layout.footer);
  content.append(header, identity, footer);

  el.append(scenic, scrim, buildOrbitSvg(lead, uid), portal, ...chipEls, content, rim, sheen);
  wrap.append(el);
  container.append(wrap);

  let captionEl = null;
  if (opts.caption) {
    captionEl = div("cc-caption", `${lead.label} · ${layout.number}`);
    container.append(captionEl);
  }

  const fit = () => {
    let s;
    if (opts.scale === "fit") {
      const rect = container.getBoundingClientRect();
      const pad = rect.width < 560 ? 28 : 48;
      const sx = (rect.width - pad) / W;
      const sy = (rect.height - pad) / H;
      s = Math.max(0.2, Math.min(1.08, Math.min(sx, sy)));
    } else {
      s = Number(opts.scale) || 1;
    }
    wrap.dataset.scale = s.toFixed(4);
    wrap.style.transform = `translate(-50%, -50%) scale(${s.toFixed(4)})`;
  };
  fit();

  const onResize = () => fit();
  window.addEventListener("resize", onResize);

  const wave = () => {
    if (still) return;
    el.classList.remove("is-waving");
    void el.offsetWidth;
    el.classList.add("is-waving");
  };

  const applyPose = (nx, ny) => {
    if (reduced) return;
    const rx = (0.5 - ny) * TILT * 2;
    const ry = (nx - 0.5) * TILT * 2;
    el.style.transform = `perspective(950px) rotateX(${rx.toFixed(2)}deg) rotateY(${ry.toFixed(2)}deg)`;
    const sx = (nx * 100).toFixed(1);
    const sy = (ny * 100).toFixed(1);
    sheen.style.background = `radial-gradient(circle at ${sx}% ${sy}%, rgba(255,255,255,0.20) 0%, rgba(${lead.glowRgb},0.12) 28%, transparent 62%)`;
    sheen.style.opacity = "1";
  };

  const onEnter = () => {
    el.classList.add("is-moving");
    wave();
  };
  const onMove = (e) => {
    if (still) return;
    const r = el.getBoundingClientRect();
    const nx = Math.max(0, Math.min(1, (e.clientX - r.left) / Math.max(r.width, 1)));
    const ny = Math.max(0, Math.min(1, (e.clientY - r.top) / Math.max(r.height, 1)));
    applyPose(nx, ny);
  };
  const onLeave = () => {
    el.classList.remove("is-moving");
    el.style.transform = "";
    sheen.style.opacity = "0";
  };

  if (!still) {
    wrap.addEventListener("pointerenter", onEnter);
    wrap.addEventListener("pointermove", onMove);
    wrap.addEventListener("pointerleave", onLeave);
  }

  if (opts.rig && opts.rig.pose) {
    applyPose(opts.rig.pose[0], opts.rig.pose[1]);
  }

  const ready = (async () => {
    await Promise.all([
      document.fonts ? document.fonts.ready.catch(() => {}) : Promise.resolve(),
      ...images.map((img) =>
        img.complete && img.naturalWidth > 0
          ? Promise.resolve()
          : new Promise((resolve) => {
              img.addEventListener("load", resolve, { once: true });
              img.addEventListener("error", resolve, { once: true });
            })
      )
    ]);
    fit();
    if (opts.arrive && !reduced && !opts.rig) {
      const s = wrap.dataset.scale || "1";
      wrap.classList.add("is-arriving");
      wrap.style.transform = `translate(-50%, calc(-50% + 22px)) scale(${s})`;
      requestAnimationFrame(() => {
        wrap.classList.add("is-arrived");
        wrap.classList.remove("is-arriving");
        wrap.style.transform = `translate(-50%, -50%) scale(${s})`;
        wave();
      });
    }
    return true;
  })();

  return {
    el,
    layout,
    ready,
    destroy() {
      window.removeEventListener("resize", onResize);
      wrap.removeEventListener("pointerenter", onEnter);
      wrap.removeEventListener("pointermove", onMove);
      wrap.removeEventListener("pointerleave", onLeave);
      wrap.remove();
      if (captionEl) captionEl.remove();
    }
  };
}
