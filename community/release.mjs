// Build, verify, sign, test, and publish Cielon Community releases (macOS arm64 & Windows x64).
// Supports multi-platform CI (`plan`, `prepare-macos`, `verify-bundle`, `publish-bundle`)
// as well as local single-machine Mac builds (`prepare`, `publish`).
// Keep the private Ed25519 signing key out of source control and off Cloudflare.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash, createHmac, createPrivateKey, createPublicKey } from 'node:crypto'
import { appendFileSync, copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { verifySignedEnvelope, verifySignedWindowsEnvelope } from './link-site.mjs'

const root = fileURLToPath(new URL('../', import.meta.url))
const out = join(root, 'target/package-community')
const repo = 'hstephan23/Cielon'
const siteOrigin = (process.env.CIELON_SITE_ORIGIN || 'https://cielon.dev').replace(/\/+$/, '')

const mode = process.argv[2] || 'prepare'
assert(
  ['plan', 'prepare', 'publish', 'prepare-macos', 'verify-bundle', 'publish-bundle'].includes(mode),
  'Usage: node community/release.mjs <plan|prepare|publish|prepare-macos|verify-bundle|publish-bundle>',
)

const run = (file, args, options = {}) =>
  execFileSync(file, args, { cwd: root, stdio: 'inherit', ...options })

const sha256File = (path) => createHash('sha256').update(readFileSync(path)).digest('hex')

const compareVersions = (a, b) => {
  const pa = a.split('.').map(Number)
  const pb = b.split('.').map(Number)
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i]
  }
  return 0
}

const pinnedPubkey = readFileSync(join(root, 'crates/update/src/community.pub'), 'utf8').trim()

async function fetchLiveVersion(manifestFile) {
  try {
    const res = await fetch(`https://github.com/${repo}/releases/latest/download/${manifestFile}`, {
      signal: AbortSignal.timeout(15000),
    })
    if (res.status === 200) {
      const env = JSON.parse(await res.text())
      const parsed = JSON.parse(env.payload)
      if (typeof parsed?.version === 'string' && /^\d+\.\d+\.\d+$/.test(parsed.version)) {
        return { version: parsed.version, data: parsed }
      }
    }
  } catch {
    // No published stable release yet or offline during local prepare.
  }
  return null
}

async function resolveTargetVersion() {
  const [liveMac, liveWin] = await Promise.all([
    fetchLiveVersion('cielon-community-macos-arm64.json'),
    fetchLiveVersion('cielon-community-windows-x86_64.json'),
  ])
  if (liveMac) console.log(`Live macOS Community release on GitHub: ${liveMac.version}`)
  if (liveWin) console.log(`Live Windows Community release on GitHub: ${liveWin.version}`)
  const liveMax = liveMac && liveWin
    ? (compareVersions(liveMac.version, liveWin.version) >= 0 ? liveMac.version : liveWin.version)
    : (liveMac?.version || liveWin?.version || null)

  const fileVersion = readFileSync(join(root, 'community/VERSION'), 'utf8').trim()
  const requested = (process.env.CIELON_COMMUNITY_VERSION || '').trim().replace(/^community-v|^v/, '')
  let version = requested
  if (!version) {
    if (process.env.CIELON_AUTO_BUMP === '1' && liveMax) {
      const [major, minor, patch] = liveMax.split('.')
      version = `${major}.${minor}.${Number(patch) + 1}`
    } else {
      version = fileVersion
    }
  }
  assert.match(version, /^\d+\.\d+\.\d+$/, `Invalid stable Community version: '${version}'`)
  const prerelease = process.env.CIELON_COMMUNITY_PRERELEASE === '1'
  if (liveMax && !prerelease) {
    assert(
      compareVersions(version, liveMax) > 0,
      `Community version ${version} must exceed the currently live version ${liveMax}`,
    )
  }
  return {
    version,
    tag: `community-v${version}`,
    prerelease,
    liveMacVersion: liveMac?.version || '',
    liveWinVersion: liveWin?.version || '',
    liveWinZipSha: liveWin?.data?.sha256 || '',
  }
}

if (mode === 'plan') {
  const plan = await resolveTargetVersion()
  console.log(`Planned Community release: ${plan.tag}`)
  if (process.env.GITHUB_OUTPUT) {
    appendFileSync(
      process.env.GITHUB_OUTPUT,
      [
        `version=${plan.version}`,
        `tag=${plan.tag}`,
        `live_mac_version=${plan.liveMacVersion}`,
        `live_win_version=${plan.liveWinVersion}`,
        `live_win_zip_sha=${plan.liveWinZipSha}`,
        '',
      ].join('\n'),
    )
  }
  process.exit(0)
}

