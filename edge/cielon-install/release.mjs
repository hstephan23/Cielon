// Build, verify, sign, test, and publish a self-hosted Cielon for Mac release.
// Works both on Apple Silicon GitHub Actions runners and locally on a release Mac.
// Keep the private Ed25519 signing key off Cloudflare and out of source control.
import { execFileSync } from "node:child_process";
import { createHash, createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import { appendFileSync, chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { strict as assert } from "node:assert";

const here = import.meta.dirname;
const root = resolve(here, "../..");
const out = join(root, "target/package-zgx-selfhost");
const templatePath = join(here, "install.rb.template");
const installerPath = join(here, "install.rb");
const releaseJsonPath = join(here, "release.json");
const wranglerConfigPath = join(here, "wrangler.deploy.jsonc");

const mode = process.argv[2] || "publish";
assert(["publish", "prepare", "verify"].includes(mode), "Usage: node release.mjs <publish|prepare|verify>");

const reqEnv = (name) => {
  const val = (process.env[name] || "").trim();
  assert(val.length > 0, `Missing required environment variable: ${name}`);
  return val;
};

const origin = reqEnv("CIELON_INSTALL_ORIGIN").replace(/\/+$/, "");
assert(origin.startsWith("https://"), "CIELON_INSTALL_ORIGIN must start with https://");

const read = (file) => readFileSync(file, "utf8");
const digest = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");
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

async function verifyLive() {
  const expected = JSON.parse(read(releaseJsonPath));
  const { version } = JSON.parse(expected.payload);
  const scriptHash = digest(installerPath);
  const archive = `/updates/cielon-${version}-macos-arm64-app.tar.gz`;
  // The install page, script and feed may reach different Workers during rollout.
  // Retry the entire set without re-uploading the build.
  let consecutive = 0;
  for (let attempt = 0; attempt < 30; attempt++) {
    try {
      assert.equal(createHash("sha256").update(await liveText("/install.rb")).digest("hex"), scriptHash);
      assert.deepEqual(JSON.parse(await liveText("/updates/manifest.json")), expected);
      assert((await liveText("/")).includes(scriptHash));
      for (const path of ["/macos", archive]) {
        const response = await fetch(origin + path, { redirect: "error", signal: AbortSignal.timeout(20000) });
        await response.body?.cancel();
        assert.equal(response.status, 401);
      }
      if (++consecutive === 2) {
        console.log(`Verified the live Cielon installer and update feed for ${version}`);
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

const keyFile = resolve(process.env.CIELON_RELEASE_KEY_FILE || join(homedir(), ".config/cielon-release/ed25519.pem"));
assert(existsSync(keyFile), `Missing Ed25519 private key at ${keyFile}`);
assert.equal(statSync(keyFile).mode & 0o077, 0, "Release key permissions must be owner-only (0600)");
const privateKey = createPrivateKey(readFileSync(keyFile));
const publicKey = createPublicKey(privateKey);
const pubkeyHex = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
assert.match(pubkeyHex, /^[0-9a-f]{64}$/);

const wranglerBin = existsSync(join(root, "edge/node_modules/.bin/wrangler"))
  ? join(root, "edge/node_modules/.bin/wrangler")
  : "wrangler";
const cf = (...args) => run(wranglerBin, [...args, "--config", wranglerConfigPath]);

const compareVersions = (a, b) => {
  const pa = a.split(".").map(Number);
  const pb = b.split(".").map(Number);
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i];
  }
  return 0;
};

// Inspect currently live release and verify our signing key matches it before spending build time.
const bootstrap = process.env.CIELON_BOOTSTRAP === "1";
const liveManifestRaw = await liveText("/updates/manifest.json", bootstrap);
let liveRelease = null;
if (liveManifestRaw) {
  const liveEnvelope = JSON.parse(liveManifestRaw);
  const keyMatchesLive = verify(
    null,
    Buffer.from(liveEnvelope.payload),
    publicKey,
    Buffer.from(liveEnvelope.signature, "hex")
  );
  assert(
    keyMatchesLive,
    "Refusing to build: Ed25519 signing key does not match the live /updates/manifest.json signature"
  );
  liveRelease = JSON.parse(liveEnvelope.payload);
  console.log(`Live release verified with matching key: ${liveRelease.version}`);
}

const requestedVersion = (process.env.CIELON_RELEASE_VERSION || "").trim().replace(/^v/, "");
let version = requestedVersion;
if (!version) {
  assert(liveRelease, "Set CIELON_RELEASE_VERSION when bootstrapping a new installer");
  const [major, minor, patch] = liveRelease.version.split(".");
  version = `${major}.${minor}.${Number(patch) + 1}`;
}
assert.match(version, /^\d+\.\d+\.\d+$/, `Invalid stable release version: '${version}'`);
if (liveRelease) {
  assert(
    compareVersions(version, liveRelease.version) > 0,
    `Release version ${version} must exceed the currently live version ${liveRelease.version}`
  );
}
console.log(`Target release version: ${version}`);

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
    { type: "Text", globs: ["**/*.rb", "**/*.svg"], fallthrough: true },
    { type: "Data", globs: ["**/*.webp", "**/*.woff2", "**/*.ttf"], fallthrough: true }
  ]
};

const work = mkdtempSync(join(tmpdir(), "cielon-release-"));
writeFileSync(wranglerConfigPath, JSON.stringify(wranglerConfig, null, 2) + "\n", { mode: 0o600 });
chmodSync(wranglerConfigPath, 0o600);

try {
  // Resolve the previously published app BEFORE building so R2 auth & upgrade baseline fail fast.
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

  const dmg = join(out, `cielon-${version}-macos-arm64.dmg`);
  const archive = join(out, `cielon-${version}-macos-arm64-app.tar.gz`);
  const unpackDir = join(work, "new");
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

  const renderedInstaller = read(templatePath)
    .replaceAll("__VERSION__", version)
    .replaceAll("__SHA__", dmgSha256)
    .replaceAll("__SIZE_MIB__", String(dmgMiB))
    .replaceAll("__DOWNLOAD_URL__", `${origin}/macos`)
    .replaceAll("__WORKOS_CLIENT_ID__", workosClientId)
    .replaceAll("__BUNDLE_ID__", bundleId)
    .replaceAll("__CALLBACK_PORT__", callbackPort);
  const leftoverTokens = (renderedInstaller.match(/__[A-Z0-9_]+__/g) || []).filter((t) => t !== "__FILE__");
  assert.equal(leftoverTokens.length, 0, `Unreplaced template token(s) in install.rb: ${leftoverTokens.join(", ")}`);

  writeFileSync(installerPath, renderedInstaller);
  writeFileSync(releaseJsonPath, JSON.stringify(manifest, null, 2) + "\n");

  run(process.execPath, ["--test", "download.test.mjs"], { env: buildEnv });
  run("/usr/bin/ruby", ["install_test.rb"], { env: { ...buildEnv, CIELON_DMG: dmg } });
  cf("deploy", "--dry-run");

  if (previousApp) {
    console.log(`Testing signed upgrade from ${liveRelease?.version || "previous"} to ${version}...`);
    const output = execFileSync(
      "cargo",
      [
        "test", "--locked", "-p", "zeron-update", "--features", "selfhost",
        "--lib", "selfhost::tests::packaged_upgrade", "--", "--exact", "--ignored"
      ],
      {
        cwd: root,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "inherit"],
        env: { ...buildEnv, CIELON_OLD_APP: previousApp, CIELON_SELFHOST_RELEASE_JSON: releaseJsonPath }
      }
    );
    process.stdout.write(output);
    assert.match(output, /test result: ok\. 1 passed;/, "The packaged upgrade test did not run");
  }

  if (mode === "publish") {
    for (const [file, suffix, hash, mime] of [
      [archive, ".tar.gz", sha256, "application/gzip"],
      [dmg, ".dmg", dmgSha256, "application/x-apple-diskimage"]
    ]) {
      const r2Key = `${bucketName}/macos/${hash}${suffix}`;
      cf("r2", "object", "put", r2Key, "--remote", "--file", file,
        "--content-type", mime, "--cache-control", "private, no-store");
      const check = join(work, "roundtrip" + suffix);
      cf("r2", "object", "get", r2Key, "--remote", "--file", check);
      assert.equal(digest(check), hash, `R2 roundtrip verification failed for ${r2Key}`);
    }
    if (liveRelease) {
      const latestCheck = JSON.parse(JSON.parse(await liveText("/updates/manifest.json")).payload).version;
      assert.equal(latestCheck, liveRelease.version, "Another release went live concurrently");
    }
    cf("deploy", "--message", `Cielon for Mac ${version}`);
    await verifyLive();
  }

  if (process.env.GITHUB_STEP_SUMMARY) {
    const modeLabel = mode === "publish" ? "Published" : "Dry run (not uploaded)";
    appendFileSync(
      process.env.GITHUB_STEP_SUMMARY,
      [
        `## Cielon for Mac \`${version}\` — ${modeLabel}`,
        "",
        `- **Installer:** ${origin}/`,
        `- **Archive SHA-256:** \`${sha256}\` (${(bytes / 1048576).toFixed(1)} MiB)`,
        `- **DMG SHA-256:** \`${dmgSha256}\` (${dmgMiB} MiB)`,
        `- **CDHash:** \`${cdhash}\``,
        `- **Bundle ID:** \`${bundleId}\``,
        ""
      ].join("\n")
    );
  }
} finally {
  rmSync(wranglerConfigPath, { force: true });
  rmSync(work, { recursive: true, force: true });
}
