import { createHash, createHmac, generateKeyPairSync, sign } from 'node:crypto'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import worker, { teamVersion } from '../worker.mjs'
import { endpoint, feedKey } from './entries.mjs'
import { bundledCommunityWindowsRelease } from '../community/bundled-release.mjs'
import { renderCommunityInstaller } from '../community/install.mjs'
import { renderCommunityWindowsInstaller } from '../community/install-windows.mjs'
import { renderCommunityPage } from '../community/page.mjs'
import {
  communityEndpoint,
  communityKeyName,
  communityWindowsKeyName,
  compareVersions,
  resolveCommunityRelease,
  resolveCommunityWindowsRelease,
  verifyAnyCommunityRelease,
  verifyCommunityRelease,
  verifyCommunityWindowsRelease,
} from '../community/release.mjs'

const records = [{
  tag: 'community-v0.1.14',
  version: '0.1.14',
  title: 'Cielon v0.1.14',
  summary: 'Choose a theme in Settings.',
  notes: ['Configure Navigator Auto Crew and Mission Board.'],
  published: '2026-12-22T04:12:47Z',
  category: 'Features',
}]
const origin = 'https://cielon.dev'
const secret = 'test-only'

function request(data, { key = secret, time = Date.now(), message, path = endpoint } = {}) {
  const body = typeof data === 'string' ? data : JSON.stringify(data)
  const signature = createHmac('sha256', key).update(time + '.' + (message || body)).digest('hex')
  return new Request(origin + path, { method: 'PUT', body, headers: {
    'Content-Length': String(Buffer.byteLength(body)), 'X-Cielon-Timestamp': String(time),
    'X-Cielon-Signature': signature,
  } })
}

function makeSignedCommunity(overrides = {}) {
  const { privateKey, publicKey } = generateKeyPairSync('ed25519')
  const pubHex = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex')
  const version = overrides.version || '0.1.0'
  const payload = JSON.stringify({
    edition: 'community-macos-arm64',
    version,
    engineVersion: version,
    minimumMacOS: '13.0',
    bytes: 90464920,
    sha256: 'a1'.repeat(32),
    cdhash: 'b2'.repeat(20),
    dmgBytes: 88123456,
    dmgSha256: 'c3'.repeat(32),
    notarized: false,
    ...overrides,
  })
  const signature = sign(null, Buffer.from(payload), privateKey).toString('hex')
  return { envelope: { payload, signature }, pubHex, privateKey }
}

test('rejects unsigned, stale, malformed and altered requests and avoids redundant writes', async () => {
  const writes = []
  const env = { CIELON_CHANGELOG_KEY: secret, CHANGELOG: {
    get: async () => writes.at(-1)?.[1], put: async (...pair) => writes.push(pair),
  } }
  for (const options of [{ key: 'other' }, { time: Date.now() - 360000 }, { message: 'tampered' }]) {
    assert.equal((await worker.fetch(request(records, options), env)).status, 403)
  }
  assert.equal((await worker.fetch(new Request(origin + endpoint, { method: 'PUT' }), env)).status, 403)
  assert.equal((await worker.fetch(request([]), env)).status, 422)
  assert.equal((await worker.fetch(request([{ number: 12, title: 'Legacy PR', summary: 'Old', merged: '2026-12-15T14:00:00Z', category: 'Features' }]), env)).status, 422)
  assert.equal(writes.length, 0)
  assert.equal((await worker.fetch(request(records), env)).status, 200)
  assert.equal((await worker.fetch(request(records), env)).status, 204)
  assert.deepEqual(writes, [[feedKey, JSON.stringify(records)]])
})

