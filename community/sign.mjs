// Maintainer-only step. No network upload, tagging or GitHub release creation.
import { execFileSync, spawnSync } from 'node:child_process'
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto'
import { existsSync, readFileSync, writeFileSync, statSync, mkdtempSync, rmSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'

const root = fileURLToPath(new URL('../', import.meta.url))
const dir = join(root, 'target/package-community')
const read = (path) => readFileSync(path, 'utf8').trim()
const sha256File = (path) => createHash('sha256').update(readFileSync(path)).digest('hex')
const version = (process.env.CIELON_COMMUNITY_VERSION || read(join(root, 'community/VERSION'))).replace(/^community-v|^v/, '')
assert.match(version, /^\d+\.\d+\.\d+$/)

let local = false
let adhoc = process.env.CIELON_COMMUNITY_ADHOC === '1'
let windowsMode = false
let windowsSigned = process.env.CIELON_WINDOWS_SIGNED === '1'
let receiptPath = null
const args = process.argv.slice(2)
const usage = 'Usage: node community/sign.mjs [--ad-hoc] [--windows] [--signed] [--test-receipt /path/outside/package/fixture.json]'
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--ad-hoc') {
    adhoc = true
  } else if (args[i] === '--windows') {
    windowsMode = true
  } else if (args[i] === '--signed') {
    windowsSigned = true
  } else if (args[i] === '--test-receipt') {
    local = true
    receiptPath = args[++i]
    assert(receiptPath, usage)
  } else {
    assert.fail(usage)
  }
}

const keyPath = resolve(process.env.CIELON_COMMUNITY_KEY_FILE || join(homedir(), '.config/cielon-community/release-ed25519.pem'))
if (process.platform !== 'win32') {
  assert.equal(statSync(keyPath).mode & 0o077, 0, 'Limit the private key to its owner')
}
const key = createPrivateKey(read(keyPath))
const pub = createPublicKey(key)
assert.equal(key.asymmetricKeyType, 'ed25519')
const pubkeyHex = Buffer.from(pub.export({ format: 'jwk' }).x, 'base64url').toString('hex')
assert.equal(
  pubkeyHex,
  read(join(root, 'crates/update/src/community.pub')),
  'Wrong Community signing key',
)

function extractZipFiles(zipPath, destDir, files) {
  if (process.platform === 'win32') {
    const script = [
      "$ErrorActionPreference = 'Stop'",
      'Add-Type -AssemblyName System.IO.Compression.FileSystem',
      '$zip = [IO.Compression.ZipFile]::OpenRead($env:CIELON_ZIP)',
      'try {',
      "  foreach ($rel in ($env:CIELON_FILES -split '\\|')) {",
      "    $norm = $rel.Replace('/', '\\')",
      "    $entry = $zip.Entries | Where-Object { $_.FullName.Replace('/', '\\') -eq $norm } | Select-Object -First 1",
      '    if (-not $entry) { throw "Missing entry in ZIP: $rel" }',
      '    $outPath = Join-Path $env:CIELON_DEST $norm',
      '    $parent = Split-Path $outPath -Parent',
      '    if ($parent) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }',
      '    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $outPath, $true)',
      '  }',
      '} finally { $zip.Dispose() }',
    ].join('\n')
    execFileSync('pwsh', ['-NoProfile', '-Command', script], {
      stdio: 'inherit',
      env: { ...process.env, CIELON_ZIP: zipPath, CIELON_DEST: destDir, CIELON_FILES: files.join('|') },
    })
  } else {
    const py = [
      'import os, sys, zipfile',
      "zp, dest, flist = sys.argv[1], sys.argv[2], sys.argv[3].split('|')",
      'with zipfile.ZipFile(zp) as z:',
      "  names = {n.replace('\\\\', '/'): n for n in z.namelist()}",
      '  for rel in flist:',
      "    if rel not in names: raise SystemExit(f'Missing entry in ZIP: {rel}')",
      '    out = os.path.join(dest, rel)',
      '    os.makedirs(os.path.dirname(out), exist_ok=True)',
      "    with z.open(names[rel]) as src, open(out, 'wb') as dst: dst.write(src.read())",
    ].join('\n')
    execFileSync('python3', ['-c', py, zipPath, destDir, files.join('|')], { stdio: 'inherit' })
  }
}

