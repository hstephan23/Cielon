import test from "node:test";
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign, verify } from "node:crypto";
import {
  compareVersions, parsePlatforms, resolveVersion, verifyLiveMacArtifacts, verifyLiveWindowsArtifacts
} from "./release-helpers.mjs";

test("platforms default to both and normalize whitespace and case", () => {
  for (const input of [undefined, "", " ", " Both "]) assert.equal(parsePlatforms(input), "both");
  assert.equal(parsePlatforms(" WINDOWS "), "windows");
  assert.equal(parsePlatforms("macOS"), "macos");
  for (const input of [null, false, "mac", "linux", "windows,macos"]) assert.throws(() => parsePlatforms(input));
});

test("versions compare numerically across major, minor and patch", () => {
  assert(compareVersions("10.0.0", "9.99.99") > 0);
  assert(compareVersions("1.9.99", "1.10.0") < 0);
  assert(compareVersions("1.1.10", "1.1.9") > 0);
  assert.equal(compareVersions("0.3.63", "0.3.63"), 0);
});

const older = { version: "0.3.46" };
const mac = { version: "0.3.63" };
const newer = { version: "0.3.64" };

test("both must advance past the higher live version", () => {
  assert.equal(resolveVersion(mac, older), "0.3.64");
  assert.equal(resolveVersion(mac, newer), "0.3.65");
  assert.equal(resolveVersion(mac, newer, " v0.4.0 "), "0.4.0");
  assert.throws(() => resolveVersion(mac, older, "0.3.63"), /live macOS/);
  assert.throws(() => resolveVersion(mac, newer, "0.3.64"), /live Windows/);
});

test("Windows can catch up, advance independently or move ahead", () => {
  for (const version of ["0.3.47", "0.3.63", "0.3.64"]) {
    assert.equal(resolveVersion(mac, older, "v" + version, "windows"), version);
  }
  assert.equal(resolveVersion(mac, older, "", "windows"), "0.3.63");
  assert.equal(resolveVersion(mac, newer, "", "windows"), "0.3.65");
  assert.throws(() => resolveVersion(mac, older, "0.3.46", "windows"), /live Windows/);
});

test("macOS can catch up or advance independently", () => {
  assert.equal(resolveVersion(mac, newer, "", "macos"), "0.3.64");
  assert.equal(resolveVersion(mac, older, "", "macos"), "0.3.64");
  assert.equal(resolveVersion(older, mac, "0.3.50", "macos"), "0.3.50");
  assert.equal(resolveVersion(mac, newer, "v0.3.64", "macos"), "0.3.64");
  assert.throws(() => resolveVersion(mac, newer, "0.3.62", "macos"), /live macOS/);
});

test("bootstrap uses the other platform's version for a first single build", () => {
  assert.equal(resolveVersion(mac, null, "", "windows"), "0.3.63");
  assert.equal(resolveVersion(null, newer, "", "macos"), "0.3.64");
  assert.equal(resolveVersion(mac, null), "0.3.64");
  assert.equal(resolveVersion(null, newer), "0.3.65");
});

for (const platform of ["both", "macos", "windows"]) {
  test(`${platform} bumps tied versions and requires a valid initial version`, () => {
    assert.equal(resolveVersion(mac, mac, "", platform), "0.3.64");
    assert.equal(resolveVersion(null, null, "v0.1.0", platform), "0.1.0");
    assert.throws(() => resolveVersion(null, null, "", platform), /bootstrapping/);
    for (const input of ["v", "1", "1.2", "01.2.3", "1.2.3-beta", "1.2.3.4"]) {
      assert.throws(() => resolveVersion(mac, mac, input, platform), /Invalid stable/);
    }
  });
}

const { publicKey, privateKey } = generateKeyPairSync("ed25519");
const expectedOrigin = "https://install.example.invalid";
const sha = "a".repeat(64);
const digest = text => createHash("sha256").update(text).digest("hex");
function signed(release) {
  const payload = JSON.stringify(release);
  return { payload, signature: sign(null, Buffer.from(payload), privateKey).toString("hex") };
}

for (const platform of ["macos", "windows"]) {
  const win = platform === "windows";
  const check = win ? verifyLiveWindowsArtifacts : verifyLiveMacArtifacts;
  const release = win
    ? { ...mac, edition: "selfhost-windows-x86_64", setupSha256: sha }
    : { ...mac, dmgSha256: sha };
  const envelope = signed(release);
  const installerRaw = win
    ? `$script:Version = '0.3.63'\r\n$script:Sha = '${sha}'\r\n$script:DownloadUrl = '${expectedOrigin}/windows'\r\n`
    : `  VERSION = '0.3.63'\n  SHA = '${sha}'\n  DOWNLOAD = '${expectedOrigin}/macos'\n__FILE__\n`;
  const options = {
    manifestRaw: JSON.stringify(envelope), installerRaw, htmlRaw: `<p>${digest(installerRaw)}</p>`,
    publicKey, expectedOrigin,
    verifyEnvelope({ payload, signature }, key, label) {
      assert.equal(label, win ? "live /updates/manifest-windows-x86_64.json" : "live /updates/manifest.json");
      assert(verify(null, Buffer.from(payload), key, Buffer.from(signature, "hex")), "invalid signature");
      return JSON.parse(payload);
    }
  };

  test(`${platform} preserves the signed envelope and exact installer`, () => {
    assert.deepEqual(check(options), { envelope, release, installerRaw });
  });
  test(`${platform} rejects invalid JSON and tampered signatures`, () => {
    assert.throws(() => check({ ...options, manifestRaw: "{" }), SyntaxError);
    const manifestRaw = JSON.stringify({ ...envelope, signature: "00".repeat(64) });
    assert.throws(() => check({ ...options, manifestRaw }), /invalid signature/);
    if (win) {
      const wrong = signed({ ...release, edition: "community" });
      assert.throws(() => check({ ...options, manifestRaw: JSON.stringify(wrong) }), /edition/);
    }
  });
  for (const [failure, script, error] of [
    ["version", installerRaw.replace("0.3.63", "0.3.62"), /version/i],
    ["SHA", installerRaw.replace(sha, "b".repeat(64)), /sha/i],
    ["origin", installerRaw.replace(expectedOrigin, "https://other.invalid"), /download/i],
    ["token", installerRaw + "__TOKEN__", /Unreplaced/]
  ]) {
    test(`${platform} rejects a bad installer ${failure} even when HTML matches`, () => {
      assert.throws(() => check({ ...options, installerRaw: script, htmlRaw: digest(script) }), error);
    });
  }
  test(`${platform} requires the exact script digest on the install page`, () => {
    assert.throws(() => check({ ...options, htmlRaw: digest(installerRaw.trim()) }), /script SHA-256/);
  });
}
