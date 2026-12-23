import assert from "node:assert/strict";
import { createHash } from "node:crypto";

export function parsePlatforms(raw = "") {
  if (typeof raw !== "string") throw new Error("Expected a platform string");
  const platforms = raw.trim().toLowerCase() || "both";
  assert(["both", "windows", "macos"].includes(platforms), `Invalid release platforms: ${raw}`);
  return platforms;
}

function validateVersion(version) {
  assert.match(version, /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/, `Invalid stable release version: '${version}'`);
}

export function compareVersions(a, b) {
  validateVersion(a);
  validateVersion(b);
  const left = a.split(".").map(BigInt);
  const right = b.split(".").map(BigInt);
  for (let i = 0; i < 3; i++) {
    if (left[i] !== right[i]) return left[i] > right[i] ? 1 : -1;
  }
  return 0;
}

export function resolveVersion(liveMac, liveWin, requestedRaw = "", platforms = "both") {
  platforms = parsePlatforms(platforms);
  const requested = requestedRaw.trim();
  let version = requested.replace(/^v/, "");
  if (!requested) {
    const mac = liveMac?.version;
    const win = liveWin?.version;
    assert(mac || win, "Set CIELON_RELEASE_VERSION when bootstrapping a new installer");
    const highest = !win || (mac && compareVersions(mac, win) > 0) ? mac : win;
    const current = platforms === "windows" ? win : platforms === "macos" ? mac : highest;
    if (current !== highest) {
      version = highest;
    } else {
      validateVersion(highest);
      const [major, minor, patch] = highest.split(".");
      version = `${major}.${minor}.${BigInt(patch) + 1n}`;
    }
  }
  validateVersion(version);
  if (platforms !== "windows" && liveMac) {
    assert(compareVersions(version, liveMac.version) > 0,
      `Release version ${version} must exceed live macOS version ${liveMac.version}`);
  }
  if (platforms !== "macos" && liveWin) {
    assert(compareVersions(version, liveWin.version) > 0,
      `Release version ${version} must exceed live Windows version ${liveWin.version}`);
  }
  return version;
}

export function assertNoLeftoverTokens(rendered, label) {
  const leftover = (rendered.match(/__[A-Z0-9_]+__/g) || []).filter((t) => t !== "__FILE__");
  assert.equal(leftover.length, 0, `Unreplaced template token(s) in ${label}: ${leftover.join(", ")}`);
}

export function verifyInstaller(platform, installer, release, origin) {
  const win = platform === "windows";
  const label = win ? "install.ps1" : "install.rb";
  if (win) assert.equal(release.edition, "selfhost-windows-x86_64", "Unexpected Windows release edition");
  validateVersion(release.version);
  const sha = win ? release.setupSha256 : release.dmgSha256;
  assert.match(sha, /^[a-f0-9]{64}$/);
  assertNoLeftoverTokens(installer, label);
  const lines = installer.split(/\r?\n/).map(line => line.trim());
  for (const [name, value] of [
    [win ? "$script:Version" : "VERSION", release.version],
    [win ? "$script:Sha" : "SHA", sha],
    [win ? "$script:DownloadUrl" : "DOWNLOAD", `${origin}/${platform}`]
  ]) {
    assert(lines.includes(`${name} = '${value}'`), `${label} has missing or mismatched ${name}`);
  }
}

function verifyLiveArtifacts(platform, path, {
  manifestRaw, installerRaw, htmlRaw, publicKey, expectedOrigin, verifyEnvelope
}) {
  const envelope = JSON.parse(manifestRaw);
  const release = verifyEnvelope(envelope, publicKey, `live ${path}`);
  verifyInstaller(platform, installerRaw, release, expectedOrigin);
  const hash = createHash("sha256").update(installerRaw).digest("hex");
  assert(htmlRaw.includes(hash), `Install page missing ${platform} script SHA-256`);
  return { envelope, release, installerRaw };
}

export function verifyLiveMacArtifacts(options) {
  return verifyLiveArtifacts("macos", "/updates/manifest.json", options);
}

export function verifyLiveWindowsArtifacts(options) {
  return verifyLiveArtifacts("windows", "/updates/manifest-windows-x86_64.json", options);
}
