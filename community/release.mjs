// Build, verify, sign, test, and publish a Cielon Community for Mac release.
// Works both on Apple Silicon GitHub Actions runners and locally on a release Mac.
// Keep the private Ed25519 signing key out of source control and off Cloudflare.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash, createHmac, createPrivateKey, createPublicKey } from 'node:crypto'
import { appendFileSync, copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { verifySignedEnvelope } from './link-site.mjs'

const root = fileURLToPath(new URL('../', import.meta.url))
const out = join(root, 'target/package-community')
const repo = 'hstephan23/Cielon'
const siteOrigin = (process.env.CIELON_SITE_ORIGIN || 'https://cielon.dev').replace(/\/+$/, '')

const mode = process.argv[2] || 'prepare'
assert(['prepare', 'publish'].includes(mode), 'Usage: node community/release.mjs <prepare|publish>')

const run = (file, args, options = {}) =>
  execFileSync(file, args, { cwd: root, stdio: 'inherit', ...options })

const compareVersions = (a, b) => {
  const pa = a.split('.').map(Number)
  const pb = b.split('.').map(Number)
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i]
  }
  return 0
}

const keyFile = resolve(
  process.env.CIELON_COMMUNITY_KEY_FILE || join(homedir(), '.config/cielon-community/release-ed25519.pem'),
)
assert(existsSync(keyFile), `Missing Community Ed25519 private key at ${keyFile}`)
assert.equal(statSync(keyFile).mode & 0o077, 0, 'Community key permissions must be owner-only (0600)')
const privateKey = createPrivateKey(readFileSync(keyFile, 'utf8'))
const publicKey = createPublicKey(privateKey)
const pubkeyHex = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex')
const pinnedPubkey = readFileSync(join(root, 'crates/update/src/community.pub'), 'utf8').trim()
assert.equal(pubkeyHex, pinnedPubkey, 'Community private key does not match crates/update/src/community.pub')

// Determine signing mode (notarized when Developer ID + notary credentials are configured, else ad hoc).
const hasDeveloperId = Boolean((process.env.CODESIGN_IDENTITY || '').trim())
const hasNotary = Boolean(
  (process.env.NOTARY_KEY_PATH || '').trim() &&
    (process.env.NOTARY_KEY_ID || '').trim() &&
    (process.env.NOTARY_ISSUER_ID || '').trim(),
)
const forceAdhoc = process.env.CIELON_COMMUNITY_ADHOC === '1'
if (hasDeveloperId && !hasNotary && !forceAdhoc) {
  throw new Error('CODESIGN_IDENTITY is set without Apple notarization credentials (set NOTARY_* or CIELON_COMMUNITY_ADHOC=1)')
}
const adhoc = forceAdhoc || !hasDeveloperId

// Check latest live release on GitHub (if any) to support auto-bump and prevent accidental downgrades.
let liveVersion = null
try {
  const res = await fetch(`https://github.com/${repo}/releases/latest/download/cielon-community-macos-arm64.json`, {
    signal: AbortSignal.timeout(15000),
  })
  if (res.status === 200) {
    const raw = await res.text()
    const env = JSON.parse(raw)
    const parsed = JSON.parse(env.payload)
    if (typeof parsed?.version === 'string' && /^\d+\.\d+\.\d+$/.test(parsed.version)) {
      liveVersion = parsed.version
      console.log(`Live Community release on GitHub: ${liveVersion}`)
    }
  }
} catch {
  // No published stable release yet or offline during local prepare.
}

const fileVersion = readFileSync(join(root, 'community/VERSION'), 'utf8').trim()
const requested = (process.env.CIELON_COMMUNITY_VERSION || '').trim().replace(/^community-v|^v/, '')
let version = requested
if (!version) {
  if (process.env.CIELON_AUTO_BUMP === '1' && liveVersion) {
    const [major, minor, patch] = liveVersion.split('.')
    version = `${major}.${minor}.${Number(patch) + 1}`
  } else {
    version = fileVersion
  }
}
assert.match(version, /^\d+\.\d+\.\d+$/, `Invalid stable Community version: '${version}'`)
const prerelease = process.env.CIELON_COMMUNITY_PRERELEASE === '1'
if (liveVersion && !prerelease) {
  assert(
    compareVersions(version, liveVersion) > 0,
    `Community version ${version} must exceed the currently live version ${liveVersion}`,
  )
}
const tag = `community-v${version}`
console.log(`Target Community release: ${tag} (${adhoc ? 'ad hoc' : 'Developer ID + notarized'})`)