function loadSigningKey() {
  const keyFile = resolve(
    process.env.CIELON_COMMUNITY_KEY_FILE || join(homedir(), '.config/cielon-community/release-ed25519.pem'),
  )
  assert(existsSync(keyFile), `Missing Community Ed25519 private key at ${keyFile}`)
  if (process.platform !== 'win32') {
    assert.equal(statSync(keyFile).mode & 0o077, 0, 'Community key permissions must be owner-only (0600)')
  }
  const privateKey = createPrivateKey(readFileSync(keyFile, 'utf8'))
  const publicKey = createPublicKey(privateKey)
  const pubkeyHex = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex')
  assert.equal(pubkeyHex, pinnedPubkey, 'Community private key does not match crates/update/src/community.pub')
  return keyFile
}

async function publishToSite(body) {
  const secret = (process.env.CIELON_CHANGELOG_KEY || '').trim()
  if (!secret) {
    console.log('CIELON_CHANGELOG_KEY not set; skipping live cielon.dev KV update.')
    return false
  }
  const timestamp = String(Date.now())
  const signature = createHmac('sha256', secret).update(`${timestamp}.${body}`).digest('hex')
  const response = await fetch(`${siteOrigin}/api/community-release`, {
    method: 'PUT',
    body,
    headers: {
      'Content-Type': 'application/json',
      'Content-Length': String(Buffer.byteLength(body)),
      'X-Cielon-Timestamp': timestamp,
      'X-Cielon-Signature': signature,
    },
    signal: AbortSignal.timeout(20000),
  })
  if (![200, 204].includes(response.status)) {
    throw new Error(`Site update failed (HTTP ${response.status})`)
  }
  console.log(`Updated ${siteOrigin}/api/community-release (HTTP ${response.status})`)
  return true
}

async function verifyLiveSite(version, dmgSha256, macData, winData = null) {
  let consecutive = 0
  for (let attempt = 0; attempt < 20; attempt++) {
    try {
      const scriptRes = await fetch(`${siteOrigin}/community/install.rb`, {
        redirect: 'error',
        signal: AbortSignal.timeout(15000),
      })
      assert.equal(scriptRes.status, 200)
      const script = await scriptRes.text()
      assert(script.includes(`VERSION = '${version}'`), 'install.rb version mismatch')
      assert(script.includes(`SHA = '${dmgSha256}'`), 'install.rb SHA mismatch')
      assert(script.includes(`CDHASH = '${macData.cdhash}'`), 'install.rb CDHash mismatch')
      const scriptSha = createHash('sha256').update(script).digest('hex')

      let winScriptSha = null
      if (winData) {
        const winRes = await fetch(`${siteOrigin}/community/install.ps1`, {
          redirect: 'error',
          signal: AbortSignal.timeout(15000),
        })
        assert.equal(winRes.status, 200)
        const winScript = await winRes.text()
        assert(winScript.includes(`$script:Version = '${version}'`), 'install.ps1 version mismatch')
        assert(winScript.includes(`$script:Sha = '${winData.setupSha256}'`), 'install.ps1 SHA mismatch')
        winScriptSha = createHash('sha256').update(winScript).digest('hex')
      }

      const pageRes = await fetch(`${siteOrigin}/community`, {
        redirect: 'error',
        signal: AbortSignal.timeout(15000),
      })
      assert.equal(pageRes.status, 200)
      const html = await pageRes.text()
      assert(html.includes(scriptSha), '/community page does not pin the live install.rb SHA-256')
      if (winScriptSha) {
        assert(html.includes(winScriptSha), '/community page does not pin the live install.ps1 SHA-256')
      }
      assert(html.includes(`v${version}`), '/community page missing live version')
      if (++consecutive === 2) {
        console.log(
          `Verified live ${siteOrigin}/community, /community/install.rb${winData ? ', and /community/install.ps1' : ''} for ${version}`,
        )
        return
      }
    } catch (error) {
      consecutive = 0
      if (attempt === 19) throw error
    }
    await new Promise((done) => setTimeout(done, 2000))
  }
}

