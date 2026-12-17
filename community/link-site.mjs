// Replace the source-first CTA only once the notarized DMG is available on GitHub.
// This edits a static file locally. Visitors never need to contact the GitHub API.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const repo = 'hstephan23/Cielon'
const index = new URL('../apps/cielon-site/index.html', import.meta.url)
const version = readFileSync(new URL('./VERSION', import.meta.url), 'utf8').trim()
assert.match(version, /^\d+\.\d+\.\d+$/)
const tag = 'community-v' + version
const name = `cielon-community-${version}-macos-arm64.dmg`
const url = `https://github.com/${repo}/releases/download/${tag}/${name}`

export function linkDownload(html, release, sha256) {
  assert.equal(release.tag_name, tag)
  assert.equal(release.draft, false)
  const asset = release.assets.find(a => a.name === name)
  assert.equal(asset?.state, 'uploaded', 'Community disk image missing')
  assert.equal(asset.browser_download_url, url)
  assert.equal(asset.digest, 'sha256:' + sha256, 'Public DMG differs from the verified local build')
  const slot = /<!-- community-download -->[\s\S]*?<!-- \/community-download -->/
  assert.match(html, slot)
  const label = release.prerelease ? 'Download Mac preview' : 'Download for Mac'
  return html.replace(slot, `<!-- community-download -->
        <p>Cielon Community runs locally on Apple silicon Macs with macOS 13 or later. No Cielon account required.</p>
        <div class="actions">
          <a class="button primary" href="${url}">${label} <svg class="icon" aria-hidden="true"><use href="#down"/></svg></a>
          <a class="button glass" href="https://github.com/${repo}/tree/main/community"><img alt="" width="19" height="19" src="assets/marks/github.svg">Build from source</a>
        </div>
        <a class="text-link" href="https://cielon-install.harrison-b86.workers.dev/">TCD team installer <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
        <!-- /community-download -->`)
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const response = await fetch(`https://api.github.com/repos/${repo}/releases/tags/${tag}`)
  if (!response.ok) throw new Error(`Public release unavailable (HTTP ${response.status}). The site is unchanged.`)
  const dmg = fileURLToPath(new URL('../target/package-community/' + name, import.meta.url))
  execFileSync('/usr/bin/codesign', ['--verify', '--strict', dmg])
  execFileSync('/usr/bin/xcrun', ['stapler', 'validate', dmg])
  const digest = createHash('sha256').update(readFileSync(dmg)).digest('hex')
  const html = linkDownload(readFileSync(index, 'utf8'), await response.json(), digest)
  writeFileSync(index, html)
  console.log('Prepared the website locally for', tag)
}
