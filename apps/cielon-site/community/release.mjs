// Verified Community release feed helpers for cielon.dev (macOS arm64 & Windows x64).
// All code stays self-contained inside apps/cielon-site/ so sparse checkouts work cleanly.

export const communityEndpoint = '/api/community-release'
export const communityKeyName = 'community-release:v1'
export const communityWindowsKeyName = 'community-release-windows-x86_64:v1'
export const communityRepo = 'hstephan23/Cielon'
export const communityBundleId = 'dev.cielon.community'

// Public Ed25519 verification key matching crates/update/src/community.pub.
export const communityPublicKeyHex =
  'd95c88d661cde00e3d2ea45838ba1a77acacd0eb52a2892a622eca8e9096bfa4'

const encode = (value) => new TextEncoder().encode(value)
const hexBytes = (hex) => Uint8Array.from(hex.match(/../g), (pair) => parseInt(pair, 16))
const semverPattern = /^(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})$/
const sha256Pattern = /^[a-f0-9]{64}$/
const cdhashPattern = /^[a-f0-9]{40}$/
const sigPattern = /^[a-f0-9]{128}$/
const osVersionPattern = /^\d{1,3}(\.\d{1,3}){0,2}$/

export function compareVersions(a, b) {
  const pa = a.split('.').map(Number)
  const pb = b.split('.').map(Number)
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i]
  }
  return 0
}

export function communityAssetUrls(version) {
  const tag = `community-v${version}`
  const base = `https://github.com/${communityRepo}/releases/download/${tag}`
  const dmgName = `cielon-community-${version}-macos-arm64.dmg`
  const archiveName = `cielon-community-${version}-macos-arm64-app.tar.gz`
  return {
    tag,
    releaseUrl: `https://github.com/${communityRepo}/releases/tag/${tag}`,
    dmgName,
    dmgUrl: `${base}/${dmgName}`,
    archiveName,
    archiveUrl: `${base}/${archiveName}`,
  }
}

export function communityWindowsAssetUrls(version) {
  const tag = `community-v${version}`
  const base = `https://github.com/${communityRepo}/releases/download/${tag}`
  const setupName = `cielon-community-${version}-windows-x86_64-setup.exe`
  const zipName = `cielon-community-${version}-windows-x86_64.zip`
  const manifestName = 'cielon-community-windows-x86_64.json'
  return {
    tag,
    releaseUrl: `https://github.com/${communityRepo}/releases/tag/${tag}`,
    setupName,
    setupUrl: `${base}/${setupName}`,
    zipName,
    zipUrl: `${base}/${zipName}`,
    manifestName,
    manifestUrl: `${base}/${manifestName}`,
  }
}

async function verifyEnvelopePayload(envelope, publicKeyHex = communityPublicKeyHex) {
  if (!envelope || typeof envelope !== 'object' || Array.isArray(envelope)) return null
  const { payload, signature } = envelope
  if (typeof payload !== 'string' || payload.length === 0 || payload.length > 4096) return null
  if (typeof signature !== 'string' || !sigPattern.test(signature)) return null
  try {
    const key = await crypto.subtle.importKey(
      'raw',
      hexBytes(publicKeyHex),
      'Ed25519',
      false,
      ['verify'],
    )
    const ok = await crypto.subtle.verify('Ed25519', key, hexBytes(signature), encode(payload))
    if (!ok) return null
    const data = JSON.parse(payload)
    if (!data || typeof data !== 'object' || Array.isArray(data)) return null
    return data
  } catch {
    return null
  }
}

