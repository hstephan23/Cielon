// Maintainer-only step. No network upload, tagging or GitHub release creation.
import { execFileSync, spawnSync } from 'node:child_process'
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto'
import { readFileSync, writeFileSync, statSync, mkdtempSync, rmSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'

const root = fileURLToPath(new URL('../', import.meta.url))
const dir = join(root, 'target/package-community')
const read = path => readFileSync(path, 'utf8').trim()
const version = (process.env.CIELON_COMMUNITY_VERSION || read(join(root, 'community/VERSION'))).replace(/^community-v|^v/, '')
assert.match(version, /^\d+\.\d+\.\d+$/)
const name = `cielon-community-${version}-macos-arm64`
const dmg = join(dir, name + '.dmg')
const archive = join(dir, name + '-app.tar.gz')
const app = join(dir, 'Cielon Community.app')

let local = false
let adhoc = process.env.CIELON_COMMUNITY_ADHOC === '1'
let receiptPath = null
const args = process.argv.slice(2)
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--ad-hoc') {
    adhoc = true
  } else if (args[i] === '--test-receipt') {
    local = true
    receiptPath = args[++i]
    assert(receiptPath, 'Usage: node community/sign.mjs [--ad-hoc] [--test-receipt /path/outside/package/fixture.json]')
  } else {
    assert.fail('Usage: node community/sign.mjs [--ad-hoc] [--test-receipt /path/outside/package/fixture.json]')
  }
}

const notarized = !local && !adhoc
const dest = local ? resolve(receiptPath) : join(dir, 'cielon-community-macos-arm64.json')
assert(!local || !dest.startsWith(dir + '/'), 'Test receipts must stay outside the release directory')
const run = (exe, ...cmdArgs) => execFileSync(exe, cmdArgs, { encoding: 'utf8' }).trim()
const plist = key => run('/usr/bin/plutil', '-extract', key, 'raw', '-o', '-', join(app, 'Contents/Info.plist'))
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

const keyPath = resolve(process.env.CIELON_COMMUNITY_KEY_FILE || join(homedir(), '.config/cielon-community/release-ed25519.pem'))
assert.equal(statSync(keyPath).mode & 0o077, 0, 'Limit the private key to its owner')
const key = createPrivateKey(read(keyPath))
const pub = createPublicKey(key)
assert.equal(key.asymmetricKeyType, 'ed25519')
assert.equal(Buffer.from(pub.export({ format: 'jwk' }).x, 'base64url').toString('hex'),
  read(join(root, 'crates/update/src/community.pub')), 'Wrong Community signing key')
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
