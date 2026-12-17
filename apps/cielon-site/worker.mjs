import { endpoint, feedKey, render, valid } from './changelog/entries.mjs'

const encode = value => new TextEncoder().encode(value)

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
  const bytes = Uint8Array.from(signature.match(/../g), pair => parseInt(pair, 16))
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

    // The asset's ETag describes the static HTML, not the latest set of PRs.
    const headers = new Headers(request.headers)
    for (const name of ['if-none-match', 'if-modified-since', 'range', 'if-range']) headers.delete(name)
    const [page, entries] = await Promise.all([
      env.ASSETS.fetch(new Request(request, { headers })),
      env.CHANGELOG.get(feedKey, 'json').catch(() => null),
    ])
    if (!page.ok || !valid(entries)) return page
    const response = new Response(page.body, page)
    for (const name of ['etag', 'last-modified', 'content-length']) response.headers.delete(name)
    response.headers.set('Cache-Control', 'public, max-age=0, must-revalidate, no-transform')
    if (request.method === 'HEAD') return response
    return new HTMLRewriter().on('#changelog ol', {
      element(list) { list.setInnerContent('\n' + render(entries) + '\n      ', { html: true }) },
    }).transform(response)
  },
}