export async function verifyCommunityRelease(envelope, publicKeyHex = communityPublicKeyHex) {
  const data = await verifyEnvelopePayload(envelope, publicKeyHex)
  if (!data) return null
  if (data.edition !== 'community-macos-arm64') return null
  if (typeof data.version !== 'string' || !semverPattern.test(data.version)) return null
  if (data.engineVersion !== data.version) return null
  if (typeof data.minimumMacOS !== 'string' || !osVersionPattern.test(data.minimumMacOS)) return null
  if (!Number.isInteger(data.bytes) || data.bytes < 1 || data.bytes > 1024 * 1024 * 1024) {
    return null
  }
  if (typeof data.sha256 !== 'string' || !sha256Pattern.test(data.sha256)) return null
  if (typeof data.cdhash !== 'string' || !cdhashPattern.test(data.cdhash)) return null
  if (
    !Number.isInteger(data.dmgBytes) ||
    data.dmgBytes < 1 ||
    data.dmgBytes > 1024 * 1024 * 1024
  ) {
    return null
  }
  if (typeof data.dmgSha256 !== 'string' || !sha256Pattern.test(data.dmgSha256)) return null
  if (typeof data.notarized !== 'boolean') return null
  const urls = communityAssetUrls(data.version)
  return {
    edition: data.edition,
    version: data.version,
    engineVersion: data.engineVersion,
    minimumMacOS: data.minimumMacOS,
    bytes: data.bytes,
    sha256: data.sha256,
    cdhash: data.cdhash,
    dmgBytes: data.dmgBytes,
    dmgSha256: data.dmgSha256,
    dmgMiB: Math.max(1, Math.round(data.dmgBytes / 1048576)),
    notarized: data.notarized,
    ...urls,
  }
}

export async function verifyCommunityWindowsRelease(
  envelope,
  publicKeyHex = communityPublicKeyHex,
) {
  const data = await verifyEnvelopePayload(envelope, publicKeyHex)
  if (!data) return null
  if (data.edition !== 'community-windows-x86_64') return null
  if (typeof data.version !== 'string' || !semverPattern.test(data.version)) return null
  if (data.engineVersion !== data.version) return null
  if (typeof data.minimumWindows !== 'string' || !osVersionPattern.test(data.minimumWindows)) {
    return null
  }
  if (!Number.isInteger(data.bytes) || data.bytes < 1 || data.bytes > 1024 * 1024 * 1024) {
    return null
  }
  if (typeof data.sha256 !== 'string' || !sha256Pattern.test(data.sha256)) return null
  if (
    !Number.isInteger(data.setupBytes) ||
    data.setupBytes < 1 ||
    data.setupBytes > 1024 * 1024 * 1024
  ) {
    return null
  }
  if (typeof data.setupSha256 !== 'string' || !sha256Pattern.test(data.setupSha256)) return null
  if (typeof data.exeSha256 !== 'string' || !sha256Pattern.test(data.exeSha256)) return null
  if (typeof data.manifestSha256 !== 'string' || !sha256Pattern.test(data.manifestSha256)) {
    return null
  }
  if (typeof data.signed !== 'boolean') return null
  const urls = communityWindowsAssetUrls(data.version)
  return {
    edition: data.edition,
    version: data.version,
    engineVersion: data.engineVersion,
    minimumWindows: data.minimumWindows,
    bytes: data.bytes,
    sha256: data.sha256,
    zipMiB: Math.max(1, Math.round(data.bytes / 1048576)),
    setupBytes: data.setupBytes,
    setupSha256: data.setupSha256,
    setupMiB: Math.max(1, Math.round(data.setupBytes / 1048576)),
    exeSha256: data.exeSha256,
    manifestSha256: data.manifestSha256,
    signed: data.signed,
    ...urls,
  }
}

export async function verifyAnyCommunityRelease(envelope, publicKeyHex = communityPublicKeyHex) {
  const mac = await verifyCommunityRelease(envelope, publicKeyHex)
  if (mac) return { platform: 'macos', keyName: communityKeyName, release: mac }
  const win = await verifyCommunityWindowsRelease(envelope, publicKeyHex)
  if (win) return { platform: 'windows', keyName: communityWindowsKeyName, release: win }
  return null
}

export async function resolveCommunityRelease(
  kvEnvelope,
  bundledEnvelope,
  publicKeyHex = communityPublicKeyHex,
) {
  const [live, fallback] = await Promise.all([
    verifyCommunityRelease(kvEnvelope, publicKeyHex),
    verifyCommunityRelease(bundledEnvelope, publicKeyHex),
  ])
  if (live && fallback) {
    return compareVersions(live.version, fallback.version) >= 0 ? live : fallback
  }
  return live || fallback || null
}

export async function resolveCommunityWindowsRelease(
  kvEnvelope,
  bundledEnvelope,
  publicKeyHex = communityPublicKeyHex,
) {
  const [live, fallback] = await Promise.all([
    verifyCommunityWindowsRelease(kvEnvelope, publicKeyHex),
    verifyCommunityWindowsRelease(bundledEnvelope, publicKeyHex),
  ])
  if (live && fallback) {
    return compareVersions(live.version, fallback.version) >= 0 ? live : fallback
  }
  return live || fallback || null
}