if (mode === 'verify-bundle' || mode === 'publish-bundle') {
  const macManifestPath = join(out, 'cielon-community-macos-arm64.json')
  const winManifestPath = join(out, 'cielon-community-windows-x86_64.json')
  assert(existsSync(macManifestPath), `Missing macOS manifest: ${macManifestPath}`)
  assert(existsSync(winManifestPath), `Missing Windows manifest: ${winManifestPath}`)

  const macManifestRaw = readFileSync(macManifestPath, 'utf8')
  const winManifestRaw = readFileSync(winManifestPath, 'utf8')
  const macPayload = JSON.parse(JSON.parse(macManifestRaw).payload)
  const winPayload = JSON.parse(JSON.parse(winManifestRaw).payload)
  assert.equal(
    macPayload.version,
    winPayload.version,
    `macOS (${macPayload.version}) and Windows (${winPayload.version}) versions must match`,
  )
  const version = macPayload.version
  const tag = `community-v${version}`
  const prerelease = process.env.CIELON_COMMUNITY_PRERELEASE === '1'

  const macStem = `cielon-community-${version}-macos-arm64`
  const dmg = join(out, `${macStem}.dmg`)
  const archive = join(out, `${macStem}-app.tar.gz`)
  const winSetup = join(out, `cielon-community-${version}-windows-x86_64-setup.exe`)
  const winZip = join(out, `cielon-community-${version}-windows-x86_64.zip`)
  for (const file of [dmg, archive, winSetup, winZip]) {
    assert(existsSync(file), `Missing release asset: ${file}`)
  }

  const dmgSha256 = sha256File(dmg)
  const archiveSha256 = sha256File(archive)
  const winSetupSha256 = sha256File(winSetup)
  const winZipSha256 = sha256File(winZip)

  const { data: macData } = verifySignedEnvelope(macManifestRaw, version, dmgSha256, pinnedPubkey)
  assert.equal(archiveSha256, macData.sha256, 'macOS archive SHA-256 mismatch')
  assert.equal(statSync(archive).size, macData.bytes, 'macOS archive byte length mismatch')
  assert.equal(statSync(dmg).size, macData.dmgBytes, 'macOS DMG byte length mismatch')

  const { data: winData } = verifySignedWindowsEnvelope(
    winManifestRaw,
    version,
    winSetupSha256,
    winZipSha256,
    pinnedPubkey,
  )
  assert.equal(statSync(winZip).size, winData.bytes, 'Windows ZIP byte length mismatch')
  assert.equal(statSync(winSetup).size, winData.setupBytes, 'Windows setup byte length mismatch')

  const sumsPath = join(out, 'SHA256SUMS')
  const sumsLines = [
    `${dmgSha256}  ${macStem}.dmg`,
    `${archiveSha256}  ${macStem}-app.tar.gz`,
    `${winSetupSha256}  cielon-community-${version}-windows-x86_64-setup.exe`,
    `${winZipSha256}  cielon-community-${version}-windows-x86_64.zip`,
  ]
  writeFileSync(sumsPath, sumsLines.join('\n') + '\n')

  run(process.execPath, ['--test', join(root, 'community/link-site.test.mjs')])
  run(process.execPath, ['--test', join(root, 'apps/cielon-site/changelog/worker.test.mjs')])

  if (mode === 'publish-bundle') {
    const macSigningNote = macData.notarized
      ? 'macOS build is signed with Developer ID Application and notarized by Apple.'
      : `macOS build is ad hoc signed. Install cleanly without browser quarantine via ${siteOrigin}/community.`
    const winSigningNote = winData.signed
      ? 'Windows build is Authenticode-signed.'
      : `Windows x64 build is an unsigned preview build. Install via the SHA-256 pinned PowerShell installer at ${siteOrigin}/community.`
    const notes = [
      `Cielon Community ${version} for Apple Silicon Macs (macOS ${macData.minimumMacOS}+) and Windows x64 (Windows ${winData.minimumWindows}+).`,
      '',
      macSigningNote,
      winSigningNote,
      '',
      `- **Install page:** ${siteOrigin}/community`,
      `- **macOS DMG SHA-256:** \`${dmgSha256}\``,
      `- **macOS Archive SHA-256:** \`${macData.sha256}\``,
      `- **macOS CDHash:** \`${macData.cdhash}\``,
      `- **Windows Setup SHA-256:** \`${winSetupSha256}\``,
      `- **Windows ZIP SHA-256:** \`${winZipSha256}\``,
    ].join('\n')

    const ghArgs = [
      'release', 'create', tag,
      dmg, archive, macManifestPath,
      winSetup, winZip, winManifestPath,
      sumsPath,
      '--repo', repo,
      '--title', `Cielon Community ${version}`,
      '--notes', notes,
    ]
    if (prerelease) ghArgs.push('--prerelease')
    if ((process.env.CIELON_RELEASE_TARGET || '').trim()) {
      ghArgs.push('--target', process.env.CIELON_RELEASE_TARGET.trim())
    }
    run('gh', ghArgs)

    if (!prerelease) {
      const updatedMac = await publishToSite(macManifestRaw)
      const updatedWin = await publishToSite(winManifestRaw)
      if (updatedMac && updatedWin) {
        await verifyLiveSite(version, dmgSha256, macData, winData)
        try {
          run(process.execPath, [join(root, 'apps/cielon-site/changelog/publish.mjs'), '--publish'], {
            env: { ...process.env, CIELON_SITE_ORIGIN: siteOrigin },
          })
        } catch (error) {
          console.warn(`Warning: automatic changelog refresh failed (${error.message}); rerun the Cielon changelog workflow to sync.`)
        }
      }
    }
  }

  if (process.env.GITHUB_STEP_SUMMARY) {
    const modeLabel = mode === 'publish-bundle' ? 'Published' : 'Dry run (not uploaded)'
    appendFileSync(
      process.env.GITHUB_STEP_SUMMARY,
      [
        `## Cielon Community \`${version}\` — ${modeLabel}`,
        '',
        `- **Install page:** ${siteOrigin}/community`,
        `- **GitHub Release:** https://github.com/${repo}/releases/tag/${tag}`,
        `- **macOS Signing:** ${macData.notarized ? 'Developer ID + Notarized' : 'Ad hoc'}`,
        `- **macOS Archive SHA-256:** \`${macData.sha256}\` (${(macData.bytes / 1048576).toFixed(1)} MiB)`,
        `- **macOS DMG SHA-256:** \`${dmgSha256}\` (${Math.round(macData.dmgBytes / 1048576)} MiB)`,
        `- **macOS CDHash:** \`${macData.cdhash}\``,
        `- **Windows Signing:** ${winData.signed ? 'Authenticode signed' : 'Unsigned preview'}`,
        `- **Windows Setup SHA-256:** \`${winSetupSha256}\` (${Math.round(winData.setupBytes / 1048576)} MiB)`,
        `- **Windows ZIP SHA-256:** \`${winZipSha256}\` (${(winData.bytes / 1048576).toFixed(1)} MiB)`,
        '',
      ].join('\n'),
    )
  }
  process.exit(0)
}

