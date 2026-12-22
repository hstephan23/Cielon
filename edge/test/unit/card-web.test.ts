import { describe, expect, it } from "vitest";
import { PUBLIC_KEYS, escapeHtml, nameOf, publicCard, renderPlayer, renderShare, urlsFor } from "../../../apps/card-web/site/pages.mjs";
import { pngChunkTypes, stripPng } from "../../src/png";

const card = {
  username: "ada",
  firstName: "Ada",
  userNumber: 182,
  joinedOn: "2026-10-01",
  badges: [{ id: "cloud-tester", name: "Cloud Tester", icon: null }],
  scene: 3,
  holo: "glyph",
  sky: 3389156178
};

const dataBlock = (html: string): Record<string, unknown> => {
  const m = /<script type="application\/json" id="card">(.*?)<\/script>/s.exec(html);
  if (!m) throw new Error("no data block");
  return JSON.parse(m[1]!) as Record<string, unknown>;
};

describe("card pages", () => {
  const urls = urlsFor(card, "https://cielon.dev");

  it("names the player, the picture and the assets from the site", () => {
    expect(urls).toEqual({
      page: "https://cielon.dev/c/ada",
      player: "https://cielon.dev/c/ada/player",
      image: "https://cielon.dev/c/ada/card.png",
      json: "https://cielon.dev/cards/ada",
      script: "https://cielon.dev/card/card.js",
      page_script: "https://cielon.dev/card/card-page.js",
      style: "https://cielon.dev/card/card.css",
      manifest: "https://cielon.dev/card/art/manifest.json"
    });
  });

  it("embeds exactly the public card, keys in the edge's order, and nothing more", () => {
    const leaky = { ...card, lastName: "Lovelace", email: "ada@example.com", userId: "user_01X", badges: [{ ...card.badges[0], grantedAt: 1, note: "secret" }] };
    for (const html of [renderShare(leaky, urls), renderPlayer(leaky, urls)]) {
      const data = dataBlock(html);
      expect(Object.keys(data)).toEqual([...PUBLIC_KEYS]);
      expect(Object.keys((data.badges as object[])[0]!)).toEqual(["id", "name", "icon"]);
      for (const word of ["Lovelace", "ada@example.com", "user_01X", "grantedAt", "secret"]) expect(html).not.toContain(word);
    }
  });

  it("shows the first name only, and the handle when there is none", () => {
    const html = renderShare(card, urls, { site: "@cielon" });
    expect(html).toContain('<meta name="twitter:title" content="Ada — Cielon member #182" />');
    expect(html).toContain('<meta name="twitter:site" content="@cielon" />');
    expect(nameOf({ ...card, firstName: null })).toBe("@ada");
    expect(renderPlayer({ ...card, firstName: null }, urls)).toContain("<title>@ada — Cielon</title>");
  });

  it("carries the Player Card and Open Graph tags with absolute URLs, and no noindex", () => {
    const html = renderShare(card, urls);
    for (const tag of [
      '<meta name="twitter:card" content="player" />',
      '<meta name="twitter:player" content="https://cielon.dev/c/ada/player" />',
      '<meta name="twitter:player:width" content="480" />',
      '<meta name="twitter:player:height" content="480" />',
      '<meta name="twitter:image" content="https://cielon.dev/c/ada/card.png" />',
      '<meta property="og:image" content="https://cielon.dev/c/ada/card.png" />',
      '<meta property="og:url" content="https://cielon.dev/c/ada" />',
      '<link rel="canonical" href="https://cielon.dev/c/ada" />',
      '<script type="module" src="https://cielon.dev/card/card-page.js"></script>'
    ]) {
      expect(html).toContain(tag);
    }
    expect(html).not.toContain("noindex");
    expect(renderPlayer(card, urls)).not.toContain("noindex");
  });

  it("escapes member-written text and keeps the data block closed", () => {
    const hostile = { ...card, firstName: `</script><script>alert(1)</script>"'<b>`, badges: [{ id: "x", name: "<img src=x onerror=alert(1)>", icon: null }] };
    for (const html of [renderShare(hostile, urls), renderPlayer(hostile, urls)]) {
      expect(html).not.toContain("<script>alert");
      expect(html).not.toContain("<img src=x");
      expect(html).toContain("\\u003c/script>");
      expect(dataBlock(html).firstName).toBe(hostile.firstName);
    }
    expect(escapeHtml(`<a href="x">'&'</a>`)).toBe("&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
  });

  it("reduces a card to its public fields", () => {
    expect(publicCard({ ...card, extra: 1 } as typeof card)).toEqual(card);
  });
});

describe("png stripping", () => {
  const chunk = (type: string, data: Uint8Array): Uint8Array => {
    const out = new Uint8Array(12 + data.length);
    new DataView(out.buffer).setUint32(0, data.length);
    out.set([...type].map((c) => c.charCodeAt(0)), 4);
    out.set(data, 8);
    return out;
  };
  const join = (...parts: Uint8Array[]): Uint8Array => {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    let o = 0;
    for (const p of parts) {
      out.set(p, o);
      o += p.length;
    }
    return out;
  };
  const signature = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);

  it("keeps the picture and drops every other chunk", () => {
    const png = join(signature, chunk("IHDR", new Uint8Array(13)), chunk("tEXt", new Uint8Array([65, 0, 66])), chunk("eXIf", new Uint8Array(4)), chunk("IDAT", new Uint8Array(3)), chunk("tIME", new Uint8Array(7)), chunk("IEND", new Uint8Array(0)));
    expect(pngChunkTypes(png)).toEqual(["IHDR", "tEXt", "eXIf", "IDAT", "tIME", "IEND"]);
    expect(pngChunkTypes(stripPng(png))).toEqual(["IHDR", "IDAT", "IEND"]);
    expect(() => stripPng(new Uint8Array([1, 2, 3]))).toThrow("not a PNG");
  });
});

