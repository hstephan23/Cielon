import { endpoint, feedKey, render, valid } from './changelog/entries.mjs'
import { bundledCommunityRelease } from './community/bundled-release.mjs'
import { renderCommunityInstaller } from './community/install.mjs'
import { renderCommunityPage } from './community/page.mjs'
import {
  communityEndpoint,
  communityKeyName,
  compareVersions,
  resolveCommunityRelease,
  verifyCommunityRelease,
} from './community/release.mjs'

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

export async function currentCommunityRelease(env, fallback = bundledCommunityRelease) {
  const kvEnvelope = env?.CHANGELOG
    ? await env.CHANGELOG.get(communityKeyName, 'json').catch(() => null)
    : null
  return resolveCommunityRelease(kvEnvelope, fallback)
}

async function readAuthenticatedWrite(request, env, maxBytes) {
  if (request.method !== 'PUT') return { error: new Response(null, { status: 405, headers: { Allow: 'PUT' } }) }
  const timestamp = request.headers.get('X-Cielon-Timestamp') || ''
  const signature = request.headers.get('X-Cielon-Signature') || ''
  const reject = () => ({ error: new Response(null, { status: 403 }) })
  if (!env.CIELON_CHANGELOG_KEY || !/^\d{13}$/.test(timestamp) ||
    Math.abs(Date.now() - Number(timestamp)) > 300000 || !/^[a-f0-9]{64}$/.test(signature)) return reject()
  const size = Number(request.headers.get('Content-Length'))
  if (!size || size > maxBytes) return { error: new Response(null, { status: 413 }) }
  const body = await request.text()
  if (encode(body).byteLength > maxBytes) return { error: new Response(null, { status: 413 }) }
  const key = await crypto.subtle.importKey('raw', encode(env.CIELON_CHANGELOG_KEY),
    { name: 'HMAC', hash: 'SHA-256' }, false, ['verify'])
  const bytes = hexBytes(signature)
  if (!await crypto.subtle.verify('HMAC', key, bytes, encode(timestamp + '.' + body))) return reject()
  return { body }
}

async function publish(request, env) {
  const auth = await readAuthenticatedWrite(request, env, 16384)
  if (auth.error) return auth.error
  const { body } = auth
  let entries
  try { entries = JSON.parse(body) } catch { return new Response(null, { status: 400 }) }
  if (!valid(entries)) return new Response(null, { status: 422 })
  const previous = await env.CHANGELOG.get(feedKey)
  if (previous === body) return new Response(null, { status: 204 })
  await env.CHANGELOG.put(feedKey, body)
  return new Response(null, { status: 200 })
}

async function publishCommunityRelease(request, env) {
  const auth = await readAuthenticatedWrite(request, env, 8192)
  if (auth.error) return auth.error
  const { body } = auth
  let envelope
  try { envelope = JSON.parse(body) } catch { return new Response(null, { status: 400 }) }
  const release = await verifyCommunityRelease(envelope)
  if (!release) return new Response(null, { status: 422 })
  const previousRaw = await env.CHANGELOG.get(communityKeyName)
  if (previousRaw === body) return new Response(null, { status: 204 })
  let previousEnvelope = null
  if (previousRaw) {
    try { previousEnvelope = JSON.parse(previousRaw) } catch {}
  }
  const current = await resolveCommunityRelease(previousEnvelope, bundledCommunityRelease)
  if (current && compareVersions(release.version, current.version) < 0) {
    return new Response(null, { status: 409 })
  }
  await env.CHANGELOG.put(communityKeyName, body)
  return new Response(null, { status: 200 })
}

