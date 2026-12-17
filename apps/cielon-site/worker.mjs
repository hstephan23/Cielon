import { endpoint, feedKey, render, valid } from './changelog/entries.mjs'

const encode = value => new TextEncoder().encode(value)

// This is the public verification key shipped with the team Mac app.
const teamKey = '6bd89ec746996f8e01f61f6134e4415cd70ea6f8e66c44e2c61a9c53ccb8aafb'
const hexBytes = hex => Uint8Array.from(hex.match(/../g), pair => parseInt(pair, 16))

export async function teamVersion(installer) {
  if (!installer) return null
  try {
    // Never forward the visitor's headers, cookies or query to the installer.
    const res = await installer.fetch('https://cielon-install.harrison-b86.workers.dev/updates/manifest.json',
      { redirect: 'manual', signal: AbortSignal.timeout(1500) })
    if (res.status !== 200) return null
    const { payload, signature } = await res.json()
    if (typeof payload !== 'string' || payload.length > 4096 || !/^[a-f0-9]{128}$/.test(signature)) return null
    const key = await crypto.subtle.importKey('raw', hexBytes(teamKey), 'Ed25519', false, ['verify'])
    if (!await crypto.subtle.verify('Ed25519', key, hexBytes(signature), encode(payload))) return null
    const { version, engineVersion } = JSON.parse(payload)
    return typeof version === 'string' && /^\d{1,5}\.\d{1,5}\.\d{1,5}$/.test(version) && version === engineVersion
      ? version : null
  } catch {
    return null
  }
}

async function publish(request, env) {
  if (request.method !== 'PUT') return new Response(null, { status: 405, headers: { Allow: 'PUT' } })
  const timestamp = request.headers.get('X-Cielon-Timestamp') || ''
  const signature = request.headers.get('X-Cielon-Signature') || ''
  const reject = () => new Response(null, { status: 403 })
  if (!env.CIELON_CHANGELOG_KEY || !/^\d{13}$/.test(timestamp) ||
    Math.abs(Date.now() - Number(timestamp)) > 300000 || !/^[a-f0-9]{64}$/.test(signature)) return reject()
  const size = Number(request.headers.get('Content-Length'))
  if (!size || size > 16384) return new Response(null, { status: 413 })
  const body = await request.text()
  const key = await crypto.subtle.importKey('raw', encode(env.CIELON_CHANGELOG_KEY),
    { name: 'HMAC', hash: 'SHA-256' }, false, ['verify'])
  const bytes = hexBytes(signature)
  if (!await crypto.subtle.verify('HMAC', key, bytes, encode(timestamp + '.' + body))) return reject()
  let entries
  try { entries = JSON.parse(body) } catch { return new Response(null, { status: 400 }) }
  if (!valid(entries)) return new Response(null, { status: 422 })
  const previous = await env.CHANGELOG.get(feedKey)
  if (previous === body) return new Response(null, { status: 204 })
  await env.CHANGELOG.put(feedKey, body)
  return new Response(null, { status: 200 })
}

export default {
  async fetch(request, env) {
    const path = new URL(request.url).pathname
    if (path === endpoint) return publish(request, env)
    if (path !== '/' || !['GET', 'HEAD'].includes(request.method)) return env.ASSETS.fetch(request)

    // The asset's ETag only describes the static HTML.
    const headers = new Headers(request.headers)
    for (const name of ['if-none-match', 'if-modified-since', 'range', 'if-range']) headers.delete(name)
    const [page, entries, version] = await Promise.all([
      env.ASSETS.fetch(new Request(request, { headers })),
      env.CHANGELOG.get(feedKey, 'json').catch(() => null),
      teamVersion(env.TEAM_INSTALLER),
    ])
    const hasEntries = valid(entries)
    if (!page.ok || (!hasEntries && !version)) return page
    const response = new Response(page.body, page)
    for (const name of ['etag', 'last-modified', 'content-length']) response.headers.delete(name)
    response.headers.set('Cache-Control', 'public, max-age=0, must-revalidate, no-transform')
    if (request.method === 'HEAD') return response
    const rewrite = new HTMLRewriter()
    if (hasEntries) rewrite.on('#changelog ol', {
      element(list) { list.setInnerContent('\n' + render(entries) + '\n      ', { html: true }) },
    })
    if (version) rewrite.on('[data-team-version]', {
      element(span) { span.setInnerContent(' v' + version) },
    })
    return rewrite.transform(response)
  },
}
