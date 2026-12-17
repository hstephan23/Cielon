import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { linkDownload } from './link-site.mjs'

const page = readFileSync(new URL('../apps/cielon-site/index.html', import.meta.url), 'utf8')
const version = readFileSync(new URL('./VERSION', import.meta.url), 'utf8').trim()
const tag = 'community-v' + version
const name = `cielon-community-${version}-macos-arm64.dmg`
const url = `https://github.com/hstephan23/Cielon/releases/download/${tag}/${name}`
const hash = 'ab'.repeat(32)
const asset = { name, state: 'uploaded', digest: 'sha256:' + hash, browser_download_url: url }
const release = { tag_name: tag, draft: false, assets: [asset] }

test('Only a matching public installer can enable the download', () => {
  for (const change of [{ draft: true }, { tag_name: 'v1' }, { assets: [] },
    { assets: [{ ...asset, browser_download_url: 'https://example.net' }] }]) {
    assert.throws(() => linkDownload(page, { ...release, ...change }, hash))
  }
  assert.throws(() => linkDownload(page, release, 'ff'.repeat(32)))
  const preview = linkDownload(page, { ...release, prerelease: true }, hash)
  assert.match(preview, /Download Mac preview/)
  const html = linkDownload(preview, release, hash)
  assert.equal(html.split(url).length, 2)
  assert.match(html, /Download for Mac/)
  assert.match(html, /TCD team installer/)
  assert.equal(linkDownload(html, release, hash), html)
})
