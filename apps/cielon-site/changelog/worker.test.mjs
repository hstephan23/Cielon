import { createHmac } from 'node:crypto'
import assert from 'node:assert/strict'
import test from 'node:test'
import worker from '../worker.mjs'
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
