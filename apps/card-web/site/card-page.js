import { mountCard } from "./card.js";

const stage = document.getElementById("stage");
const mode = stage.dataset.mode || "player";
const card = JSON.parse(document.getElementById("card").textContent);
const q = new URLSearchParams(location.search);
const pair = (v) => (v ? v.split(",").map(Number) : null);
const navBase = new URL("navigators", import.meta.url).href;

function playerOptions() {
  if (q.get("theme")) document.documentElement.dataset.theme = q.get("theme");
  if (q.get("frame")) {
    const [w, h] = q.get("frame").split("x").map(Number);
    stage.style.width = `${w}px`;
    stage.style.height = `${h}px`;
    stage.style.inset = "auto";
  }
  const rig = q.has("pose") || q.has("lit") || q.has("drift") ? {
    pose: q.get("pose") && q.get("pose") !== "rest" ? pair(q.get("pose")) : null,
    lit: q.get("lit") === "1",
    tilt: q.get("tilt") !== "0"
  } : null;
  return {
    theme: q.get("theme") || "auto",
    caption: q.get("caption") === "1",
    arrive: q.get("arrive") !== "0" && !rig,
    still: q.has("still") ? q.get("still") === "1" : "auto",
    scale: q.has("scale") ? Number(q.get("scale")) : "fit",
    navBase,
    rig
  };
}

stage.addEventListener("cardfailed", () => {
  stage.classList.add("failed");
  const fallback = stage.querySelector("img.fallback");
  if (fallback && fallback.dataset.src && !fallback.src) fallback.src = fallback.dataset.src;
});

window.__cardReady = (async () => {
  const options = mode === "player" ? playerOptions() : { arrive: true, caption: false, navBase };
  const controller = mountCard(stage, card, options);
  window.__card = controller;
  await controller.ready;
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  return true;
})().catch(() => false);