test('keeps the static homepage if storage is missing or corrupt and passes other assets through', async () => {
  const ASSETS = { fetch: async () => new Response('built-in site') }
  for (const get of [async () => null, async () => [null], async () => { throw Error('offline') }]) {
    const res = await worker.fetch(new Request(origin), { ASSETS, CHANGELOG: { get } })
    assert.equal(await res.text(), 'built-in site')
  }
  assert.equal(await (await worker.fetch(new Request(origin + '/site.css'), { ASSETS })).text(), 'built-in site')
  assert.equal(await (await worker.fetch(new Request(origin + '/docs'), { ASSETS })).text(), 'built-in site')
  assert.equal(await (await worker.fetch(new Request(origin + '/docs/getting-started'), { ASSETS })).text(), 'built-in site')
})

// Public response from /updates/manifest.json, kept as a verification fixture.
const signed = {
  payload: '{"version":"0.3.35","engineVersion":"0.3.35","minimumMacOS":"13.0","bytes":90464920,"sha256":"e96fd7dac40c1d1c8542298ec1a0748dbd409eb72c0c7e6ca4851d9cca2b37ec","cdhash":"e537dd329535963351b75780b9725055f8243613","dmgSha256":"8c082595deffbb9ff25540ed27b4cff2ad41c5a1dabfdc9dd1c5730b9ea17504"}',
  signature: '4369404ee84e1ed3735b738874a8003d19b237d161384f233efe46d5b81691b1f0f1873319cabf1aa0ecf08f1271a5d2358592a886b1268bafe9697782002a05',
}

test('reads the signed Mac update feed independently of the changelog', async () => {
  const installer = { fetch: async (url, options) => {
    assert.equal(url, 'https://cielon-install.harrison-b86.workers.dev/updates/manifest.json')
    assert.equal(options.redirect, 'manual')
    assert.equal(options.headers, undefined)
    return Response.json(signed)
  } }
  assert.equal(await teamVersion(installer), '0.3.35')
  const res = await worker.fetch(new Request(origin + '/?test', { method: 'HEAD', headers: { Cookie: 'private' } }),
    { ASSETS: { fetch: () => new Response(null, { headers: { ETag: 'static' } }) },
      CHANGELOG: { get: async () => null }, TEAM_INSTALLER: installer })
  assert.equal(res.headers.get('ETag'), null)
  assert.match(res.headers.get('Cache-Control'), /must-revalidate/)
})

test('omits the team version on a changed signature, altered version, or installer outage', async () => {
  for (const fetch of [
    () => Response.json({ ...signed, signature: '0'.repeat(128) }),
    () => Response.json({ ...signed, payload: signed.payload.replaceAll('0.3.35', '9.9.9') }),
    () => Response.json(signed, { status: 302 }),
    () => new Response('unavailable', { status: 503 }),
    () => new Response('not JSON'),
    () => { throw Error('offline') },
  ]) assert.equal(await teamVersion({ fetch }), null)
})

test('verifies signed Community release envelopes and picks the newer verified version', async () => {
  const { envelope: v1, pubHex, privateKey } = makeSignedCommunity({ version: '0.1.0', notarized: false })
  const payload2 = JSON.stringify({
    edition: 'community-macos-arm64',
    version: '0.2.0',
    engineVersion: '0.2.0',
    minimumMacOS: '13.0',
    bytes: 91464920,
    sha256: 'd4'.repeat(32),
    cdhash: 'e5'.repeat(20),
    dmgBytes: 89123456,
    dmgSha256: 'f6'.repeat(32),
    notarized: true,
  })
  const v2 = { payload: payload2, signature: sign(null, Buffer.from(payload2), privateKey).toString('hex') }

  const verified = await verifyCommunityRelease(v1, pubHex)
  assert.equal(verified.version, '0.1.0')
  assert.equal(verified.notarized, false)
  assert.equal(verified.dmgUrl, 'https://github.com/hstephan23/Cielon/releases/download/community-v0.1.0/cielon-community-0.1.0-macos-arm64.dmg')
  assert.equal(await verifyCommunityRelease(v1), null) // Wrong public key
  assert.equal(await verifyCommunityRelease({ ...v1, signature: '0'.repeat(128) }, pubHex), null)
  assert.equal(await verifyCommunityRelease({ ...v1, payload: v1.payload.replace('0.1.0', '9.9.9') }, pubHex), null)
  assert.equal(compareVersions('0.2.0', '0.1.0') > 0, true)

  const resolved = await resolveCommunityRelease(v2, v1, pubHex)
  assert.equal(resolved.version, '0.2.0')
  const neverDowngrades = await resolveCommunityRelease(v1, v2, pubHex)
  assert.equal(neverDowngrades.version, '0.2.0')
})

