import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { generateKeyPairSync, sign, verify, createPublicKey } from "node:crypto";
import { serve } from "./download.mjs";

const here = new URL("./", import.meta.url);
const hasMacGenerated =
  existsSync(new URL("./release.json", here)) && existsSync(new URL("./install.rb", here));
const hasWinGenerated =
  existsSync(new URL("./release-windows-x86_64.json", here)) &&
  existsSync(new URL("./install.ps1", here));

function makeFixture(winVersion = "0.3.99") {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const pubHex = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
  const macPayload = JSON.stringify({
    version: "0.3.99",
    engineVersion: "0.3.99",
    minimumMacOS: "13.0",
    bytes: 7,
    sha256: "a".repeat(64),
    cdhash: "b".repeat(40),
    dmgSha256: "c".repeat(64)
  });
  const envelope = {
    payload: macPayload,
    signature: sign(null, Buffer.from(macPayload), privateKey).toString("hex")
  };
  const installer = readFileSync(new URL("./install.rb.template", here), "utf8")
    .replaceAll("__VERSION__", "0.3.99")
    .replaceAll("__SHA__", "c".repeat(64))
    .replaceAll("__SIZE_MIB__", "95")
    .replaceAll("__DOWNLOAD_URL__", "https://install.example.invalid/macos")
    .replaceAll("__WORKOS_CLIENT_ID__", "client_test")
    .replaceAll("__BUNDLE_ID__", "dev.cielon.selfhost")
    .replaceAll("__CALLBACK_PORT__", "27642");
  const winPayload = JSON.stringify({
    edition: "selfhost-windows-x86_64",
    version: winVersion,
    engineVersion: winVersion,
    minimumWindows: "10.0",
    bytes: 11,
    sha256: "d".repeat(64),
    setupBytes: 5,
    setupSha256: "e".repeat(64),
    exeSha256: "f".repeat(64),
    manifestSha256: "1".repeat(64),
    signed: false
  });
  const winEnvelope = {
    payload: winPayload,
    signature: sign(null, Buffer.from(winPayload), privateKey).toString("hex")
  };
  const winInstaller = readFileSync(new URL("./install.ps1.template", here), "utf8")
    .replaceAll("__VERSION__", winVersion)
    .replaceAll("__SHA__", "e".repeat(64))
    .replaceAll("__SIZE_MIB__", "120")
    .replaceAll("__DOWNLOAD_URL__", "https://install.example.invalid/windows")
    .replaceAll("__WORKOS_CLIENT_ID__", "client_test")
    .replaceAll("__CALLBACK_PORT__", "27642");
  return { envelope, installer, windows: { envelope: winEnvelope, installer: winInstaller }, pubHex };
}

const fallback = !hasMacGenerated || !hasWinGenerated ? makeFixture() : null;
const envelope = hasMacGenerated
  ? JSON.parse(readFileSync(new URL("./release.json", here), "utf8"))
  : fallback.envelope;
const installer = hasMacGenerated
  ? readFileSync(new URL("./install.rb", here), "utf8")
  : fallback.installer;
const windows = hasWinGenerated
  ? {
      envelope: JSON.parse(readFileSync(new URL("./release-windows-x86_64.json", here), "utf8")),
      installer: readFileSync(new URL("./install.ps1", here), "utf8")
    }
  : fallback.windows;
const pubHex = (process.env.CIELON_SELFHOST_UPDATE_PUBKEY || (hasMacGenerated ? "" : fallback.pubHex)).trim();

const release = JSON.parse(envelope.payload);
const winRelease = JSON.parse(windows.envelope.payload);
const origin = "https://install.example.invalid";
const url = `${origin}/macos`;
const winUrl = `${origin}/windows`;
const updates = `${origin}/updates/`;
const archive = `cielon-${release.version}-macos-arm64-app.tar.gz`;
const winArchive = `cielon-${winRelease.version}-windows-x86_64.zip`;
const code = "test-code";
const post = (target = url) => new Request(target, {
  method: "POST",
  headers: { "content-length": String(code.length), "content-type": "text/plain" },
  body: code
});
const update = (authorization = "Bearer access", file = archive) => new Request(updates + file, {
  headers: { authorization }
});