if (windowsMode) {
  const dest = local ? resolve(receiptPath) : join(dir, 'cielon-community-windows-x86_64.json')
  assert(!local || !dest.startsWith(dir + '/') && !dest.startsWith(dir + '\\'), 'Test receipts must stay outside the release directory')
  const zipPath = join(dir, `cielon-community-${version}-windows-x86_64.zip`)
  const setupPath = join(dir, `cielon-community-${version}-windows-x86_64-setup.exe`)
  assert(existsSync(zipPath), `Missing Windows ZIP: ${zipPath}`)
  assert(existsSync(setupPath), `Missing Windows setup installer: ${setupPath}`)
  const tmp = mkdtempSync(join(tmpdir(), 'cielon-community-win-'))
  try {
    const exeRel = 'cielon.exe'
    const manifestRel = `beta/${version}/package-manifest.json`
    const engineRel = `beta/${version}/engine/cielon.exe`
    extractZipFiles(zipPath, tmp, [exeRel, manifestRel, engineRel])
    const exePath = join(tmp, exeRel)
    const manifestPath = join(tmp, manifestRel)
    const enginePath = join(tmp, engineRel)
    assert(readFileSync(exePath).includes(pubkeyHex), 'Windows cielon.exe is missing embedded Community public key')
    assert(readFileSync(enginePath).includes(pubkeyHex), 'Windows engine/cielon.exe is missing embedded Community public key')
    const pkgManifest = JSON.parse(read(manifestPath))
    assert.equal(pkgManifest.engine_version, version, 'package-manifest.json engine_version mismatch')

    const payload = JSON.stringify({
      edition: 'community-windows-x86_64',
      version,
      engineVersion: version,
      minimumWindows: '10.0',
      bytes: statSync(zipPath).size,
      sha256: sha256File(zipPath),
      setupBytes: statSync(setupPath).size,
      setupSha256: sha256File(setupPath),
      exeSha256: sha256File(exePath),
      manifestSha256: sha256File(manifestPath),
      signed: windowsSigned,
    })
    const signature = sign(null, Buffer.from(payload), key)
    assert(verify(null, Buffer.from(payload), pub, signature))
    writeFileSync(dest, JSON.stringify({ payload, signature: signature.toString('hex') }) + '\n', { mode: 0o600 })
    console.log(
      local
        ? 'Local Windows update test fixture written'
        : `Signed Community Windows release metadata written (${windowsSigned ? 'Authenticode signed' : 'unsigned preview'})`,
      dest,
    )
  } finally {
    rmSync(tmp, { recursive: true, force: true })
  }
  process.exit(0)
}

const name = `cielon-community-${version}-macos-arm64`
const dmg = join(dir, name + '.dmg')
const archive = join(dir, name + '-app.tar.gz')
const app = join(dir, 'Cielon Community.app')

const notarized = !local && !adhoc
const dest = local ? resolve(receiptPath) : join(dir, 'cielon-community-macos-arm64.json')
assert(!local || !dest.startsWith(dir + '/'), 'Test receipts must stay outside the release directory')
const run = (exe, ...cmdArgs) => execFileSync(exe, cmdArgs, { encoding: 'utf8' }).trim()
const plist = (k) => run('/usr/bin/plutil', '-extract', k, 'raw', '-o', '-', join(app, 'Contents/Info.plist'))
function checkBundle(path) {
  run('/usr/bin/codesign', '--verify', '--strict', '--deep', path)
  const display = spawnSync('/usr/bin/codesign', ['--display', '--verbose=4', path], { encoding: 'utf8' })
  assert.equal(display.status, 0)
  assert.match(display.stderr, /^Identifier=dev\.cielon\.community$/m)
  if (notarized) assert.match(display.stderr, /^Authority=Developer ID Application:/m, 'Developer ID Application signing required (pass --ad-hoc for ad hoc releases)')
  const hash = display.stderr.match(/^CDHash=([a-f0-9]{40})$/m)?.[1]
  assert(hash, 'Missing code directory hash')
  return hash
}
assert.equal(plist('ZeronVersion'), version)
assert.equal(plist('ZeronEngineVersion'), version)
assert.equal(plist('CFBundleIdentifier'), 'dev.cielon.community')
const cdhash = checkBundle(app)
if (notarized) {
  run('/usr/bin/xcrun', 'stapler', 'validate', app)
  run('/usr/bin/codesign', '--verify', '--strict', dmg)
  run('/usr/bin/xcrun', 'stapler', 'validate', dmg)
}
run('/usr/bin/hdiutil', 'verify', dmg)
const dmgBytes = readFileSync(dmg)
const dmgSha256 = createHash('sha256').update(dmgBytes).digest('hex')
const bytes = readFileSync(archive)
const sha256 = createHash('sha256').update(bytes).digest('hex')
const tmp = mkdtempSync(join(tmpdir(), 'cielon-update-'))
try {
  run('/usr/bin/tar', '-xzf', archive, '-C', tmp)
  const copy = join(tmp, 'Cielon Community.app')
  assert.equal(checkBundle(copy), cdhash, 'Archive does not match the packaged app')
  run(join(copy, 'Contents/MacOS/cielon'), '--verify-package')
} finally {
  rmSync(tmp, { recursive: true, force: true })
}

const payload = JSON.stringify({
  edition: 'community-macos-arm64',
  version,
  engineVersion: version,
  minimumMacOS: plist('LSMinimumSystemVersion'),
  bytes: bytes.length,
  sha256,
  cdhash,
  dmgBytes: dmgBytes.length,
  dmgSha256,
  notarized,
})
const signature = sign(null, Buffer.from(payload), key)
assert(verify(null, Buffer.from(payload), pub, signature))
writeFileSync(dest, JSON.stringify({ payload, signature: signature.toString('hex') }) + '\n', { mode: 0o600 })
console.log(
  local
    ? 'Local update test fixture written'
    : `Signed Community release metadata written (${notarized ? 'notarized' : 'ad hoc'})`,
  dest,
)
