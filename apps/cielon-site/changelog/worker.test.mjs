import { createHmac } from 'node:crypto'
import assert from 'node:assert/strict'
import test from 'node:test'
import worker, { teamVersion } from '../worker.mjs'
import { endpoint, feedKey } from './entries.mjs'

const records = [{ number: 12, title: 'New chat themes', summary: 'Choose a theme in Settings.',
  merged: '2026-12-15T14:00:00Z', category: 'Features' }]
const origin = 'https://cielon.dev'
const secret = 'test-only'

function request(data, { key = secret, time = Date.now(), message } = {}) {
  const body = JSON.stringify(data)
  const signature = createHmac('sha256', key).update(time + '.' + (message || body)).digest('hex')
  return new Request(origin + endpoint, { method: 'PUT', body, headers: {
    'Content-Length': String(Buffer.byteLength(body)), 'X-Cielon-Timestamp': String(time),
    'X-Cielon-Signature': signature,
  } })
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