function setup(orgs, error) {
  const calls = [];
  const env = {
    TEAM: "team",
    EDGE_URL: "https://edge.example.invalid",
    INSTALL_ORIGIN: origin,
    EDGE: {
      async fetch(req) {
        calls.push(new URL(req.url).pathname);
        if (error) return new Response("sensitive", { status: error });
        if (req.method === "POST") {
          assert.deepEqual(await req.json(), { code });
          return Response.json({ accessToken: "access", refreshToken: "refresh" });
        }
        assert.equal(req.headers.get("authorization"), "Bearer access");
        return Response.json({ orgs });
      }
    },
    BUILDS: {
      async get(key) {
        calls.push("r2");
        const hash = installer.match(/SHA = '([0-9a-f]{64})'/)[1];
        assert.equal(key, "macos/" + hash + ".dmg");
        return { body: "DMG", size: 3 };
      }
    }
  };
  return { env, calls };
}

test("install page renders verified macOS and Windows commands using configured origin", async () => {
  const { env } = setup([]);
  const res = await serve(new Request(`${origin}/`), env, installer, envelope, {}, windows);
  assert.equal(res.status, 200);
  const html = await res.text();
  assert.match(html, /https:\/\/install\.example\.invalid\/install\.rb/);
  assert.match(html, /https:\/\/install\.example\.invalid\/install\.ps1/);
  assert.match(html, /Invoke-WebRequest -UseBasicParsing/);
  assert.match(html, /Get-FileHash/);
  assert.match(html, /data-os="windows"/);
  assert.equal(
    (await serve(new Request(`${origin}/`), { ...env, INSTALL_ORIGIN: "" }, installer, envelope, {}, windows)).status,
    503
  );
});

test("macOS-only caller stays backward compatible and returns 404 for Windows routes", async () => {
  const { env, calls } = setup([]);
  for (const path of ["/install.ps1", "/updates/manifest-windows-x86_64.json", "/windows"]) {
    assert.equal((await serve(new Request(`${origin}${path}`), env, installer, envelope)).status, 404);
  }
  assert.deepEqual(calls, []);
});

test("anonymous requests, alternate paths and query tokens cannot read R2", async () => {
  const { env, calls } = setup([]);
  for (const base of [url, winUrl]) {
    for (const path of ["", "?code=test", "/anything", "/../releases/test.dmg"]) {
      const response = await serve(new Request(base + path), env, installer, envelope, {}, windows);
      assert.ok(response.status >= 400);
    }
  }
  assert.deepEqual(calls, []);
});

for (const [name, orgs, error, status] of [
  ["expired code", [], 401, 401],
  ["unavailable identity service", [], 500, 503],
  ["missing membership list", null, null, 503],
  ["outsider", [{ organizationId: "other", name: "team" }], null, 403],
  ["member", [{ organizationId: "other" }, { organizationId: "team" }], null, 200]
]) {
  test(name, async () => {
    const { env, calls } = setup(orgs, error);
    const response = await serve(post(url), env, installer, envelope, {}, windows);
    assert.equal(response.status, status);
    assert.equal(response.headers.get("cache-control"), "private, no-store");
    const body = await response.text();
    assert.doesNotMatch(body, /access|refresh|sensitive/);
    if (status === 200) {
      assert.deepEqual(calls, ["/auth/exchange", "/auth/orgs", "r2"]);
      assert.equal(body, "DMG");
      assert.equal(
        response.headers.get("content-disposition"),
        `attachment; filename="Cielon-${release.version}-arm64.dmg"`
      );
    }
  });

  test("windows setup: " + name, async () => {
    const { env, calls } = setup(orgs, error);
    env.BUILDS.get = async key => {
      calls.push("r2");
      assert.equal(key, "windows/" + winRelease.setupSha256 + "-setup.exe");
      return { body: "SETUP", size: winRelease.setupBytes };
    };
    const response = await serve(post(winUrl), env, installer, envelope, {}, windows);
    assert.equal(response.status, status);
    assert.equal(response.headers.get("cache-control"), "private, no-store");
    const body = await response.text();
    assert.doesNotMatch(body, /access|refresh|sensitive/);
    if (status === 200) {
      assert.deepEqual(calls, ["/auth/exchange", "/auth/orgs", "r2"]);
      assert.equal(body, "SETUP");
      assert.equal(
        response.headers.get("content-disposition"),
        `attachment; filename="Cielon-${winRelease.version}-x86_64-setup.exe"`
      );
    }
  });
}

