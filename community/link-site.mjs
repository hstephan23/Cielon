// Replace the source-first CTA once the verified DMG and signed manifest are public on GitHub.
// This edits static files locally. Visitors never need to contact the GitHub API.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash, createPublicKey, verify } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const repo = 'hstephan23/Cielon'
const index = new URL('../apps/cielon-site/index.html', import.meta.url)
const bundled = new URL('../apps/cielon-site/community/bundled-release.mjs', import.meta.url)
const pubkeyPath = new URL('../crates/update/src/community.pub', import.meta.url)
const defaultVersion = readFileSync(new URL('./VERSION', import.meta.url), 'utf8').trim()

function releaseParts(version = defaultVersion) {
  assert.match(version, /^\d+\.\d+\.\d+$/)
  const tag = 'community-v' + version
  const name = `cielon-community-${version}-macos-arm64.dmg`
  const manifestName = 'cielon-community-macos-arm64.json'
  const url = `https://github.com/${repo}/releases/download/${tag}/${name}`
  const manifestUrl = `https://github.com/${repo}/releases/download/${tag}/${manifestName}`
  return { version, tag, name, manifestName, url, manifestUrl }
}

export function verifySignedEnvelope(rawJson, expectedVersion, expectedDmgSha256, pubkeyHex) {
  const envelope = typeof rawJson === 'string' ? JSON.parse(rawJson) : rawJson
  assert.equal(typeof envelope?.payload, 'string', 'Missing signed manifest payload')
  assert.match(envelope?.signature || '', /^[a-f0-9]{128}$/, 'Invalid Ed25519 signature format')
  const keyHex = (pubkeyHex || readFileSync(pubkeyPath, 'utf8')).trim()
  const pubKey = createPublicKey({
    key: { kty: 'OKP', crv: 'Ed25519', x: Buffer.from(keyHex, 'hex').toString('base64url') },
    format: 'jwk',
  })
  assert(
    verify(null, Buffer.from(envelope.payload), pubKey, Buffer.from(envelope.signature, 'hex')),
    'Community manifest Ed25519 signature verification failed',
  )
  const data = JSON.parse(envelope.payload)
  assert.equal(data.edition, 'community-macos-arm64')
  assert.equal(data.version, expectedVersion)
  assert.equal(data.engineVersion, expectedVersion)
  assert.equal(data.dmgSha256, expectedDmgSha256, 'Signed manifest dmgSha256 differs from DMG')
  assert.equal(typeof data.notarized, 'boolean')
  return { envelope, data }
}

export function renderBundledRelease(envelope) {
  return (
    '// Populated by community/link-site.mjs once a verified Community release is public.\n' +
    'export const bundledCommunityRelease = ' +
    JSON.stringify({ payload: envelope.payload, signature: envelope.signature }, null, 2) +
    '\n'
  )
}