// Single-platform macOS prepare / prepare-macos / publish flow.
const keyFile = loadSigningKey()

const hasDeveloperId = Boolean((process.env.CODESIGN_IDENTITY || '').trim())
const hasNotary = Boolean(
  (process.env.NOTARY_KEY_PATH || '').trim() &&
    (process.env.NOTARY_KEY_ID || '').trim() &&
    (process.env.NOTARY_ISSUER_ID || '').trim(),
)
const forceAdhoc = process.env.CIELON_COMMUNITY_ADHOC === '1'
if (hasDeveloperId && !hasNotary && !forceAdhoc) {
  throw new Error('CODESIGN_IDENTITY is set without Apple notarization credentials (set NOTARY_* or CIELON_COMMUNITY_ADHOC=1)')
}
const adhoc = forceAdhoc || !hasDeveloperId

const { version, tag, prerelease } = await resolveTargetVersion()
console.log(`Target Community release: ${tag} (${adhoc ? 'ad hoc' : 'Developer ID + notarized'})`)

const buildEnv = {
  ...process.env,
  CIELON_COMMUNITY: '1',
  ZGX_VERSION: version,
  ZGX_DMG: '1',
  CIELON_COMMUNITY_VERSION: version,
  CIELON_COMMUNITY_KEY_FILE: keyFile,
  CIELON_COMMUNITY_ADHOC: adhoc ? '1' : '0',
}

run(join(root, 'scripts/package-zgx-macos.sh'), [], { env: buildEnv })
run('/usr/bin/shasum', ['-a', '256', '-c', 'SHA256SUMS'], { cwd: out })

const signArgs = [join(root, 'community/sign.mjs')]
if (adhoc) signArgs.push('--ad-hoc')
run(process.execPath, signArgs, { env: buildEnv })

const stem = `cielon-community-${version}-macos-arm64`
const dmg = join(out, `${stem}.dmg`)
const archive = join(out, `${stem}-app.tar.gz`)
const manifestPath = join(out, 'cielon-community-macos-arm64.json')
const sumsPath = join(out, 'SHA256SUMS')