describe("the card's badges and fleet", async () => {
  const { layoutCard, pickFleet, BADGE_STYLES, NAVIGATORS } = await import("../../../apps/card-web/site/card.js");
  const { readFileSync } = await import("node:fs");
  const mock = JSON.parse(readFileSync(new URL("../../../apps/card-web/mock/members.json", import.meta.url), "utf8")) as {
    members: (typeof card & { badges: { id: string; name: string; icon: null }[] })[];
  };

  it("keeps badge styles, order, and a 2-badge visible cap on the fleet card", () => {
    expect(BADGE_STYLES).toMatchObject({ maintainer: "ink", "cloud-tester": "outline", "v3-beta": "outline" });
    const graham = mock.members.find((m) => m.username === "graham")!;
    expect(layoutCard(graham).badges.map((b: { id: string; style: string }) => [b.id, b.style])).toEqual([
      ["cloud-tester", "outline"],
      ["v3-beta", "outline"]
    ]);
    const withMaintainer = layoutCard({
      ...graham,
      badges: [{ id: "maintainer", name: "Maintainer", icon: null }, ...graham.badges]
    });
    expect(withMaintainer.badges.map((b: { label: string; style: string }) => [b.label, b.style])).toEqual([
      ["Maintainer", "ink"],
      ["Cloud Tester", "outline"],
      ["V3 BETA", "outline"]
    ]);
    expect(withMaintainer.visibleBadges).toHaveLength(2);
    expect(layoutCard({ ...graham, badges: [{ id: "early-tester", name: "Early Tester", icon: null }] }).badges[0]).toMatchObject({
      label: "Early Tester",
      style: "outline"
    });
  });

  it("assigns a deterministic lead Navigator and 3 distinct crew orbiters", () => {
    expect(NAVIGATORS).toHaveLength(16);
    const a = pickFleet(card);
    const b = pickFleet(card);
    expect(a.lead.id).toBe(b.lead.id);
    expect(a.crew.map((m: { id: string }) => m.id)).toEqual(b.crew.map((m: { id: string }) => m.id));
    expect(new Set([a.lead.id, ...a.crew.map((m: { id: string }) => m.id)]).size).toBe(4);
  });

  it("keeps every mock member's badges in one order, as the edge serves them", () => {
    const order = ["cloud-tester", "v3-beta"];
    for (const m of mock.members) {
      const ids = m.badges.map((b) => b.id);
      expect(ids).toEqual(order.filter((id) => ids.includes(id)));
      for (const b of m.badges) expect(Object.keys(b)).toEqual(["id", "name", "icon"]);
      expect(layoutCard(m).badges.map((b: { label: string }) => b.label)).toEqual(m.badges.map((b) => b.name));
    }
  });
});