export function linkDownload(html, release, sha256, options = {}) {
  const version = options.version || defaultVersion
  const notarized = options.notarized ?? true
  const { tag, name, url, manifestName, manifestUrl } = releaseParts(version)
  assert.equal(release.tag_name, tag)
  assert.equal(release.draft, false)
  const asset = release.assets.find((a) => a.name === name)
  assert.equal(asset?.state, 'uploaded', 'Community disk image missing')
  assert.equal(asset.browser_download_url, url)
  assert.equal(asset.digest, 'sha256:' + sha256, 'Public DMG differs from the verified local build')
  if (options.manifestSha256) {
    const manifestAsset = release.assets.find((a) => a.name === manifestName)
    assert.equal(manifestAsset?.state, 'uploaded', 'Signed Community manifest missing from release')
    assert.equal(manifestAsset.browser_download_url, manifestUrl)
    assert.equal(
      manifestAsset.digest,
      'sha256:' + options.manifestSha256,
      'Public Community manifest differs from the verified local manifest',
    )
  }
  const slot = /<!-- community-download -->[\s\S]*?<!-- \/community-download -->/
  assert.match(html, slot)
  if (!notarized) {
    const label = release.prerelease ? 'Install Mac preview' : 'Install Community for Mac'
    return html.replace(
      slot,
      `<!-- community-download -->
        <p>Cielon Community runs 100% locally on Apple silicon Macs (macOS 13+) — no account or server required. For orgs, live sharing or mobile sync, self-host Cielon Edge or use an invited team deployment.</p>
        <div class="actions">
          <a class="button primary" href="/community">${label} <svg class="icon" aria-hidden="true"><use href="#arrow"/></svg></a>
          <a class="button glass" href="https://github.com/${repo}/tree/main/edge">Self-host Edge <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
        </div>
        <div class="closing-links">
          <a class="text-link" href="https://cielon-install.harrison-b86.workers.dev/">Private team installer <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
          <a class="text-link" href="https://github.com/${repo}/tree/main/community">Build from source <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
        </div>
        <!-- /community-download -->`,
    )
  }
  const label = release.prerelease ? 'Download Mac preview' : 'Download for Mac'
  return html.replace(
    slot,
    `<!-- community-download -->
        <p>Cielon Community runs 100% locally on Apple silicon Macs (macOS 13+) — no account or server required. For orgs, live sharing or mobile sync, self-host Cielon Edge or use an invited team deployment.</p>
        <div class="actions">
          <a class="button primary" href="${url}">${label} <svg class="icon" aria-hidden="true"><use href="#down"/></svg></a>
          <a class="button glass" href="https://github.com/${repo}/tree/main/edge">Self-host Edge <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
        </div>
        <div class="closing-links">
          <a class="text-link" href="/community">Terminal installer <svg class="icon" aria-hidden="true"><use href="#arrow"/></svg></a>
          <a class="text-link" href="https://cielon-install.harrison-b86.workers.dev/">Private team installer <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
        </div>
        <!-- /community-download -->`,
  )
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2)
  const adhoc = args.includes('--ad-hoc') || process.env.CIELON_COMMUNITY_ADHOC === '1'
  for (const arg of args) {
    assert.equal(arg, '--ad-hoc', 'Usage: node community/link-site.mjs [--ad-hoc]')
  }
  const version = (process.env.CIELON_COMMUNITY_VERSION || defaultVersion).replace(/^community-v|^v/, '')
  const { tag, name, manifestName } = releaseParts(version)
  const response = await fetch(`https://api.github.com/repos/${repo}/releases/tags/${tag}`)
  if (!response.ok) {
    throw new Error(`Public release unavailable (HTTP ${response.status}). The site is unchanged.`)
  }
  const dmg = fileURLToPath(new URL('../target/package-community/' + name, import.meta.url))
  const manifestPath = fileURLToPath(new URL('../target/package-community/' + manifestName, import.meta.url))
  if (!adhoc) {
    execFileSync('/usr/bin/codesign', ['--verify', '--strict', dmg])
    execFileSync('/usr/bin/xcrun', ['stapler', 'validate', dmg])
  }
  execFileSync('/usr/bin/hdiutil', ['verify', dmg])
  const digest = createHash('sha256').update(readFileSync(dmg)).digest('hex')
  const manifestRaw = readFileSync(manifestPath, 'utf8')
  const manifestSha256 = createHash('sha256').update(manifestRaw).digest('hex')
  const { envelope, data } = verifySignedEnvelope(manifestRaw, version, digest)
  assert.equal(data.notarized, !adhoc, adhoc ? 'Manifest was signed as notarized; omit --ad-hoc' : 'Manifest was signed ad hoc; pass --ad-hoc')
  const html = linkDownload(readFileSync(index, 'utf8'), await response.json(), digest, {
    version,
    notarized: data.notarized,
    manifestSha256,
  })
  writeFileSync(index, html)
  writeFileSync(bundled, renderBundledRelease(envelope))
  console.log(`Prepared the website locally for ${tag} (${data.notarized ? 'notarized' : 'ad hoc'})`)
}