const dmgSha256 = sha256File(dmg)
const manifestRaw = readFileSync(manifestPath, 'utf8')
const { data: releaseData } = verifySignedEnvelope(manifestRaw, version, dmgSha256, pinnedPubkey)
assert.equal(releaseData.notarized, !adhoc)

run('/usr/bin/ruby', [join(root, 'community/install_test.rb')], {
  env: {
    ...buildEnv,
    CIELON_DMG: dmg,
    CIELON_TEST_VERSION: version,
    CIELON_TEST_SHA: dmgSha256,
    CIELON_TEST_CDHASH: releaseData.cdhash,
    CIELON_TEST_NOTARIZED: releaseData.notarized ? '1' : '0',
  },
})

const receiptDir = mkdtempSync(join(tmpdir(), 'cielon-community-receipt-'))
try {
  const receiptCopy = join(receiptDir, 'receipt.json')
  copyFileSync(manifestPath, receiptCopy)
  const output = execFileSync(
    'cargo',
    [
      'test', '--locked', '-p', 'cielon-update', '--features', 'community',
      '--lib', 'community::tests::packaged_upgrade', '--', '--exact', '--ignored',
    ],
    {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'inherit'],
      env: { ...buildEnv, CIELON_TEST_RECEIPT: receiptCopy },
    },
  )
  process.stdout.write(output)
  assert.match(output, /test result: ok\. 1 passed;/, 'The Community packaged upgrade test did not run')
} finally {
  rmSync(receiptDir, { recursive: true, force: true })
}

run(process.execPath, ['--test', join(root, 'community/link-site.test.mjs')])
run(process.execPath, ['--test', join(root, 'apps/cielon-site/changelog/worker.test.mjs')])

if (mode === 'publish') {
  const signingNote = releaseData.notarized
    ? 'Signed with Developer ID Application and notarized by Apple.'
    : `Ad hoc signed preview build. Install cleanly without macOS browser quarantine via the verified installer at ${siteOrigin}/community.`
  const notes = [
    `Cielon Community ${version} for Apple Silicon Macs (macOS ${releaseData.minimumMacOS}+).`,
    '',
    signingNote,
    '',
    `- **Install page:** ${siteOrigin}/community`,
    `- **DMG SHA-256:** \`${dmgSha256}\``,
    `- **Archive SHA-256:** \`${releaseData.sha256}\``,
    `- **CDHash:** \`${releaseData.cdhash}\``,
  ].join('\n')

  const ghArgs = [
    'release', 'create', tag,
    dmg, archive, manifestPath, sumsPath,
    '--repo', repo,
    '--title', `Cielon Community ${version}`,
    '--notes', notes,
  ]
  if (prerelease) ghArgs.push('--prerelease')
  if ((process.env.CIELON_RELEASE_TARGET || '').trim()) {
    ghArgs.push('--target', process.env.CIELON_RELEASE_TARGET.trim())
  }
  run('gh', ghArgs)

  if (!prerelease) {
    const updatedSite = await publishToSite(manifestRaw)
    if (updatedSite) {
      await verifyLiveSite(version, dmgSha256, releaseData)
      try {
        run(process.execPath, [join(root, 'apps/cielon-site/changelog/publish.mjs'), '--publish'], {
          env: { ...process.env, CIELON_SITE_ORIGIN: siteOrigin },
        })
      } catch (error) {
        console.warn(`Warning: automatic changelog refresh failed (${error.message}); rerun the Cielon changelog workflow to sync.`)
      }
    }
  }
}

if (mode !== 'prepare-macos' && process.env.GITHUB_STEP_SUMMARY) {
  const modeLabel = mode === 'publish' ? 'Published' : 'Dry run (not uploaded)'
  appendFileSync(
    process.env.GITHUB_STEP_SUMMARY,
    [
      `## Cielon Community \`${version}\` — ${modeLabel}`,
      '',
      `- **Signing:** ${releaseData.notarized ? 'Developer ID + Notarized' : 'Ad hoc'}`,
      `- **Install page:** ${siteOrigin}/community`,
      `- **GitHub Release:** https://github.com/${repo}/releases/tag/${tag}`,
      `- **Archive SHA-256:** \`${releaseData.sha256}\` (${(releaseData.bytes / 1048576).toFixed(1)} MiB)`,
      `- **DMG SHA-256:** \`${dmgSha256}\` (${Math.round(releaseData.dmgBytes / 1048576)} MiB)`,
      `- **CDHash:** \`${releaseData.cdhash}\``,
      '',
    ].join('\n'),
  )
}