function makeSignedCommunityWindows(overrides = {}) {
  const { privateKey, publicKey } = generateKeyPairSync('ed25519')
  const pubHex = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex')
  const version = overrides.version || '0.1.23'
  const payload = JSON.stringify({
    edition: 'community-windows-x86_64',
    version,
    engineVersion: version,
    minimumWindows: '10.0',
    bytes: 87966202,
    sha256: '11'.repeat(32),
    setupBytes: 59012711,
    setupSha256: '22'.repeat(32),
    exeSha256: '33'.repeat(32),
    manifestSha256: '44'.repeat(32),
    signed: false,
    ...overrides,
  })
  const signature = sign(null, Buffer.from(payload), privateKey).toString('hex')
  return { envelope: { payload, signature }, pubHex, privateKey }
}

test('verifies signed Community Windows release envelopes and picks the newer verified version', async () => {
  const { envelope: v1, pubHex, privateKey } = makeSignedCommunityWindows({ version: '0.1.23', signed: false })
  const payload2 = JSON.stringify({
    edition: 'community-windows-x86_64',
    version: '0.1.24',
    engineVersion: '0.1.24',
    minimumWindows: '10.0',
    bytes: 88000000,
    sha256: '55'.repeat(32),
    setupBytes: 60000000,
    setupSha256: '66'.repeat(32),
    exeSha256: '77'.repeat(32),
    manifestSha256: '88'.repeat(32),
    signed: true,
  })
  const v2 = { payload: payload2, signature: sign(null, Buffer.from(payload2), privateKey).toString('hex') }

  const verified = await verifyCommunityWindowsRelease(v1, pubHex)
  assert.equal(verified.version, '0.1.23')
  assert.equal(verified.signed, false)
  assert.equal(
    verified.setupUrl,
    'https://github.com/hstephan23/Cielon/releases/download/community-v0.1.23/cielon-community-0.1.23-windows-x86_64-setup.exe',
  )
  assert.equal(
    verified.zipUrl,
    'https://github.com/hstephan23/Cielon/releases/download/community-v0.1.23/cielon-community-0.1.23-windows-x86_64.zip',
  )
  assert.equal(await verifyCommunityWindowsRelease(v1), null)
  assert.equal(await verifyCommunityWindowsRelease({ ...v1, signature: '0'.repeat(128) }, pubHex), null)
  assert.equal(await verifyCommunityWindowsRelease({ ...v1, payload: v1.payload.replace('0.1.23', '9.9.9') }, pubHex), null)

  const any = await verifyAnyCommunityRelease(v1, pubHex)
  assert.equal(any.platform, 'windows')
  assert.equal(any.keyName, communityWindowsKeyName)

  const resolved = await resolveCommunityWindowsRelease(v2, v1, pubHex)
  assert.equal(resolved.version, '0.1.24')
  const neverDowngrades = await resolveCommunityWindowsRelease(v1, v2, pubHex)
  assert.equal(neverDowngrades.version, '0.1.24')
})