test("install.ps1 endpoint serves exact Windows installer with strict headers", async () => {
  const { env } = setup([]);
  const res = await serve(new Request(`${origin}/install.ps1`), env, installer, envelope, {}, windows);
  assert.equal(res.status, 200);
  assert.equal(res.headers.get("cache-control"), "private, no-store");
  assert.equal(res.headers.get("x-content-type-options"), "nosniff");
  assert.equal(await res.text(), windows.installer);
  assert.doesNotMatch(windows.installer, /__[A-Z0-9_]+__/);
});

test("manifest endpoint returns signed envelope matching the release key", async () => {
  const { env } = setup([]);
  const res = await serve(new Request(updates + "manifest.json"), env, installer, envelope, {}, windows);
  assert.equal(res.status, 200);
  const parsed = await res.json();
  assert.deepEqual(parsed, envelope);
  if (pubHex) {
    const key = createPublicKey({
      key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(pubHex, "hex").toString("base64url") },
      format: "jwk"
    });
    assert.equal(verify(null, Buffer.from(parsed.payload), key, Buffer.from(parsed.signature, "hex")), true);
  }
});

test("windows manifest endpoint returns signed envelope with pinned artifact hashes", async () => {
  const { env } = setup([]);
  const res = await serve(
    new Request(updates + "manifest-windows-x86_64.json"),
    env,
    installer,
    envelope,
    {},
    windows
  );
  assert.equal(res.status, 200);
  const parsed = await res.json();
  assert.deepEqual(parsed, windows.envelope);
  const payload = JSON.parse(parsed.payload);
  assert.equal(payload.edition, "selfhost-windows-x86_64");
  for (const field of ["sha256", "setupSha256", "exeSha256", "manifestSha256"]) {
    assert.match(payload[field], /^[0-9a-f]{64}$/);
  }
  if (pubHex) {
    const key = createPublicKey({
      key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(pubHex, "hex").toString("base64url") },
      format: "jwk"
    });
    assert.equal(verify(null, Buffer.from(parsed.payload), key, Buffer.from(parsed.signature, "hex")), true);
  }
});

test("unauthenticated or malformed update requests cannot read R2", async () => {
  const { env, calls } = setup([{ organizationId: "team" }]);
  for (const file of [archive, winArchive]) {
    for (const req of [
      new Request(updates + file),
      update("Basic access", file),
      update("Bearer access, other", file),
      new Request(updates + file + "?token=access"),
      new Request(updates + "other.tar.gz"),
      new Request(updates + file, { method: "POST" })
    ]) {
      assert.ok((await serve(req, env, installer, envelope, {}, windows)).status >= 400);
    }
  }
  assert.deepEqual(calls, []);
});

for (const [name, orgs, error, expected] of [
  ["expired session", [], 401, 401],
  ["membership service unavailable", [], 500, 503],
  ["revoked membership", [{ organizationId: "other" }], null, 403],
  ["team member", [{ organizationId: "team" }], null, 200]
]) {
  test("private update for " + name, async () => {
    const { env, calls } = setup(orgs, error);
    env.BUILDS.get = async key => {
      calls.push("r2");
      assert.equal(key, "macos/" + release.sha256 + ".tar.gz");
      return { body: "archive", size: release.bytes };
    };
    const response = await serve(update("Bearer access", archive), env, installer, envelope, {}, windows);
    assert.equal(response.status, expected);
    assert.equal(response.headers.get("cache-control"), "private, no-store");
    assert.deepEqual(calls, expected === 200 ? ["/auth/orgs", "r2"] : ["/auth/orgs"]);
    if (expected === 200) assert.equal(await response.text(), "archive");
    else assert.doesNotMatch(await response.text(), /access|refresh|sensitive/);
  });

  test("windows private update for " + name, async () => {
    const { env, calls } = setup(orgs, error);
    env.BUILDS.get = async key => {
      calls.push("r2");
      assert.equal(key, "windows/" + winRelease.sha256 + ".zip");
      return { body: "zip-archive", size: winRelease.bytes };
    };
    const response = await serve(update("Bearer access", winArchive), env, installer, envelope, {}, windows);
    assert.equal(response.status, expected);
    assert.equal(response.headers.get("cache-control"), "private, no-store");
    assert.deepEqual(calls, expected === 200 ? ["/auth/orgs", "r2"] : ["/auth/orgs"]);
    if (expected === 200) {
      assert.equal(response.headers.get("content-type"), "application/zip");
      assert.equal(await response.text(), "zip-archive");
    } else {
      assert.doesNotMatch(await response.text(), /access|refresh|sensitive/);
    }
  });
}