const buildEnv = {
  ...process.env,
  CIELON_COMMUNITY: '1',
  ZGX_VERSION: version,
  ZGX_DMG: '1',
  CIELON_COMMUNITY_VERSION: version,
  CIELON_COMMUNITY_KEY_FILE: keyFile,
  CIELON_COMMUNITY_ADHOC: adhoc ? '1' : '0',
}

run(join(root, 'scripts/package-zgx-macos.sh'), [], { env: buildEnv })
run('/usr/bin/shasum', ['-a', '256', '-c', 'SHA256SUMS'], { cwd: out })

const signArgs = [join(root, 'community/sign.mjs')]
if (adhoc) signArgs.push('--ad-hoc')
run(process.execPath, signArgs, { env: buildEnv })

const stem = `cielon-community-${version}-macos-arm64`
const dmg = join(out, `${stem}.dmg`)
const archive = join(out, `${stem}-app.tar.gz`)
const manifestPath = join(out, 'cielon-community-macos-arm64.json')
const sumsPath = join(out, 'SHA256SUMS')

const dmgSha256 = createHash('sha256').update(readFileSync(dmg)).digest('hex')
const manifestRaw = readFileSync(manifestPath, 'utf8')
const { data: releaseData } = verifySignedEnvelope(manifestRaw, version, dmgSha256, pinnedPubkey)
assert.equal(releaseData.notarized, !adhoc)

// Exercise the real Ruby installer against the real packaged DMG.
run('/usr/bin/ruby', [join(root, 'community/install_test.rb')], {
  env: {
    ...buildEnv,
    CIELON_DMG: dmg,
    CIELON_TEST_VERSION: version,
    CIELON_TEST_SHA: dmgSha256,
    CIELON_TEST_CDHASH: releaseData.cdhash,
    CIELON_TEST_NOTARIZED: releaseData.notarized ? '1' : '0',
  },
})

// Exercise the real Rust packaged upgrade flow using a temporary receipt outside the package directory.
const receiptDir = mkdtempSync(join(tmpdir(), 'cielon-community-receipt-'))
try {
  const receiptCopy = join(receiptDir, 'receipt.json')
  copyFileSync(manifestPath, receiptCopy)
  const output = execFileSync(
    'cargo',
    [
      'test', '--locked', '-p', 'cielon-update', '--features', 'community',
      '--lib', 'community::tests::packaged_upgrade', '--', '--exact', '--ignored',
    ],
    {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'inherit'],
      env: { ...buildEnv, CIELON_TEST_RECEIPT: receiptCopy },
    },
  )
  process.stdout.write(output)
  assert.match(output, /test result: ok\. 1 passed;/, 'The Community packaged upgrade test did not run')
} finally {
  rmSync(receiptDir, { recursive: true, force: true })
}

run(process.execPath, ['--test', join(root, 'community/link-site.test.mjs')])
run(process.execPath, ['--test', join(root, 'apps/cielon-site/changelog/worker.test.mjs')])

async function publishToSite(body) {
  const secret = (process.env.CIELON_CHANGELOG_KEY || '').trim()
  if (!secret) {
    console.log('CIELON_CHANGELOG_KEY not set; skipping live cielon.dev KV update.')
    return false
  }
  const timestamp = String(Date.now())
  const signature = createHmac('sha256', secret).update(`${timestamp}.${body}`).digest('hex')
  const response = await fetch(`${siteOrigin}/api/community-release`, {
    method: 'PUT',
    body,
    headers: {
      'Content-Type': 'application/json',
      'Content-Length': String(Buffer.byteLength(body)),
      'X-Cielon-Timestamp': timestamp,
      'X-Cielon-Signature': signature,
    },
    signal: AbortSignal.timeout(20000),
  })
  if (![200, 204].includes(response.status)) {
    throw new Error(`Site update failed (HTTP ${response.status})`)
  }
  console.log(`Updated ${siteOrigin}/api/community-release (HTTP ${response.status})`)
  return true
}