test('renders macOS and Windows Community installers and pins both exact SHA-256s in the current UI format', async () => {
  const { envelope, pubHex } = makeSignedCommunity({ version: '0.1.23', notarized: false })
  const release = await verifyCommunityRelease(envelope, pubHex)
  const script = renderCommunityInstaller(release)
  assert.match(script, /BUNDLE_ID = 'dev\.cielon\.community'/)
  assert.match(script, /VERSION = '0\.1\.23'/)
  assert.match(script, new RegExp(`SHA = '${release.dmgSha256}'`))
  assert.match(script, new RegExp(`CDHASH = '${release.cdhash}'`))
  assert.match(script, /NOTARIZED = false/)
  const expectedSha = createHash('sha256').update(script).digest('hex')

  const { envelope: winEnv, pubHex: winPubHex } = makeSignedCommunityWindows({ version: '0.1.23', signed: false })
  const winRelease = await verifyCommunityWindowsRelease(winEnv, winPubHex)
  const winScript = renderCommunityWindowsInstaller(winRelease)
  assert.match(winScript, /\$script:Version = '0\.1\.23'/)
  assert.match(winScript, new RegExp(`\\$script:Sha = '${winRelease.setupSha256}'`))
  assert.match(winScript, /Programs\\Cielon Community/)
  assert.match(winScript, /--verify-package/)
  assert.match(winScript, /\$script:Signed = \$false/)
  assert.doesNotMatch(winScript, /__[A-Z0-9_]+__/)
  const expectedWinSha = createHash('sha256').update(winScript).digest('hex')

  const response = await renderCommunityPage(release, script, undefined, winRelease, winScript)
  assert.equal(response.status, 200)
  assert.equal(response.headers.get('cache-control'), 'no-store')
  assert.match(response.headers.get('content-security-policy'), /script-src 'nonce-/)
  const html = await response.text()
  assert.match(html, /class="os-switch"/)
  assert.match(html, /data-os="macos"/)
  assert.match(html, /data-os="windows"/)
  assert.match(html, new RegExp(expectedSha))
  assert.match(html, new RegExp(expectedWinSha))
  assert.match(html, /https:\/\/cielon\.dev\/community\/install\.rb/)
  assert.match(html, /https:\/\/cielon\.dev\/community\/install\.ps1/)
  assert.match(html, /Ad hoc signed build/)
  assert.match(html, /Unsigned preview build/)
  assert.match(html, new RegExp(release.dmgUrl.replaceAll('.', '\\.')))
  assert.match(html, new RegExp(winRelease.setupUrl.replaceAll('.', '\\.')))
  assert.match(html, new RegExp(winRelease.zipUrl.replaceAll('.', '\\.')))
})

test('routes /community, /community/, /community/install.rb, /community/install.ps1 and rejects unauthorized writes', async () => {
  const { assets } = JSON.parse(readFileSync(new URL('../wrangler.jsonc', import.meta.url), 'utf8'))
  assert.ok(assets.run_worker_first.includes('/community/install.ps1'), 'wrangler.jsonc must route /community/install.ps1 to Worker')

  const kv = new Map()
  const env = {
    CIELON_CHANGELOG_KEY: secret,
    CHANGELOG: {
      get: async (key, type) => {
        const val = kv.get(key) ?? null
        return type === 'json' && val ? JSON.parse(val) : val
      },
      put: async (key, value) => kv.set(key, value),
    },
  }

  const slash = await worker.fetch(new Request(origin + '/community/'), env)
  assert.equal(slash.status, 301)
  assert.equal(slash.headers.get('location'), origin + '/community')

  const pageRes = await worker.fetch(new Request(origin + '/community'), env)
  assert.equal(pageRes.status, 200)
  const pageHtml = await pageRes.text()
  assert.match(pageHtml, /Cielon Community/)
  assert.match(pageHtml, /data-os="windows"/)

  // /community/install.ps1 serves the bundled Windows release (200) once published, or 404 before then.
  const winRes = await worker.fetch(new Request(origin + '/community/install.ps1'), env)
  if (bundledCommunityWindowsRelease) {
    assert.equal(winRes.status, 200)
    const winBody = await winRes.text()
    assert.match(winBody, /\$script:Version = '\d+\.\d+\.\d+'/)
    assert.match(winBody, /\$script:Sha = '[a-f0-9]{64}'/)
  } else {
    assert.equal(winRes.status, 404)
  }

  const badMethod = await worker.fetch(new Request(origin + communityEndpoint, { method: 'GET' }), env)
  assert.equal(badMethod.status, 405)

  const { envelope: fakeEnv } = makeSignedCommunity({ version: '9.9.9' })
  assert.equal((await worker.fetch(request(fakeEnv, { path: communityEndpoint, key: 'wrong' }), env)).status, 403)
  // Valid HMAC but wrong Ed25519 signing key must be rejected with 422.
  assert.equal((await worker.fetch(request(fakeEnv, { path: communityEndpoint }), env)).status, 422)
  assert.equal(kv.has(communityKeyName), false)

  const { envelope: fakeWinEnv } = makeSignedCommunityWindows({ version: '9.9.9' })
  assert.equal((await worker.fetch(request(fakeWinEnv, { path: communityEndpoint }), env)).status, 422)
  assert.equal(kv.has(communityWindowsKeyName), false)
})

test('redirects /changelog/ -> /changelog and serves static fallback or live KV rewrite on /changelog', async () => {
  const { assets } = JSON.parse(readFileSync(new URL('../wrangler.jsonc', import.meta.url), 'utf8'))
  for (const route of ['/changelog', '/changelog/']) {
    assert.ok(assets.run_worker_first.includes(route), `Static assets would bypass the Worker on ${route}`)
  }
  const staticHtml = '<section id="changelog"><ol><li>static</li></ol></section>'
  const fetched = []
  const ASSETS = {
    fetch: async (req) => {
      fetched.push(new URL(req.url).pathname)
      return new Response(staticHtml, { headers: { ETag: '"static-cl"', 'Content-Type': 'text/html' } })
    },
  }

  // 301 trailing-slash redirect
  const slash = await worker.fetch(new Request(origin + '/changelog/'), { ASSETS })
  assert.equal(slash.status, 301)
  assert.equal(slash.headers.get('location'), origin + '/changelog')

  // Static fallback when KV is missing, invalid, or throws
  for (const get of [async () => null, async () => [null], async () => { throw Error('kv down') }]) {
    const res = await worker.fetch(new Request(origin + '/changelog'), { ASSETS, CHANGELOG: { get } })
    assert.equal(res.status, 200)
    assert.equal(await res.text(), staticHtml)
    assert.equal(res.headers.get('ETag'), '"static-cl"')
  }
  assert.deepEqual(fetched, ['/changelog', '/changelog', '/changelog'])

  // Live KV rewrite via HTMLRewriter + Cache-Control revalidation header
  const originalRewriter = globalThis.HTMLRewriter
  try {
    globalThis.HTMLRewriter = class MockHTMLRewriter {
      constructor() { this.handlers = [] }
      on(selector, handler) { this.handlers.push([selector, handler]); return this }
      async transform(response) {
        let html = await response.text()
        for (const [selector, handler] of this.handlers) {
          if (selector === '#changelog ol') {
            let replacement = null
            handler.element({ setInnerContent(content) { replacement = content } })
            if (replacement !== null) html = html.replace(/<ol>[\s\S]*?<\/ol>/, `<ol>${replacement}</ol>`)
          }
        }
        return new Response(html, { status: response.status, headers: response.headers })
      }
    }

    const res = await worker.fetch(new Request(origin + '/changelog'), {
      ASSETS,
      CHANGELOG: { get: async (key) => (key === feedKey ? records : null) },
    })
    assert.equal(res.status, 200)
    assert.equal(res.headers.get('ETag'), null)
    assert.equal(res.headers.get('Cache-Control'), 'public, max-age=0, must-revalidate, no-transform')
    const body = await res.text()
    assert.match(body, /Cielon v0\.1\.14/)
    assert.match(body, /Choose a theme in Settings\./)
    assert.match(body, /Configure Navigator Auto Crew and Mission Board\./)
    assert.match(body, /https:\/\/github\.com\/hstephan23\/Cielon\/releases\/tag\/community-v0\.1\.14/)
  } finally {
    if (originalRewriter === undefined) delete globalThis.HTMLRewriter
    else globalThis.HTMLRewriter = originalRewriter
  }
})