test("windows setup accepts text/plain with charset and rejects application/json", async () => {
  const { env, calls } = setup([{ organizationId: "team" }]);
  env.BUILDS.get = async key => {
    calls.push("r2");
    assert.equal(key, "windows/" + winRelease.setupSha256 + "-setup.exe");
    return { body: "SETUP", size: winRelease.setupBytes };
  };
  const bad = await serve(
    new Request(winUrl, {
      method: "POST",
      headers: { "content-length": String(code.length), "content-type": "application/json" },
      body: code
    }),
    env,
    installer,
    envelope,
    {},
    windows
  );
  assert.equal(bad.status, 400);
  assert.deepEqual(calls, []);
  const ok = await serve(
    new Request(winUrl, {
      method: "POST",
      headers: { "content-length": String(code.length), "content-type": "text/plain; charset=utf-8" },
      body: code
    }),
    env,
    installer,
    envelope,
    {},
    windows
  );
  assert.equal(ok.status, 200);
  assert.deepEqual(calls, ["/auth/exchange", "/auth/orgs", "r2"]);
});

test("a missing or truncated update or Windows setup never streams to the client", async () => {
  const { env } = setup([{ organizationId: "team" }]);
  for (const build of [null, { body: "partial", size: release.bytes - 1 }]) {
    env.BUILDS.get = async () => build;
    assert.equal((await serve(update("Bearer access", archive), env, installer, envelope, {}, windows)).status, 503);
  }
  for (const build of [null, { body: "partial", size: winRelease.bytes - 1 }]) {
    env.BUILDS.get = async () => build;
    assert.equal((await serve(update("Bearer access", winArchive), env, installer, envelope, {}, windows)).status, 503);
  }
  for (const build of [null, { body: "partial", size: winRelease.setupBytes - 1 }]) {
    env.BUILDS.get = async () => build;
    assert.equal((await serve(post(winUrl), env, installer, envelope, {}, windows)).status, 503);
  }
});

test("different live versions serve independent installers, manifests and private downloads", async () => {
  const fixture = makeFixture("0.3.46");
  const { env } = setup([{ organizationId: "team" }]);
  const request = async input => {
    const req = typeof input === "string" ? new Request(origin + input) : input;
    const response = await serve(req, env, fixture.installer, fixture.envelope, {}, fixture.windows);
    assert.equal(response.status, 200, req.url);
    return response;
  };
  const html = await (await request("/")).text();
  assert.match(html, /data-os-panel="macos"><i[^>]*><\/i>v0\.3\.99 · Apple Silicon/);
  assert.match(html, /data-os-panel="windows" hidden><i[^>]*><\/i>v0\.3\.46 · x64/);
  assert.equal(await (await request("/install.rb")).text(), fixture.installer);
  assert.equal(await (await request("/install.ps1")).text(), fixture.windows.installer);
  assert.deepEqual(await (await request("/updates/manifest.json")).json(), fixture.envelope);
  assert.deepEqual(await (await request("/updates/manifest-windows-x86_64.json")).json(), fixture.windows.envelope);

  const tar = "cielon-0.3.99-macos-arm64-app.tar.gz";
  const zip = "cielon-0.3.46-windows-x86_64.zip";
  for (const [req, filename, key, size] of [
    [update("Bearer access", tar), tar, `macos/${"a".repeat(64)}.tar.gz`, 7],
    [update("Bearer access", zip), zip, `windows/${"d".repeat(64)}.zip`, 11],
    [post(url), "Cielon-0.3.99-arm64.dmg", `macos/${"c".repeat(64)}.dmg`, 3],
    [post(winUrl), "Cielon-0.3.46-x86_64-setup.exe", `windows/${"e".repeat(64)}-setup.exe`, 5]
  ]) {
    env.BUILDS.get = async body => ({ body, size });
    const response = await request(req);
    assert.equal(response.headers.get("content-disposition"), `attachment; filename="${filename}"`);
    assert.equal(await response.text(), key);
  }
});
