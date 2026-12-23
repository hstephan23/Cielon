// Build, verify, sign, test, and publish self-hosted Cielon releases for
// macOS (Apple Silicon) and Windows (x64).
// Keep the private Ed25519 signing key off Cloudflare and out of source control.
import { execFileSync } from "node:child_process";
import { createHash, createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import {
  appendFileSync,
  chmodSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { strict as assert } from "node:assert";
import {
  assertNoLeftoverTokens, compareVersions, parsePlatforms, resolveVersion,
  verifyInstaller, verifyLiveMacArtifacts, verifyLiveWindowsArtifacts
} from "./release-helpers.mjs";

const platforms = parsePlatforms(process.env.CIELON_RELEASE_PLATFORMS);
const here = import.meta.dirname;
const root = resolve(here, "../..");
const out = join(root, "target/package-zgx-selfhost");
const macTemplatePath = join(here, "install.rb.template");
const macInstallerPath = join(here, "install.rb");
const macReleaseJsonPath = join(here, "release.json");
const winTemplatePath = join(here, "install.ps1.template");
const winInstallerPath = join(here, "install.ps1");
const winReleaseJsonPath = join(here, "release-windows-x86_64.json");
const wranglerConfigPath = join(here, "wrangler.deploy.jsonc");

const VALID_MODES = [
  "plan",
  "sign-macos",
  "sign-windows",
  "publish-bundle",
  "verify-bundle",
  "prepare",
  "publish",
  "verify"
];
const mode = process.argv[2] || "publish";
assert(VALID_MODES.includes(mode), `Usage: node release.mjs <${VALID_MODES.join("|")}>`);

const reqEnv = (name) => {
  const val = (process.env[name] || "").trim();
  assert(val.length > 0, `Missing required environment variable: ${name}`);
  return val;
};

const origin = reqEnv("CIELON_INSTALL_ORIGIN").replace(/\/+$/, "");
assert(origin.startsWith("https://"), "CIELON_INSTALL_ORIGIN must start with https://");

const read = (file) => readFileSync(file, "utf8");
const digest = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");
const textDigest = (text) => createHash("sha256").update(text).digest("hex");
const run = (file, args, options = {}) => execFileSync(file, args, {
  cwd: here,
  stdio: "inherit",
  ...options
});

const liveText = async (path, allowMissing = false) => {
  const response = await fetch(origin + path, { redirect: "error", signal: AbortSignal.timeout(20000) });
  if (allowMissing && response.status === 404) return null;
  assert.equal(response.status, 200, `Expected 200 for ${origin}${path}, got ${response.status}`);
  return response.text();
};

function loadKeys() {
  const keyFile = resolve(
    process.env.CIELON_RELEASE_KEY_FILE || join(homedir(), ".config/cielon-release/ed25519.pem")
  );
  assert(existsSync(keyFile), `Missing Ed25519 private key at ${keyFile}`);
  if (process.platform !== "win32") {
    assert.equal(statSync(keyFile).mode & 0o077, 0, "Release key permissions must be owner-only (0600)");
  }
  const privateKey = createPrivateKey(readFileSync(keyFile));
  const publicKey = createPublicKey(privateKey);
  const pubkeyHex = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
  assert.match(pubkeyHex, /^[0-9a-f]{64}$/);
  return { privateKey, publicKey, pubkeyHex };
}

function verifyEnvelope(envelope, publicKey, label) {
  assert(
    envelope && typeof envelope.payload === "string" && typeof envelope.signature === "string",
    `Malformed envelope for ${label}`
  );
  const ok = verify(
    null,
    Buffer.from(envelope.payload),
    publicKey,
    Buffer.from(envelope.signature, "hex")
  );
  assert(ok, `Ed25519 signature verification failed for ${label}`);
  return JSON.parse(envelope.payload);
}

async function fetchLiveManifest(path, publicKey, allowMissing) {
  const raw = await liveText(path, allowMissing);
  if (raw === null) return null;
  const envelope = JSON.parse(raw);
  return verifyEnvelope(envelope, publicKey, `live ${path}`);
}

async function hydrateLiveMac(publicKey) {
  const [manifestRaw, installerRaw, htmlRaw] = await Promise.all([
    liveText("/updates/manifest.json"), liveText("/install.rb"), liveText("/")
  ]);
  const verified = verifyLiveMacArtifacts({
    manifestRaw, installerRaw, htmlRaw, publicKey, expectedOrigin: origin, verifyEnvelope
  });
  writeFileSync(macReleaseJsonPath, manifestRaw);
  writeFileSync(macInstallerPath, verified.installerRaw);
  return verified.release;
}

async function hydrateLiveWindows(publicKey, allowMissing = false) {
  const manifestRaw = await liveText("/updates/manifest-windows-x86_64.json", allowMissing);
  if (manifestRaw === null) return null;
  const [installerRaw, htmlRaw] = await Promise.all([liveText("/install.ps1"), liveText("/")]);
  const verified = verifyLiveWindowsArtifacts({
    manifestRaw, installerRaw, htmlRaw, publicKey, expectedOrigin: origin, verifyEnvelope
  });
  writeFileSync(winReleaseJsonPath, manifestRaw);
  writeFileSync(winInstallerPath, verified.installerRaw);
  return verified.release;
}

// Compare against the actual hydration snapshots, including any initially absent feeds.
async function assertLiveUnchanged(liveMac, liveWin) {
  const [mac, win] = await Promise.all([
    fetchLiveManifest("/updates/manifest.json", publicKey, true),
    fetchLiveManifest("/updates/manifest-windows-x86_64.json", publicKey, true)
  ]);
  assert.deepEqual(mac, liveMac, "Another macOS release went live concurrently");
  assert.deepEqual(win, liveWin, "Another Windows release went live concurrently");
}

function writeWranglerConfig({ workerName, edgeService, bucketName, teamOrgId, edgeUrl }) {
  const wranglerConfig = {
    name: workerName,
    main: "index.mjs",
    compatibility_date: "2026-07-01",
    workers_dev: true,
    preview_urls: false,
    observability: { enabled: false },
    services: [{ binding: "EDGE", service: edgeService }],
    r2_buckets: [{ binding: "BUILDS", bucket_name: bucketName }],
    vars: {
      TEAM: teamOrgId,
      EDGE_URL: edgeUrl,
      INSTALL_ORIGIN: origin
    },
    rules: [
      { type: "Text", globs: ["**/*.rb", "**/*.ps1", "**/*.svg"], fallthrough: true },
      { type: "Data", globs: ["**/*.webp", "**/*.woff2", "**/*.ttf"], fallthrough: true }
    ]
  };
  writeFileSync(wranglerConfigPath, JSON.stringify(wranglerConfig, null, 2) + "\n", { mode: 0o600 });
  if (process.platform !== "win32") {
    chmodSync(wranglerConfigPath, 0o600);
  }
}

function wranglerBin() {
  const name = process.platform === "win32" ? "wrangler.cmd" : "wrangler";
  const local = join(root, "edge/node_modules/.bin", name);
  return existsSync(local) ? local : name;
}

const cf = (...args) =>
  run(wranglerBin(), [...args, "--config", wranglerConfigPath], {
    shell: process.platform === "win32"
  });

async function verifyLive() {
  const macExpected = JSON.parse(read(macReleaseJsonPath));
  const { version } = JSON.parse(macExpected.payload);
  const macScriptHash = digest(macInstallerPath);
  const macArchive = `/updates/cielon-${version}-macos-arm64-app.tar.gz`;
  const checkWindows = existsSync(winReleaseJsonPath) && existsSync(winInstallerPath);
  const winExpected = checkWindows ? JSON.parse(read(winReleaseJsonPath)) : null;
  const winVersion = winExpected ? JSON.parse(winExpected.payload).version : null;
  const winScriptHash = checkWindows ? digest(winInstallerPath) : null;
  const winArchive = winVersion ? `/updates/cielon-${winVersion}-windows-x86_64.zip` : null;

  // The install page, scripts and feeds may reach different Workers during rollout.
  let consecutive = 0;
  for (let attempt = 0; attempt < 30; attempt++) {
    try {
      const html = await liveText("/");
      assert.equal(textDigest(await liveText("/install.rb")), macScriptHash);
      assert.deepEqual(JSON.parse(await liveText("/updates/manifest.json")), macExpected);
      assert(html.includes(macScriptHash), "Install page missing macOS script SHA-256");
      const protectedPaths = ["/macos", macArchive];
      if (checkWindows) {
        assert.equal(textDigest(await liveText("/install.ps1")), winScriptHash);
        assert.deepEqual(
          JSON.parse(await liveText("/updates/manifest-windows-x86_64.json")),
          winExpected
        );
        assert(html.includes(winScriptHash), "Install page missing Windows script SHA-256");
        protectedPaths.push("/windows", winArchive);
      }
      for (const path of protectedPaths) {
        const response = await fetch(origin + path, { redirect: "error", signal: AbortSignal.timeout(20000) });
        await response.body?.cancel();
        assert.equal(response.status, 401, `Expected 401 for unauthenticated ${path}, got ${response.status}`);
      }
      if (++consecutive === 2) {
        console.log(
          checkWindows
            ? `Verified live Cielon installer and update feeds for macOS ${version} and Windows ${winVersion}`
            : `Verified live Cielon macOS installer and update feed for ${version}`
        );
        return;
      }
    } catch (error) {
      consecutive = 0;
      if (attempt === 29) throw error;
    }
    await new Promise((done) => setTimeout(done, 2000));
  }
  throw new Error("Cloudflare deployment still changing. Run release.mjs verify again.");
}

if (mode === "verify") {
  await verifyLive();
  process.exit(0);
}

const { privateKey, publicKey, pubkeyHex } = loadKeys();

if (mode === "plan") {
  const bootstrap = process.env.CIELON_BOOTSTRAP === "1";
  const liveMac = await fetchLiveManifest("/updates/manifest.json", publicKey, bootstrap);
  // Tolerate 404 on the Windows manifest for the very first Windows bootstrap release.
  const liveWin = await fetchLiveManifest("/updates/manifest-windows-x86_64.json", publicKey, true);
  const version = resolveVersion(liveMac, liveWin, process.env.CIELON_RELEASE_VERSION, platforms);
  const plan = {
    platforms,
    version,
    pubkey: pubkeyHex,
    live_mac_version: liveMac?.version || "",
    live_mac_sha: liveMac?.sha256 || "",
    live_win_version: liveWin?.version || "",
    live_win_sha: liveWin?.sha256 || ""
  };
  if (process.env.GITHUB_OUTPUT) {
    const lines = Object.entries(plan).map(([k, v]) => `${k}=${v}`);
    appendFileSync(process.env.GITHUB_OUTPUT, lines.join("\n") + "\n");
  }
  console.log(JSON.stringify(plan, null, 2));
  process.exit(0);
}

const edgeUrl = reqEnv("CIELON_DEFAULT_EDGE_URL").replace(/\/+$/, "");
assert(edgeUrl.startsWith("https://"), "CIELON_DEFAULT_EDGE_URL must start with https://");
const workosClientId = reqEnv("CIELON_DEFAULT_WORKOS_CLIENT_ID");
const teamOrgId = reqEnv("CIELON_TEAM_ORG_ID");
const bucketName = reqEnv("CIELON_INSTALL_BUCKET");
const bundleId = (process.env.CIELON_SELFHOST_BUNDLE_ID || "dev.cielon.selfhost").trim();
const appId = (process.env.CIELON_SELFHOST_APP_ID || "cielon-selfhost").trim();
const frameAutosave = (process.env.CIELON_SELFHOST_FRAME_AUTOSAVE || "cielon-selfhost-main").trim();
const workerName = (process.env.CIELON_INSTALL_WORKER_NAME || "cielon-install").trim();
const edgeService = (process.env.CIELON_EDGE_SERVICE_NAME || "zeron-edge").trim();
const callbackPort = (process.env.CIELON_SELFHOST_CALLBACK_PORT || "27642").trim();
assert(/^\d+$/.test(callbackPort), "CIELON_SELFHOST_CALLBACK_PORT must be numeric");

function renderMacInstaller({ version, dmgSha256, dmgMiB }) {
  const rendered = read(macTemplatePath)
    .replaceAll("__VERSION__", version)
    .replaceAll("__SHA__", dmgSha256)
    .replaceAll("__SIZE_MIB__", String(dmgMiB))
    .replaceAll("__DOWNLOAD_URL__", `${origin}/macos`)
    .replaceAll("__WORKOS_CLIENT_ID__", workosClientId)
    .replaceAll("__BUNDLE_ID__", bundleId)
    .replaceAll("__CALLBACK_PORT__", callbackPort);
  assertNoLeftoverTokens(rendered, "install.rb");
  return rendered;
}

function renderWindowsInstaller({ version, setupSha256, setupMiB }) {
  const rendered = read(winTemplatePath)
    .replaceAll("__VERSION__", version)
    .replaceAll("__SHA__", setupSha256)
    .replaceAll("__SIZE_MIB__", String(setupMiB))
    .replaceAll("__DOWNLOAD_URL__", `${origin}/windows`)
    .replaceAll("__WORKOS_CLIENT_ID__", workosClientId)
    .replaceAll("__CALLBACK_PORT__", callbackPort);
  assertNoLeftoverTokens(rendered, "install.ps1");
  return rendered;
}

function signMacArtifacts(version, work) {
  const dmg = join(out, `cielon-${version}-macos-arm64.dmg`);
  const archive = join(out, `cielon-${version}-macos-arm64-app.tar.gz`);
  const unpackDir = join(work, "new-mac");
  run("/bin/mkdir", ["-p", unpackDir]);
  run("/usr/bin/tar", ["-xzf", archive, "-C", unpackDir]);
  const app = join(unpackDir, "Cielon.app");
  run("/usr/bin/codesign", ["--verify", "--deep", "--strict", app]);
  const details = execFileSync("/bin/sh", ["-c", '/usr/bin/codesign -dv --verbose=4 "$1" 2>&1', "codesign", app], {
    encoding: "utf8"
  });
  assert(
    details.split(/\r?\n/).includes(`Identifier=${bundleId}`),
    `Expected bundle identifier ${bundleId}`
  );
  const cdhashMatch = details.match(/^CDHash=([a-f0-9]{40})$/m);
  assert(cdhashMatch, "Could not parse CDHash from codesign output");
  const cdhash = cdhashMatch[1];

  for (const [file, prefix] of [["cielon", "cielon"], ["Cielon Engine", "cielon-engine"]]) {
    const binary = join(app, "Contents/MacOS", file);
    assert.equal(execFileSync(binary, ["--version"], { encoding: "utf8" }).trim(), `${prefix} ${version}`);
    assert(readFileSync(binary).includes(pubkeyHex), `${file} is missing embedded update public key`);
  }
  run(join(app, "Contents/MacOS/cielon"), ["--verify-package"]);

  const dmgSha256 = digest(dmg);
  const sha256 = digest(archive);
  const bytes = statSync(archive).size;
  const dmgMiB = Math.round(statSync(dmg).size / 1048576);
  const payload = JSON.stringify({
    version,
    engineVersion: version,
    minimumMacOS: "13.0",
    bytes,
    sha256,
    cdhash,
    dmgSha256
  });
  const manifest = {
    payload,
    signature: sign(null, Buffer.from(payload), privateKey).toString("hex")
  };
  const rendered = renderMacInstaller({ version, dmgSha256, dmgMiB });
  writeFileSync(macInstallerPath, rendered);
  writeFileSync(macReleaseJsonPath, JSON.stringify(manifest, null, 2) + "\n");
  return { dmg, archive, dmgSha256, sha256, bytes, dmgMiB, cdhash, manifest };
}

function extractZipFiles(zipPath, destDir, files) {
  if (process.platform === "win32") {
    const script = [
      "$ErrorActionPreference = 'Stop'",
      "Add-Type -AssemblyName System.IO.Compression.FileSystem",
      "$zip = [IO.Compression.ZipFile]::OpenRead($env:CIELON_ZIP)",
      "try {",
      "  foreach ($rel in ($env:CIELON_FILES -split '\\|')) {",
      "    $norm = $rel.Replace('/', '\\')",
      "    $entry = $zip.Entries | Where-Object { $_.FullName.Replace('/', '\\') -eq $norm } | Select-Object -First 1",
      "    if (-not $entry) { throw \"Missing entry in ZIP: $rel\" }",
      "    $outPath = Join-Path $env:CIELON_DEST $norm",
      "    $parent = Split-Path $outPath -Parent",
      "    if ($parent) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }",
      "    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $outPath, $true)",
      "  }",
      "} finally { $zip.Dispose() }"
    ].join("\n");
    run("pwsh", ["-NoProfile", "-Command", script], {
      env: { ...process.env, CIELON_ZIP: zipPath, CIELON_DEST: destDir, CIELON_FILES: files.join("|") }
    });
  } else {
    const py = [
      "import os, sys, zipfile",
      "zp, dest, flist = sys.argv[1], sys.argv[2], sys.argv[3].split('|')",
      "with zipfile.ZipFile(zp) as z:",
      "  names = {n.replace('\\\\', '/'): n for n in z.namelist()}",
      "  for rel in flist:",
      "    if rel not in names: raise SystemExit(f'Missing entry in ZIP: {rel}')",
      "    out = os.path.join(dest, rel)",
      "    os.makedirs(os.path.dirname(out), exist_ok=True)",
      "    with z.open(names[rel]) as src, open(out, 'wb') as dst: dst.write(src.read())"
    ].join("\n");
    run("python3", ["-c", py, zipPath, destDir, files.join("|")]);
  }
}

function signWindowsArtifacts(version, work) {
  const zipPath = join(out, `cielon-${version}-windows-x86_64.zip`);
  const setupPath = join(out, `cielon-${version}-windows-x86_64-setup.exe`);
  assert(existsSync(zipPath), `Missing Windows ZIP: ${zipPath}`);
  assert(existsSync(setupPath), `Missing Windows setup installer: ${setupPath}`);
  const unpackDir = join(work, "new-win");
  const exeRel = "cielon.exe";
  const manifestRel = `beta/${version}/package-manifest.json`;
  const engineRel = `beta/${version}/engine/cielon.exe`;
  extractZipFiles(zipPath, unpackDir, [exeRel, manifestRel, engineRel]);
  const exePath = join(unpackDir, exeRel);
  const manifestPath = join(unpackDir, manifestRel);
  const enginePath = join(unpackDir, engineRel);
  assert(readFileSync(exePath).includes(pubkeyHex), "Windows cielon.exe is missing embedded update public key");
  assert(readFileSync(enginePath).includes(pubkeyHex), "Windows engine/cielon.exe is missing embedded update public key");
  const pkgManifest = JSON.parse(read(manifestPath));
  assert.equal(pkgManifest.engine_version, version, "package-manifest.json engine_version mismatch");

  const sha256 = digest(zipPath);
  const bytes = statSync(zipPath).size;
  const setupSha256 = digest(setupPath);
  const setupBytes = statSync(setupPath).size;
  const exeSha256 = digest(exePath);
  const manifestSha256 = digest(manifestPath);
  const setupMiB = Math.round(setupBytes / 1048576);
  const signed = process.env.CIELON_WINDOWS_SIGNED === "1";

  const payload = JSON.stringify({
    edition: "selfhost-windows-x86_64",
    version,
    engineVersion: version,
    minimumWindows: "10.0",
    bytes,
    sha256,
    setupBytes,
    setupSha256,
    exeSha256,
    manifestSha256,
    signed
  });
  const manifest = {
    payload,
    signature: sign(null, Buffer.from(payload), privateKey).toString("hex")
  };
  const rendered = renderWindowsInstaller({ version, setupSha256, setupMiB });
  writeFileSync(winInstallerPath, rendered);
  writeFileSync(winReleaseJsonPath, JSON.stringify(manifest, null, 2) + "\n");
  return { zipPath, setupPath, sha256, bytes, setupSha256, setupBytes, exeSha256, manifestSha256, setupMiB, signed };
}

const work = mkdtempSync(join(tmpdir(), "cielon-release-"));
writeWranglerConfig({ workerName, edgeService, bucketName, teamOrgId, edgeUrl });

try {
  if (mode === "sign-windows") {
    const version = reqEnv("CIELON_RELEASE_VERSION").replace(/^v/, "");
    assert.match(version, /^\d+\.\d+\.\d+$/, `Invalid stable release version: '${version}'`);
    const win = signWindowsArtifacts(version, work);
    console.log(
      `Signed Windows ${version}: zip=${win.sha256} setup=${win.setupSha256} exe=${win.exeSha256} manifest=${win.manifestSha256}`
    );
  } else if (mode === "publish-bundle" || mode === "verify-bundle") {
    const includeMac = platforms === "both" || platforms === "macos";
    const includeWin = platforms === "both" || platforms === "windows";
    const liveMac = includeMac
      ? await fetchLiveManifest("/updates/manifest.json", publicKey, process.env.CIELON_BOOTSTRAP === "1")
      : await hydrateLiveMac(publicKey);
    const liveWin = includeWin
      ? await fetchLiveManifest("/updates/manifest-windows-x86_64.json", publicKey, true)
      : await hydrateLiveWindows(publicKey, false);

    const macRelease = verifyEnvelope(JSON.parse(read(macReleaseJsonPath)), publicKey, "release.json");
    const winRelease = verifyEnvelope(JSON.parse(read(winReleaseJsonPath)), publicKey, "release-windows-x86_64.json");
    verifyInstaller("macos", read(macInstallerPath), macRelease, origin);
    verifyInstaller("windows", read(winInstallerPath), winRelease, origin);
    if (platforms === "both") {
      assert.equal(macRelease.version, winRelease.version, "macOS and Windows versions must match");
    }
    const uploads = [];
    const macDmg = join(out, `cielon-${macRelease.version}-macos-arm64.dmg`);
    if (includeMac) {
      if (liveMac) assert(compareVersions(macRelease.version, liveMac.version) > 0,
        `macOS ${macRelease.version} must exceed live macOS ${liveMac.version}`);
      const macArchive = join(out, `cielon-${macRelease.version}-macos-arm64-app.tar.gz`);
      assert.equal(digest(macArchive), macRelease.sha256, "macOS archive SHA-256 mismatch");
      assert.equal(statSync(macArchive).size, macRelease.bytes, "macOS archive byte size mismatch");
      assert.equal(digest(macDmg), macRelease.dmgSha256, "macOS DMG SHA-256 mismatch");
      uploads.push(
        [macArchive, `${bucketName}/macos/${macRelease.sha256}.tar.gz`, macRelease.sha256, "application/gzip"],
        [macDmg, `${bucketName}/macos/${macRelease.dmgSha256}.dmg`, macRelease.dmgSha256, "application/x-apple-diskimage"]
      );
    }
    if (includeWin) {
      if (liveWin) assert(compareVersions(winRelease.version, liveWin.version) > 0,
        `Windows ${winRelease.version} must exceed live Windows ${liveWin.version}`);
      const winZip = join(out, `cielon-${winRelease.version}-windows-x86_64.zip`);
      const winSetup = join(out, `cielon-${winRelease.version}-windows-x86_64-setup.exe`);
      assert.equal(digest(winZip), winRelease.sha256, "Windows ZIP SHA-256 mismatch");
      assert.equal(statSync(winZip).size, winRelease.bytes, "Windows ZIP byte size mismatch");
      assert.equal(digest(winSetup), winRelease.setupSha256, "Windows setup SHA-256 mismatch");
      assert.equal(statSync(winSetup).size, winRelease.setupBytes, "Windows setup byte size mismatch");
      uploads.push(
        [winZip, `${bucketName}/windows/${winRelease.sha256}.zip`, winRelease.sha256, "application/zip"],
        [winSetup, `${bucketName}/windows/${winRelease.setupSha256}-setup.exe`, winRelease.setupSha256, "application/octet-stream"]
      );
    }
    const message = platforms === "both"
      ? `Cielon ${macRelease.version} (macOS + Windows)`
      : includeMac
        ? `Cielon ${macRelease.version} (macOS; Windows ${winRelease.version})`
        : `Cielon ${winRelease.version} (Windows; macOS ${macRelease.version})`;

    run(process.execPath, ["--test", "download.test.mjs"], {
      env: { ...process.env, CIELON_SELFHOST_UPDATE_PUBKEY: pubkeyHex }
    });
    cf("deploy", "--dry-run");

    if (mode === "publish-bundle") {
      for (const [file, r2Key, hash, mime] of uploads) {
        cf("r2", "object", "put", r2Key, "--remote", "--file", file,
          "--content-type", mime, "--cache-control", "private, no-store");
        const check = join(work, "roundtrip-" + hash.slice(0, 12));
        cf("r2", "object", "get", r2Key, "--remote", "--file", check);
        assert.equal(digest(check), hash, `R2 roundtrip verification failed for ${r2Key}`);
      }
      await assertLiveUnchanged(liveMac, liveWin);
      cf("deploy", "--message", message);
      await verifyLive();
    }

    if (process.env.GITHUB_STEP_SUMMARY) {
      const modeLabel = mode === "publish-bundle" ? "Published" : "Dry run (not uploaded)";
      appendFileSync(
        process.env.GITHUB_STEP_SUMMARY,
        [
          `## ${message} — ${modeLabel}`,
          "",
          `- **Installer:** ${origin}/`,
          ...(includeMac ? [
            `- **macOS archive SHA-256:** \`${macRelease.sha256}\` (${(macRelease.bytes / 1048576).toFixed(1)} MiB)`,
            `- **macOS DMG SHA-256:** \`${macRelease.dmgSha256}\` (${Math.round(statSync(macDmg).size / 1048576)} MiB)`,
            `- **macOS CDHash:** \`${macRelease.cdhash}\``,
          ] : [`- Preserved live macOS ${macRelease.version}`]),
          ...(includeWin ? [
            `- **Windows ZIP SHA-256:** \`${winRelease.sha256}\` (${(winRelease.bytes / 1048576).toFixed(1)} MiB)`,
            `- **Windows setup SHA-256:** \`${winRelease.setupSha256}\` (${(winRelease.setupBytes / 1048576).toFixed(1)} MiB)`,
            `- **Windows exe SHA-256:** \`${winRelease.exeSha256}\``,
            `- **Windows manifest SHA-256:** \`${winRelease.manifestSha256}\``,
            `- **Windows Authenticode signed:** \`${winRelease.signed}\``,
          ] : [`- Preserved live Windows ${winRelease.version}`]),
          ""
        ].join("\n")
      );
    }
  } else {
    // sign-macos, prepare, or publish (single-Mac workflow)
    const bootstrap = process.env.CIELON_BOOTSTRAP === "1";
    const liveRelease = await fetchLiveManifest("/updates/manifest.json", publicKey, bootstrap);
    let liveWin = null;
    const version = resolveVersion(liveRelease, null, process.env.CIELON_RELEASE_VERSION, "macos");
    console.log(`Target release version: ${version}`);

    let previousApp = process.env.CIELON_OLD_APP ? resolve(process.env.CIELON_OLD_APP) : null;
    if (!previousApp && liveRelease) {
      const prevTar = join(work, "prev.tar.gz");
      const prevDir = join(work, "prev");
      const r2Key = `${bucketName}/macos/${liveRelease.sha256}.tar.gz`;
      console.log(`Fetching previous live release ${liveRelease.version} from R2 for upgrade test...`);
      cf("r2", "object", "get", r2Key, "--remote", "--file", prevTar);
      assert.equal(digest(prevTar), liveRelease.sha256, "Previous R2 archive checksum mismatch");
      run("/bin/mkdir", ["-p", prevDir]);
      run("/usr/bin/tar", ["-xzf", prevTar, "-C", prevDir]);
      previousApp = join(prevDir, "Cielon.app");
    }
    if (previousApp && liveRelease) {
      const priorVersion = execFileSync(
        "/usr/bin/plutil",
        ["-extract", "CFBundleShortVersionString", "raw", join(previousApp, "Contents/Info.plist")],
        { encoding: "utf8" }
      ).trim();
      assert.equal(priorVersion, liveRelease.version, `CIELON_OLD_APP version (${priorVersion}) != live (${liveRelease.version})`);
      run("/usr/bin/codesign", ["--verify", "--deep", "--strict", previousApp]);
    }

    const buildEnv = {
      ...process.env,
      CIELON_SELFHOST: "1",
      ZGX_VERSION: version,
      ZGX_DMG: "1",
      CIELON_DEFAULT_EDGE_URL: edgeUrl,
      CIELON_DEFAULT_WORKOS_CLIENT_ID: workosClientId,
      CIELON_SELFHOST_INSTALL_ORIGIN: origin,
      CIELON_SELFHOST_UPDATE_PUBKEY: pubkeyHex,
      CIELON_SELFHOST_BUNDLE_ID: bundleId,
      CIELON_SELFHOST_APP_ID: appId,
      CIELON_SELFHOST_FRAME_AUTOSAVE: frameAutosave
    };

    run(join(root, "scripts/package-zgx-macos.sh"), [], { cwd: root, env: buildEnv });
    const mac = signMacArtifacts(version, work);

    if (mode !== "sign-macos") {
      liveWin = await hydrateLiveWindows(publicKey, true);
      assert(
        existsSync(winInstallerPath) && existsSync(winReleaseJsonPath),
        "index.mjs statically imports install.ps1 and release-windows-x86_64.json; run `release.mjs sign-windows` first or use the multi-platform Team Release workflow (`publish-bundle`)."
      );
      if (!liveWin) {
        const winRelease = verifyEnvelope(JSON.parse(read(winReleaseJsonPath)), publicKey, "release-windows-x86_64.json");
        verifyInstaller("windows", read(winInstallerPath), winRelease, origin);
      }
      run(process.execPath, ["--test", "download.test.mjs"], { env: buildEnv });
    }
    run("/usr/bin/ruby", ["install_test.rb"], { env: { ...buildEnv, CIELON_DMG: mac.dmg } });
    if (mode !== "sign-macos") {
      cf("deploy", "--dry-run");
    }

    if (previousApp) {
      console.log(`Testing signed upgrade from ${liveRelease?.version || "previous"} to ${version}...`);
      const output = execFileSync(
        "cargo",
        [
          "test", "--locked", "-p", "cielon-update", "--features", "selfhost",
          "--lib", "selfhost::tests::packaged_upgrade", "--", "--exact", "--ignored"
        ],
        {
          cwd: root,
          encoding: "utf8",
          stdio: ["ignore", "pipe", "inherit"],
          env: { ...buildEnv, CIELON_OLD_APP: previousApp, CIELON_SELFHOST_RELEASE_JSON: macReleaseJsonPath }
        }
      );
      process.stdout.write(output);
      assert.match(output, /test result: ok\. 1 passed;/, "The packaged upgrade test did not run");
    }

    if (mode === "publish") {
      for (const [file, suffix, hash, mime] of [
        [mac.archive, ".tar.gz", mac.sha256, "application/gzip"],
        [mac.dmg, ".dmg", mac.dmgSha256, "application/x-apple-diskimage"]
      ]) {
        const r2Key = `${bucketName}/macos/${hash}${suffix}`;
        cf("r2", "object", "put", r2Key, "--remote", "--file", file,
          "--content-type", mime, "--cache-control", "private, no-store");
        const check = join(work, "roundtrip" + suffix);
        cf("r2", "object", "get", r2Key, "--remote", "--file", check);
        assert.equal(digest(check), hash, `R2 roundtrip verification failed for ${r2Key}`);
      }
      await assertLiveUnchanged(liveRelease, liveWin);
      cf("deploy", "--message", `Cielon for Mac ${version}`);
      await verifyLive();
    }

    if (process.env.GITHUB_STEP_SUMMARY && mode !== "sign-macos") {
      const modeLabel = mode === "publish" ? "Published" : "Dry run (not uploaded)";
      appendFileSync(
        process.env.GITHUB_STEP_SUMMARY,
        [
          `## Cielon for Mac \`${version}\` — ${modeLabel}`,
          "",
          `- **Installer:** ${origin}/`,
          `- **Archive SHA-256:** \`${mac.sha256}\` (${(mac.bytes / 1048576).toFixed(1)} MiB)`,
          `- **DMG SHA-256:** \`${mac.dmgSha256}\` (${mac.dmgMiB} MiB)`,
          `- **CDHash:** \`${mac.cdhash}\``,
          `- **Bundle ID:** \`${bundleId}\``,
          ""
        ].join("\n")
      );
    }
  }
} finally {
  rmSync(wranglerConfigPath, { force: true });
  rmSync(work, { recursive: true, force: true });
}