async function serveCommunity(request, env, path) {
  if (!['GET', 'HEAD'].includes(request.method)) {
    return new Response(null, { status: 405, headers: { Allow: 'GET, HEAD' } })
  }
  if (path === '/community/') {
    return Response.redirect(new URL('/community', request.url), 301)
  }
  const release = await currentCommunityRelease(env)
  if (path === '/community/install.rb') {
    if (!release) {
      return new Response('No Community release is published yet.\n', {
        status: 404,
        headers: {
          'content-type': 'text/plain; charset=utf-8',
          'cache-control': 'no-store',
          'x-content-type-options': 'nosniff',
        },
      })
    }
    const installer = renderCommunityInstaller(release)
    return new Response(request.method === 'HEAD' ? null : installer, {
      status: 200,
      headers: {
        'content-type': 'text/plain; charset=utf-8',
        'cache-control': 'no-store',
        'referrer-policy': 'no-referrer',
        'x-content-type-options': 'nosniff',
      },
    })
  }
  const installer = release ? renderCommunityInstaller(release) : ''
  const response = await renderCommunityPage(release, installer)
  if (request.method === 'HEAD') {
    return new Response(null, { status: response.status, headers: response.headers })
  }
  return response
}

function cleanAssetHeaders(request) {
  const headers = new Headers(request.headers)
  for (const name of ['if-none-match', 'if-modified-since', 'range', 'if-range']) headers.delete(name)
  return headers
}

async function serveChangelog(request, env) {
  if (!['GET', 'HEAD'].includes(request.method)) {
    return new Response(null, { status: 405, headers: { Allow: 'GET, HEAD' } })
  }
  const headers = cleanAssetHeaders(request)
  const assetReq = new Request(new URL('/changelog/index.html', request.url), {
    method: request.method,
    headers,
  })
  const [page, entries] = await Promise.all([
    env.ASSETS.fetch(assetReq),
    env.CHANGELOG?.get(feedKey, 'json').catch(() => null) ?? null,
  ])
  if (!page.ok || !valid(entries)) return page
  const response = new Response(page.body, page)
  for (const name of ['etag', 'last-modified', 'content-length']) response.headers.delete(name)
  response.headers.set('Cache-Control', 'public, max-age=0, must-revalidate, no-transform')
  if (request.method === 'HEAD' || typeof HTMLRewriter !== 'function') return response
  const rewrite = new HTMLRewriter()
  rewrite.on('#changelog ol', {
    element(list) { list.setInnerContent('\n' + render(entries) + '\n      ', { html: true }) },
  })
  return rewrite.transform(response)
}

export default {
  async fetch(request, env) {
    const path = new URL(request.url).pathname
    if (path === endpoint) return publish(request, env)
    if (path === communityEndpoint) return publishCommunityRelease(request, env)
    if (path === '/community' || path === '/community/' || path === '/community/install.rb') {
      return serveCommunity(request, env, path)
    }
    if (path === '/changelog/') {
      return Response.redirect(new URL('/changelog', request.url), 301)
    }
    if (path === '/changelog') {
      return serveChangelog(request, env)
    }
    if (path !== '/' || !['GET', 'HEAD'].includes(request.method)) return env.ASSETS.fetch(request)

    // The asset's ETag only describes the static HTML.
    const headers = cleanAssetHeaders(request)
    const [page, version, community] = await Promise.all([
      env.ASSETS.fetch(new Request(request, { headers })),
      teamVersion(env.TEAM_INSTALLER),
      currentCommunityRelease(env),
    ])
    if (!page.ok || (!version && !community)) return page
    const response = new Response(page.body, page)
    for (const name of ['etag', 'last-modified', 'content-length']) response.headers.delete(name)
    response.headers.set('Cache-Control', 'public, max-age=0, must-revalidate, no-transform')
    if (request.method === 'HEAD' || typeof HTMLRewriter !== 'function') return response
    const rewrite = new HTMLRewriter()
    if (version) rewrite.on('[data-team-version]', {
      element(span) { span.setInnerContent(' v' + version) },
    })
    if (community) rewrite.on('[data-community-version]', {
      element(span) { span.setInnerContent(' v' + community.version) },
    })
    return rewrite.transform(response)
  },
}