async function verifyLiveSite() {
  let consecutive = 0
  for (let attempt = 0; attempt < 20; attempt++) {
    try {
      const scriptRes = await fetch(`${siteOrigin}/community/install.rb`, {
        redirect: 'error',
        signal: AbortSignal.timeout(15000),
      })
      assert.equal(scriptRes.status, 200)
      const script = await scriptRes.text()
      assert(script.includes(`VERSION = '${version}'`), 'install.rb version mismatch')
      assert(script.includes(`SHA = '${dmgSha256}'`), 'install.rb SHA mismatch')
      assert(script.includes(`CDHASH = '${releaseData.cdhash}'`), 'install.rb CDHash mismatch')
      const scriptSha = createHash('sha256').update(script).digest('hex')

      const pageRes = await fetch(`${siteOrigin}/community`, {
        redirect: 'error',
        signal: AbortSignal.timeout(15000),
      })
      assert.equal(pageRes.status, 200)
      const html = await pageRes.text()
      assert(html.includes(scriptSha), '/community page does not pin the live install.rb SHA-256')
      assert(html.includes(`v${version}`), '/community page missing live version')
      if (++consecutive === 2) {
        console.log(`Verified live ${siteOrigin}/community and /community/install.rb for ${version}`)
        return
      }
    } catch (error) {
      consecutive = 0
      if (attempt === 19) throw error
    }
    await new Promise((done) => setTimeout(done, 2000))
  }
}

if (mode === 'publish') {
  const signingNote = releaseData.notarized
    ? 'Signed with Developer ID Application and notarized by Apple.'
    : `Ad hoc signed preview build. Install cleanly without macOS browser quarantine via the verified installer at ${siteOrigin}/community.`
  const notes = [
    `Cielon Community ${version} for Apple Silicon Macs (macOS ${releaseData.minimumMacOS}+).`,
    '',
    signingNote,
    '',
    `- **Install page:** ${siteOrigin}/community`,
    `- **DMG SHA-256:** \`${dmgSha256}\``,
    `- **Archive SHA-256:** \`${releaseData.sha256}\``,
    `- **CDHash:** \`${releaseData.cdhash}\``,
  ].join('\n')

  const ghArgs = [
    'release', 'create', tag,
    dmg, archive, manifestPath, sumsPath,
    '--repo', repo,
    '--title', `Cielon Community ${version}`,
    '--notes', notes,
  ]
  if (prerelease) ghArgs.push('--prerelease')
  if ((process.env.CIELON_RELEASE_TARGET || '').trim()) {
    ghArgs.push('--target', process.env.CIELON_RELEASE_TARGET.trim())
  }
  run('gh', ghArgs)

  if (!prerelease) {
    const updatedSite = await publishToSite(manifestRaw)
    if (updatedSite) {
      await verifyLiveSite()
      // Refresh /changelog directly because releases created with GITHUB_TOKEN
      // inside GitHub Actions do not trigger the downstream release webhook.
      try {
        run(process.execPath, [join(root, 'apps/cielon-site/changelog/publish.mjs'), '--publish'], {
          env: { ...process.env, CIELON_SITE_ORIGIN: siteOrigin },
        })
      } catch (error) {
        console.warn(`Warning: automatic changelog refresh failed (${error.message}); rerun the Cielon changelog workflow to sync.`)
      }
    }
  }
}

if (process.env.GITHUB_STEP_SUMMARY) {
  const modeLabel = mode === 'publish' ? 'Published' : 'Dry run (not uploaded)'
  appendFileSync(
    process.env.GITHUB_STEP_SUMMARY,
    [
      `## Cielon Community \`${version}\` — ${modeLabel}`,
      '',
      `- **Signing:** ${releaseData.notarized ? 'Developer ID + Notarized' : 'Ad hoc'}`,
      `- **Install page:** ${siteOrigin}/community`,
      `- **GitHub Release:** https://github.com/${repo}/releases/tag/${tag}`,
      `- **Archive SHA-256:** \`${releaseData.sha256}\` (${(releaseData.bytes / 1048576).toFixed(1)} MiB)`,
      `- **DMG SHA-256:** \`${dmgSha256}\` (${Math.round(releaseData.dmgBytes / 1048576)} MiB)`,
      `- **CDHash:** \`${releaseData.cdhash}\``,
      '',
    ].join('\n'),
  )
}
