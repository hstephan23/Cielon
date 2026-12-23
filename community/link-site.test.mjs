import assert from 'node:assert/strict'
import { generateKeyPairSync, sign } from 'node:crypto'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import {
  linkDownload,
  renderBundledRelease,
  verifySignedEnvelope,
  verifySignedWindowsEnvelope,
} from './link-site.mjs'

const page = readFileSync(new URL('../apps/cielon-site/index.html', import.meta.url), 'utf8')
const version = readFileSync(new URL('./VERSION', import.meta.url), 'utf8').trim()
const tag = 'community-v' + version
const name = `cielon-community-${version}-macos-arm64.dmg`
const manifestName = 'cielon-community-macos-arm64.json'
const url = `https://github.com/hstephan23/Cielon/releases/download/${tag}/${name}`
const manifestUrl = `https://github.com/hstephan23/Cielon/releases/download/${tag}/${manifestName}`
const hash = 'ab'.repeat(32)
const manifestHash = 'cd'.repeat(32)
const asset = { name, state: 'uploaded', digest: 'sha256:' + hash, browser_download_url: url }
const manifestAsset = { name: manifestName, state: 'uploaded', digest: 'sha256:' + manifestHash, browser_download_url: manifestUrl }
const release = { tag_name: tag, draft: false, assets: [asset, manifestAsset] }

test('Only a matching public installer can enable the download', () => {
  for (const change of [{ draft: true }, { tag_name: 'v1' }, { assets: [] },
    { assets: [{ ...asset, browser_download_url: 'https://example.net' }] }]) {
    assert.throws(() => linkDownload(page, { ...release, ...change }, hash))
  }
  assert.throws(() => linkDownload(page, release, 'ff'.repeat(32)))
  assert.throws(() => linkDownload(page, { ...release, assets: [asset] }, hash, { manifestSha256: manifestHash }))

  // Notarized flow links directly to the DMG and offers the Mac & Windows installer page.
  const preview = linkDownload(page, { ...release, prerelease: true }, hash, { notarized: true, manifestSha256: manifestHash })
  assert.match(preview, /Download Mac preview/)
  const html = linkDownload(preview, release, hash, { notarized: true, manifestSha256: manifestHash })
  assert.equal(html.split(url).length, 2)
  assert.match(html, /Download for Mac/)
  assert.match(html, /href="\/community"/)
  assert.match(html, /Self-host Edge/)
  assert.match(html, /Private team installer/)
  assert.equal(linkDownload(html, release, hash, { notarized: true, manifestSha256: manifestHash }), html)

  // Ad hoc flow routes visitors through the verified /community install page.
  const adhocPreview = linkDownload(page, { ...release, prerelease: true }, hash, { notarized: false, manifestSha256: manifestHash })
  assert.match(adhocPreview, /Install Community preview/)
  assert.match(adhocPreview, /href="\/community"/)
  const adhocHtml = linkDownload(adhocPreview, release, hash, { notarized: false, manifestSha256: manifestHash })
  assert.match(adhocHtml, /Install Cielon Community/)
  assert.match(adhocHtml, /Self-host Edge/)
  assert.match(adhocHtml, /Private team installer/)
  assert.match(adhocHtml, /Build from source/)
  assert.equal(linkDownload(adhocHtml, release, hash, { notarized: false, manifestSha256: manifestHash }), adhocHtml)
})

test('Verifies signed macOS and Windows Community manifest envelopes before bundling', () => {
  const { privateKey, publicKey } = generateKeyPairSync('ed25519')
  const pubHex = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex')
  const macPayload = JSON.stringify({
    edition: 'community-macos-arm64',
    version,
    engineVersion: version,
    minimumMacOS: '13.0',
    bytes: 1234,
    sha256: '11'.repeat(32),
    cdhash: '22'.repeat(20),
    dmgBytes: 5678,
    dmgSha256: hash,
    notarized: false,
  })
  const macSig = sign(null, Buffer.from(macPayload), privateKey).toString('hex')
  const macEnvelope = { payload: macPayload, signature: macSig }
  const verified = verifySignedEnvelope(macEnvelope, version, hash, pubHex)
  assert.equal(verified.data.notarized, false)
  assert.throws(() => verifySignedEnvelope(macEnvelope, version, 'ff'.repeat(32), pubHex))
  assert.throws(() => verifySignedEnvelope({ payload: macPayload, signature: '0'.repeat(128) }, version, hash, pubHex))

  const winZipSha = '33'.repeat(32)
  const winSetupSha = '44'.repeat(32)
  const winPayload = JSON.stringify({
    edition: 'community-windows-x86_64',
    version,
    engineVersion: version,
    minimumWindows: '10.0',
    bytes: 88000000,
    sha256: winZipSha,
    setupBytes: 59000000,
    setupSha256: winSetupSha,
    exeSha256: '55'.repeat(32),
    manifestSha256: '66'.repeat(32),
    signed: false,
  })
  const winSig = sign(null, Buffer.from(winPayload), privateKey).toString('hex')
  const winEnvelope = { payload: winPayload, signature: winSig }
  const verifiedWin = verifySignedWindowsEnvelope(winEnvelope, version, winSetupSha, winZipSha, pubHex)
  assert.equal(verifiedWin.data.signed, false)
  assert.throws(() => verifySignedWindowsEnvelope(winEnvelope, version, 'ff'.repeat(32), winZipSha, pubHex))
  assert.throws(() => verifySignedWindowsEnvelope(winEnvelope, version, winSetupSha, 'ff'.repeat(32), pubHex))
  assert.throws(() => verifySignedWindowsEnvelope({ payload: winPayload, signature: '0'.repeat(128) }, version, winSetupSha, winZipSha, pubHex))

  const macOnlySource = renderBundledRelease(verified.envelope)
  assert.match(macOnlySource, /export const bundledCommunityRelease =/)
  assert.match(macOnlySource, /export const bundledCommunityWindowsRelease = null/)
  assert.match(macOnlySource, new RegExp(macSig))

  const bothSource = renderBundledRelease(verified.envelope, verifiedWin.envelope)
  assert.match(bothSource, /export const bundledCommunityRelease =/)
  assert.match(bothSource, /export const bundledCommunityWindowsRelease = \{/)
  assert.match(bothSource, new RegExp(winSig))
})
