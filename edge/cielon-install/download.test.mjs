import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { generateKeyPairSync, sign, verify, createPublicKey } from "node:crypto";
import { serve } from "./download.mjs";

const here = new URL("./", import.meta.url);
const hasGenerated = existsSync(new URL("./release.json", here)) && existsSync(new URL("./install.rb", here));

function makeFixture() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const pubHex = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
  const payload = JSON.stringify({
    version: "0.3.99",
    engineVersion: "0.3.99",
    minimumMacOS: "13.0",
    bytes: 7,
    sha256: "a".repeat(64),
    cdhash: "b".repeat(40),
    dmgSha256: "c".repeat(64)
  });
  const envelope = {
    payload,
    signature: sign(null, Buffer.from(payload), privateKey).toString("hex")
  };
  const installer = readFileSync(new URL("./install.rb.template", here), "utf8")
    .replaceAll("__VERSION__", "0.3.99")
    .replaceAll("__SHA__", "c".repeat(64))
    .replaceAll("__SIZE_MIB__", "95")
    .replaceAll("__DOWNLOAD_URL__", "https://install.example.invalid/macos")
    .replaceAll("__WORKOS_CLIENT_ID__", "client_test")
    .replaceAll("__BUNDLE_ID__", "dev.cielon.selfhost")
    .replaceAll("__CALLBACK_PORT__", "27642");
  return { envelope, installer, pubHex };
}

const fixture = hasGenerated
  ? {
      envelope: JSON.parse(readFileSync(new URL("./release.json", here), "utf8")),
      installer: readFileSync(new URL("./install.rb", here), "utf8"),
      pubHex: (process.env.CIELON_SELFHOST_UPDATE_PUBKEY || "").trim()
    }
  : makeFixture();

const { envelope, installer, pubHex } = fixture;
const release = JSON.parse(envelope.payload);
const url = "https://install.example.invalid/macos";
const updates = "https://install.example.invalid/updates/";
const archive = `cielon-${release.version}-macos-arm64-app.tar.gz`;
const code = "test-code";
const post = () => new Request(url, {
  method: "POST",
  headers: { "content-length": String(code.length), "content-type": "text/plain" },
  body: code
});
const update = (authorization = "Bearer access") => new Request(updates + archive, {
  headers: { authorization }
});

function setup(orgs, error) {
  const calls = [];
  const env = {
    TEAM: "team",
    EDGE_URL: "https://edge.example.invalid",
    INSTALL_ORIGIN: "https://install.example.invalid",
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

test("install page renders verified curl command using configured origin", async () => {
  const { env } = setup([]);
  const res = await serve(new Request("https://install.example.invalid/"), env, installer, envelope);
  assert.equal(res.status, 200);
  const html = await res.text();
  assert.match(html, /https:\/\/install\.example\.invalid\/install\.rb/);
  assert.equal(
    (await serve(new Request("https://install.example.invalid/"), { ...env, INSTALL_ORIGIN: "" }, installer, envelope)).status,
    503
  );
});

test("anonymous requests, alternate paths and query tokens cannot read R2", async () => {
  const { env, calls } = setup([]);
  for (const path of ["", "?code=test", "/anything", "/../releases/test.dmg"]) {
    const response = await serve(new Request(url + path), env, installer, envelope);
    assert.ok(response.status >= 400);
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
    const response = await serve(post(), env, installer, envelope);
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
}

test("manifest endpoint returns signed envelope matching the release key", async () => {
  const { env } = setup([]);
  const res = await serve(new Request(updates + "manifest.json"), env, installer, envelope);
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

test("unauthenticated or malformed update requests cannot read R2", async () => {
  const { env, calls } = setup([{ organizationId: "team" }]);
  for (const req of [
    new Request(updates + archive),
    update("Basic access"),
    update("Bearer access, other"),
    new Request(updates + archive + "?token=access"),
    new Request(updates + "other.tar.gz"),
    new Request(updates + archive, { method: "POST" })
  ]) {
    assert.ok((await serve(req, env, installer, envelope)).status >= 400);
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
    const response = await serve(update(), env, installer, envelope);
    assert.equal(response.status, expected);
    assert.equal(response.headers.get("cache-control"), "private, no-store");
    assert.deepEqual(calls, expected === 200 ? ["/auth/orgs", "r2"] : ["/auth/orgs"]);
    if (expected === 200) assert.equal(await response.text(), "archive");
    else assert.doesNotMatch(await response.text(), /access|refresh|sensitive/);
  });
}

test("a missing or truncated update never streams to the client", async () => {
  const { env } = setup([{ organizationId: "team" }]);
  for (const build of [null, { body: "partial", size: release.bytes - 1 }]) {
    env.BUILDS.get = async () => build;
    assert.equal((await serve(update(), env, installer, envelope)).status, 503);
  }
});
