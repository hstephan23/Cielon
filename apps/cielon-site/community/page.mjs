// Renders the verified Cielon Community install page (macOS & Windows x64) at cielon.dev/community.
// Pin the origin independently of the incoming Host header and pin the SHA-256 to
// the exact installer bytes served for the verified Ed25519 releases.
import { communityRepo } from './release.mjs'

const SITE_ORIGIN = 'https://cielon.dev'
const SOURCE_URL = `https://github.com/${communityRepo}/tree/main/community#build-a-local-preview`
const WINDOWS_SOURCE_URL = `https://github.com/${communityRepo}/blob/main/docs/reference/windows-development.md`
const EDGE_URL = `https://github.com/${communityRepo}/tree/main/edge`
const TEAM_INSTALLER_URL = 'https://cielon-install.harrison-b86.workers.dev/'

function escapeHtml(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
}

async function sha256Hex(text) {
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))
  return Array.from(new Uint8Array(bytes), (b) => b.toString(16).padStart(2, '0')).join('')
}

function baseHeaders(nonce) {
  return {
    'content-type': 'text/html; charset=utf-8',
    'cache-control': 'no-store',
    'content-security-policy': `default-src 'none'; img-src 'self'; font-src 'self'; script-src 'nonce-${nonce}'; style-src 'nonce-${nonce}'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`,
    'referrer-policy': 'no-referrer',
    'x-content-type-options': 'nosniff',
  }
}

export async function renderCommunityPage(
  release,
  installerScript,
  origin = SITE_ORIGIN,
  windowsRelease = null,
  windowsInstallerScript = '',
) {
  const pinnedOrigin = String(origin || SITE_ORIGIN).trim().replace(/\/+$/, '')
  const nonce = crypto.randomUUID()
  const sha = installerScript ? await sha256Hex(installerScript) : ''
  const command = release
    ? `(
  f=$(mktemp) || exit 1
  trap 'rm -f "$f"' EXIT
  curl -qfsS ${pinnedOrigin}/community/install.rb -o "$f" &&
  echo "${sha}  $f" | shasum -a 256 -c - &&
  /usr/bin/ruby "$f" --replace
)`
    : ''

  const hasWindowsRelease = Boolean(windowsRelease && windowsInstallerScript)
  const winSha = hasWindowsRelease ? await sha256Hex(windowsInstallerScript) : ''
  const winCommand = hasWindowsRelease
    ? `& {
  $ErrorActionPreference = 'Stop'
  $f = Join-Path $env:TEMP "cielon-community-install-$([guid]::NewGuid().ToString('N')).ps1"
  try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri "${pinnedOrigin}/community/install.ps1" -OutFile $f
    if ((Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant() -ne "${winSha}") { throw "Installer checksum mismatch" }
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File $f
  } finally {
    Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue
  }
}`
    : ''

  const versionLabel = release
    ? `v${escapeHtml(release.version)} · Apple Silicon · macOS ${escapeHtml(release.minimumMacOS)}+ · No account`
    : 'Apple Silicon · macOS 13+ · No account'

  const winVersionLabel = hasWindowsRelease
    ? `v${escapeHtml(windowsRelease.version)} · x64 · Windows ${escapeHtml(windowsRelease.minimumWindows)}+ · No account`
    : 'x64 · Windows 10+ · No account'

  const lead = release
    ? release.notarized
      ? 'Start locally on this Mac with no account required — and create or join accountless teams via edge.cielon.dev or your own self-hosted Edge. Download the signed disk image or install from Terminal with SHA-256 verification.'
      : 'Start locally on this Mac with no account required — and create or join accountless teams via edge.cielon.dev or your own self-hosted Edge. Paste the verified Terminal command once to install cleanly without macOS browser quarantine, then receive signed updates automatically.'
    : 'Cielon Community starts locally on Apple Silicon Macs with no account required. A pre-built release is not published yet — build directly from source on GitHub.'

  const winLead = hasWindowsRelease
    ? windowsRelease.signed
      ? 'Start locally on this PC with no account required — and create or join accountless teams via edge.cielon.dev or your own self-hosted Edge. Download the signed Windows installer or run the SHA-256 pinned PowerShell command with no Administrator prompt.'
      : 'Start locally on this PC with no account required — and create or join accountless teams via edge.cielon.dev or your own self-hosted Edge. Paste the verified PowerShell command once to install per-user without Administrator privileges, then receive Ed25519-signed updates automatically.'
    : 'Cielon Community runs natively on Windows 10/11 x64 with no account required. A pre-built Windows Community release is not published yet — package directly from source with PowerShell.'

  const heroActions = release
    ? release.notarized
      ? `<a class="button primary" href="${escapeHtml(release.dmgUrl)}">
              <svg class="icon" aria-hidden="true"><use href="#down"/></svg>
              <span>Download DMG (${release.dmgMiB} MiB)</span>
            </a>
            <button type="button" class="button glass" data-copy>
              <svg class="icon" aria-hidden="true"><use href="#copy-icon"/></svg>
              <span>Copy install command</span>
            </button>`
      : `<button type="button" class="button primary" data-copy>
              <svg class="icon" aria-hidden="true"><use href="#copy-icon"/></svg>
              <span>Copy install command</span>
            </button>
            <a class="button glass" href="/community/install.rb">
              Review installer
              <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
            </a>`
    : `<a class="button primary" href="${SOURCE_URL}">
              <span>Build from source</span>
              <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
            </a>
            <a class="button glass" href="${TEAM_INSTALLER_URL}">
              Private team installer
              <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
            </a>`

  const winHeroActions = hasWindowsRelease
    ? windowsRelease.signed
      ? `<a class="button primary" href="${escapeHtml(windowsRelease.setupUrl)}">
              <svg class="icon" aria-hidden="true"><use href="#down"/></svg>
              <span>Download Setup (${windowsRelease.setupMiB} MiB)</span>
            </a>
            <button type="button" class="button glass" data-copy>
              <svg class="icon" aria-hidden="true"><use href="#copy-icon"/></svg>
              <span>Copy install command</span>
            </button>`
      : `<button type="button" class="button primary" data-copy>
              <svg class="icon" aria-hidden="true"><use href="#copy-icon"/></svg>
              <span>Copy install command</span>
            </button>
            <a class="button glass" href="/community/install.ps1">
              Review installer
              <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
            </a>`
    : `<a class="button primary" href="${WINDOWS_SOURCE_URL}">
              <span>Build from source</span>
              <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
            </a>
            <a class="button glass" href="${TEAM_INSTALLER_URL}">
              Private team installer
              <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
            </a>`

  const subLinks = release
    ? `<div class="sub-links" data-os-panel="macos">
            <a href="${escapeHtml(release.dmgUrl)}">Direct DMG (${release.dmgMiB} MiB) <svg class="icon" aria-hidden="true"><use href="#down"/></svg></a>
            <a href="${escapeHtml(release.releaseUrl)}">GitHub Release ${escapeHtml(release.tag)} <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
            <a href="${SOURCE_URL}">Build from source <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
          </div>`
    : ''

  const winSubLinks = hasWindowsRelease
    ? `<div class="sub-links" data-os-panel="windows" hidden>
            <a href="${escapeHtml(windowsRelease.setupUrl)}">Direct Setup (${windowsRelease.setupMiB} MiB) <svg class="icon" aria-hidden="true"><use href="#down"/></svg></a>
            <a href="${escapeHtml(windowsRelease.zipUrl)}">Portable ZIP (${windowsRelease.zipMiB} MiB) <svg class="icon" aria-hidden="true"><use href="#down"/></svg></a>
            <a href="${escapeHtml(windowsRelease.releaseUrl)}">GitHub Release ${escapeHtml(windowsRelease.tag)} <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
            <a href="${WINDOWS_SOURCE_URL}">Build from source <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
          </div>`
    : ''

  const macRightPane = release
    ? `<section class="pane" data-os-panel="macos" aria-label="Terminal command">
            <div class="chrome">
              <span class="traffic" aria-hidden="true"><i></i><i></i><i></i></span>
              <b>Terminal</b>
              <span class="verified-chip"><svg class="icon" aria-hidden="true"><use href="#shield"/></svg>SHA-256 pinned</span>
            </div>
            <div class="pane-body">
              <div class="code-well">
                <pre id="command-macos" tabindex="0">${escapeHtml(command)}</pre>
              </div>
              <div class="pane-foot">
                <button type="button" class="button pane-copy" data-copy aria-live="polite">
                  <svg class="icon" aria-hidden="true"><use href="#copy-icon"/></svg>
                  <span>Copy install command</span>
                </button>
                <div class="pane-meta">
                  <span title="${sha}">sha256: ${sha.slice(0, 12)}…</span>
                  <a href="/community/install.rb">install.rb <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
                </div>
              </div>
            </div>
          </section>`
    : `<section class="pane" data-os-panel="macos" aria-label="Build from source">
            <div class="chrome">
              <span class="traffic" aria-hidden="true"><i></i><i></i><i></i></span>
              <b>Build locally</b>
              <span class="verified-chip"><svg class="icon" aria-hidden="true"><use href="#shield"/></svg>Open source</span>
            </div>
            <div class="pane-body">
              <div class="code-well">
                <pre id="command-macos" tabindex="0">CIELON_COMMUNITY=1 ./scripts/package-zgx-macos.sh</pre>
              </div>
              <div class="pane-foot">
                <a class="button pane-copy" href="${SOURCE_URL}">
                  <span>Read build guide</span>
                  <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
                </a>
              </div>
            </div>
          </section>`

  const winRightPane = hasWindowsRelease
    ? `<section class="pane" data-os-panel="windows" aria-label="PowerShell command" hidden>
            <div class="chrome">
              <span class="traffic" aria-hidden="true"><i></i><i></i><i></i></span>
              <b>PowerShell</b>
              <span class="verified-chip"><svg class="icon" aria-hidden="true"><use href="#shield"/></svg>SHA-256 pinned</span>
            </div>
            <div class="pane-body">
              <div class="code-well">
                <pre id="command-windows" tabindex="0">${escapeHtml(winCommand)}</pre>
              </div>
              <div class="pane-foot">
                <button type="button" class="button pane-copy" data-copy aria-live="polite">
                  <svg class="icon" aria-hidden="true"><use href="#copy-icon"/></svg>
                  <span>Copy install command</span>
                </button>
                <div class="pane-meta">
                  <span title="${winSha}">sha256: ${winSha.slice(0, 12)}…</span>
                  <a href="/community/install.ps1">install.ps1 <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
                </div>
              </div>
            </div>
          </section>`
    : `<section class="pane" data-os-panel="windows" aria-label="Build from source on Windows" hidden>
            <div class="chrome">
              <span class="traffic" aria-hidden="true"><i></i><i></i><i></i></span>
              <b>PowerShell</b>
              <span class="verified-chip"><svg class="icon" aria-hidden="true"><use href="#shield"/></svg>Open source</span>
            </div>
            <div class="pane-body">
              <div class="code-well">
                <pre id="command-windows" tabindex="0">.\\scripts\\package-windows.ps1 -Community</pre>
              </div>
              <div class="pane-foot">
                <a class="button pane-copy" href="${WINDOWS_SOURCE_URL}">
                  <span>Read Windows guide</span>
                  <svg class="icon" aria-hidden="true"><use href="#external"/></svg>
                </a>
              </div>
            </div>
          </section>`

  const signingNoteTitle = release && release.notarized ? 'Signed and notarized' : 'Ad hoc signed build'
  const signingNoteBody = release && release.notarized
    ? `This release is signed with Developer ID Application and notarized by Apple. You can install via the Terminal command or <a href="${escapeHtml(release.dmgUrl)}">download the DMG directly</a>.`
    : `This pre-built release is ad hoc signed and not yet notarized by Apple. Downloading the DMG in a browser adds macOS quarantine, which triggers Gatekeeper — running the <a href="/community/install.rb">verified Terminal installer</a> avoids quarantine while checking exact SHA-256, bundle identity, and code directory hash. Prefer to inspect or compile everything yourself? <a href="${SOURCE_URL}">Build from source</a>.`

  const winSigningNoteTitle = hasWindowsRelease && windowsRelease.signed
    ? 'Authenticode signed build'
    : 'Unsigned preview build'
  const winSigningNoteBody = hasWindowsRelease && windowsRelease.signed
    ? `This Windows release is Authenticode-signed and its automatic updates are verified with Cielon Community’s Ed25519 key. You can install via PowerShell or <a href="${escapeHtml(windowsRelease.setupUrl)}">download the setup installer directly</a>.`
    : hasWindowsRelease
      ? `This pre-built Windows release is not Authenticode-signed yet, so Windows SmartScreen may warn on first run. Choose <strong>More info → Run anyway</strong> after the <a href="/community/install.ps1">verified PowerShell installer</a> checks the exact SHA-256 digest. Prefer to inspect or compile everything yourself? <a href="${WINDOWS_SOURCE_URL}">Build from source</a>.`
      : `Windows x64 builds use native MSVC, ConPTY terminals, WebView2, and a per-user Inno Setup installer. Follow the <a href="${WINDOWS_SOURCE_URL}">Windows development guide</a> to package a local Community installer.`

  const html = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Install Cielon Community · Cielon</title>
  <meta name="description" content="Install Cielon Community locally on Apple Silicon Macs or Windows x64 PCs without a Cielon account.">
  <meta name="theme-color" content="#0e0e15">
  <link rel="canonical" href="${SITE_ORIGIN}/community">
  <link rel="icon" href="/assets/cielon-favicon.png" type="image/png">
  <link rel="preload" as="image" href="/assets/sky.webp">
  <script nonce="${nonce}">
    ;(() => {
      try {
        const theme = localStorage.getItem("cielon-theme");
        if (["sunset", "midnight", "daylight", "obsidian"].includes(theme)) {
          document.documentElement.dataset.theme = theme;
        }
      } catch {}
    })();
  </script>
  <style nonce="${nonce}">
    @font-face {
      font-family: "Bricolage Grotesque";
      src: url(/assets/fonts/bricolage-grotesque.woff2) format("woff2");
      font-style: normal;
      font-weight: 400 700;
      font-display: swap;
    }
    @font-face {
      font-family: "Newsreader";
      src: url(/assets/fonts/newsreader.woff2) format("woff2");
      font-style: normal;
      font-weight: 400;
      font-display: swap;
    }
    @font-face {
      font-family: "Newsreader";
      src: url(/assets/fonts/newsreader-italic.woff2) format("woff2");
      font-style: italic;
      font-weight: 400;
      font-display: swap;
    }
    @font-face {
      font-family: "JetBrains Mono";
      src: url(/assets/fonts/jetbrains-mono.woff2) format("woff2");
      font-style: normal;
      font-weight: 100 800;
      font-display: swap;
    }

    :root {
      color-scheme: dark;
      --ink: #f8f7fa;
      --muted: #bec0d0;
      --night: #0e0e15;
      --sheet: #181924;
      --hairline: #cad4ff29;
      --sky: #c7d4ff;
      --hero-base: #050e2d;
      --spectra: none;
      --dawn: #ffab935c;
      --nav-bg: #0b0b10ef;
      --shade: #050925cf;
      --glass: #10132ecc;
      --button: #e6eeff;
      --button-text: #12182a;
      --serif: "Newsreader", Georgia, serif;
      --mono: "JetBrains Mono", ui-monospace, Menlo, monospace;
      font: 400 16px/1.6 "Bricolage Grotesque", -apple-system, BlinkMacSystemFont, system-ui, sans-serif;
      font-optical-sizing: auto;
      font-synthesis: none;
      color: var(--ink);
      background: var(--night);
      -webkit-font-smoothing: antialiased;
    }
    :root[data-theme="midnight"] {
      --ink: #edf7ff;
      --night: #060c21;
      --muted: #b6c5e5;
      --sky: #a2defd;
      --sheet: #101e3d;
      --nav-bg: #050d20f2;
      --hero-base: #020d2c;
      --spectra: hue-rotate(-46deg) brightness(.64) saturate(1.25);
      --shade: #020b2acf;
      --dawn: #47c5ff70;
      --button: #bdeaff;
      --glass: #051534d9;
    }
    :root[data-theme="obsidian"] {
      --ink: #fff;
      --night: #090909;
      --sheet: #161616;
      --muted: #c6c6c6;
      --sky: #ebe9e7;
      --hero-base: #101010;
      --spectra: grayscale(1) brightness(.78);
      --dawn: #f9faff52;
      --nav-bg: #0d0d0df2;
      --shade: #0a0a0ab8;
      --button: #fff;
      --button-text: #121212;
      --glass: #151515db;
      --hairline: #ffffff2b;
    }
    :root[data-theme="daylight"] {
      color-scheme: light;
      --ink: #15192a;
      --night: #f8f9fc;
      --sheet: #ffffff;
      --muted: #4c536b;
      --sky: #2e4c89;
      --hero-base: #dce9ff;
      --spectra: hue-rotate(-24deg) saturate(.89) brightness(1.25);
      --shade: #e5f0ffc9;
      --dawn: #ffecbe87;
      --nav-bg: #fafbfff5;
      --hairline: #20315c2b;
      --button: #182440;
      --button-text: #fff;
      --glass: #f5f8ffde;
    }

    * { box-sizing: border-box; }
    body, h1, h2, h3, p, ol, ul, pre { margin: 0; }
    body { overflow-wrap: break-word; min-height: 100svh; display: flex; flex-direction: column; }
    ol, ul { padding: 0; list-style: none; }
    a, button { text-decoration: none; color: inherit; touch-action: manipulation; }
    button { padding: 0; border: 0; background: none; font: inherit; cursor: pointer; }
    img, svg { display: block; flex-shrink: 0; }
    :focus-visible { outline: 2px solid var(--sky); outline-offset: 3px; }
    ::selection { color: #fff; background: #6156b2; }
    [hidden], .symbols { display: none !important; }
    .sr { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); overflow: hidden; white-space: nowrap; }
    .skip:not(:focus) { position: fixed; clip-path: inset(100%); }
    .skip:focus { position: fixed; z-index: 20; top: 10px; left: 10px; background: var(--night); color: var(--ink); padding: 8px 12px; border-radius: 8px; }
    .wrap { width: min(1340px, 100% - clamp(36px, 8vw, 130px)); margin: 0 auto; }
    code { font: 500 .9em var(--mono); color: var(--ink); }
    .icon {
      width: 1.15em;
      height: 1.15em;
      stroke: currentColor;
      stroke-width: 1.75;
      fill: none;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
    .icon.fill { fill: currentColor; stroke: none; }

    .mast {
      position: sticky;
      top: 0;
      z-index: 10;
      background: var(--nav-bg);
      backdrop-filter: blur(18px);
      -webkit-backdrop-filter: blur(18px);
      border-bottom: 1px solid var(--hairline);
    }
    .bar {
      height: 64px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 20px;
    }
    .brand {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      font-size: 22px;
      font-weight: 700;
      letter-spacing: -.043em;
      line-height: 1;
    }
    .brand img { width: 38px; height: 38px; margin-left: -6px; filter: brightness(1.1); }
    [data-theme="daylight"] .brand img { filter: brightness(0); }
    .nav-tools { display: flex; align-items: center; gap: clamp(12px, 1.8vw, 24px); }
    .nav-link {
      font-size: 15px;
      font-weight: 500;
      letter-spacing: -.015em;
      color: var(--ink);
      opacity: .86;
      transition: opacity .2s, color .2s;
    }
    .nav-link:hover { opacity: 1; color: var(--sky); }
    .git-link {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      padding: 7px;
      color: var(--ink);
      opacity: .86;
      transition: opacity .2s;
    }
    .git-link:hover { opacity: 1; }
    .git-link .icon { width: 20px; height: 20px; }

    .button {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      gap: 10px;
      min-height: 50px;
      padding: 0 24px;
      border-radius: 100px;
      font-size: 15px;
      line-height: 1.15;
      font-weight: 600;
      letter-spacing: -.02em;
      white-space: nowrap;
      transition: background-color .22s, transform .22s, box-shadow .22s, color .22s;
    }
    .button.small {
      min-height: 38px;
      padding: 0 16px;
      border-radius: 9px;
      font-size: 14px;
      gap: 8px;
    }
    .primary {
      background: var(--button);
      color: var(--button-text);
      box-shadow: 0 6px 24px #0e132c30;
    }
    .glass {
      background: #171d4152;
      color: var(--ink);
      box-shadow: inset 0 1px 0 #fff3, inset 0 0 0 1px #edefff4a, 0 4px 24px #19245218;
      backdrop-filter: blur(18px) saturate(135%);
      -webkit-backdrop-filter: blur(18px) saturate(135%);
    }
    [data-theme="daylight"] .glass {
      background: #ffffff96;
      box-shadow: inset 0 0 0 1px #20315c26, 0 4px 20px #19245212;
    }
    .button:active { transform: scale(.98); }
    @media (hover: hover) {
      .button:hover { transform: translateY(-2px); }
      .primary:hover {
        background: color-mix(in srgb, var(--button), var(--sky) 18%);
        box-shadow: 0 0 30px #dbe9ff45, 0 8px 25px #0207273d;
      }
      .glass:hover { background: #8b91b74a; }
      [data-theme="daylight"] .glass:hover { background: #ffffffd9; }
    }

    .hero {
      position: relative;
      isolation: isolate;
      background: var(--hero-base);
      overflow: clip;
    }
    .horizon, .horizon::after, .sunbeam {
      position: absolute;
      inset: 0;
      pointer-events: none;
    }
    .horizon { z-index: -1; }
    .horizon > img {
      width: 100%;
      height: 100%;
      object-fit: cover;
      object-position: 50% 72%;
      filter: var(--spectra);
    }
    .horizon::after {
      content: "";
      background:
        linear-gradient(0deg, var(--night) 0%, transparent 18%),
        linear-gradient(100deg, var(--shade), transparent 66%),
        linear-gradient(#03092242, transparent 52%);
    }
    [data-theme="daylight"] .horizon::after {
      background:
        linear-gradient(0deg, var(--night) 0%, transparent 18%),
        linear-gradient(105deg, #edf6ffef 8%, #e2f1ffd1 44%, #c8daff3b 82%),
        linear-gradient(#abcaffb0, transparent 85%);
    }
    .sunbeam {
      background: radial-gradient(ellipse 42% 34% at 54% 78%, var(--dawn), transparent);
      mix-blend-mode: screen;
    }

    .hero-inner {
      display: grid;
      grid-template-columns: minmax(0, .78fr) minmax(0, 1.22fr);
      gap: clamp(32px, 4.2vw, 56px);
      align-items: center;
      padding-block: clamp(56px, 8.5vh, 108px) clamp(64px, 9.5vh, 118px);
      position: relative;
    }
    .intro, .terminal-stage { min-width: 0; }
    .os-switch {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      padding: 4px;
      margin-bottom: 18px;
      border-radius: 999px;
      background: #10163880;
      border: 1px solid #ffffff33;
      backdrop-filter: blur(14px);
      -webkit-backdrop-filter: blur(14px);
    }
    [data-theme="daylight"] .os-switch {
      background: #ffffffad;
      border-color: #20315c29;
    }
    .os-switch button {
      min-height: 34px;
      padding: 0 15px;
      border-radius: 999px;
      font-size: 13.5px;
      font-weight: 600;
      letter-spacing: -.015em;
      color: var(--muted);
      transition: background-color .18s, color .18s;
    }
    .os-switch button:hover { color: var(--ink); }
    .os-switch button[aria-pressed="true"] {
      background: var(--button);
      color: var(--button-text);
    }
    .identity {
      display: flex;
      align-items: center;
      gap: 16px;
      margin-bottom: 24px;
      flex-wrap: wrap;
    }
    .app-icon {
      width: 64px;
      height: 64px;
      border-radius: 24%;
      box-shadow: 0 18px 48px #603adb5c, 0 0 0 1px #fff5;
    }
    [data-theme="obsidian"] .app-icon { filter: grayscale(1); }
    .meta-pill {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      padding: 7px 14px;
      border-radius: 999px;
      font: 500 12.5px/1.3 var(--mono);
      color: var(--ink);
      background: #10163880;
      border: 1px solid #ffffff33;
      backdrop-filter: blur(14px);
      -webkit-backdrop-filter: blur(14px);
    }
    [data-theme="daylight"] .meta-pill {
      background: #ffffffad;
      border-color: #20315c29;
      color: #182440;
    }
    .meta-pill i {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: #9ce2b8;
      box-shadow: 0 0 10px #9ce2b8cc;
    }
    [data-theme="daylight"] .meta-pill i { background: #268a58; box-shadow: none; }
    [data-theme="obsidian"] .meta-pill i { background: #e8e8e8; box-shadow: 0 0 8px #ffffff88; }

    .intro h1 {
      font: 500 clamp(40px, 4.5vw, 66px)/1.06 "Bricolage Grotesque", sans-serif;
      letter-spacing: -.042em;
      font-optical-sizing: auto;
      text-wrap: balance;
    }
    .intro h1 span { display: block; }
    .intro h1 span:last-child {
      font: italic 400 1.1em/1.06 var(--serif);
      font-variation-settings: "opsz" 72;
      letter-spacing: -.024em;
      background: linear-gradient(100deg, #f2f3ff 4%, #d5dcff 46%, #ffdfc7 89%);
      background-clip: text;
      -webkit-background-clip: text;
      color: transparent;
      padding: 0 .06em .08em 0;
      margin-bottom: -.08em;
    }
    [data-theme="daylight"] .intro h1 span:last-child { background: none; color: #374d80; }
    [data-theme="midnight"] .intro h1 span:last-child { background: none; color: #b5eeff; }
    [data-theme="obsidian"] .intro h1 span:last-child { background: none; color: #d0cfcf; }

    .lead {
      margin-top: 22px;
      max-width: 30em;
      font-size: clamp(16px, 1.3vw, 18.5px);
      line-height: 1.58;
      color: var(--ink);
      opacity: .92;
      text-wrap: pretty;
    }
    .actions {
      display: flex;
      align-items: center;
      flex-wrap: wrap;
      gap: 12px;
      margin-top: 30px;
    }
    .sub-links {
      margin-top: 18px;
      display: flex;
      flex-wrap: wrap;
      gap: 10px 20px;
      font-size: 14px;
      font-weight: 500;
      color: var(--ink);
      opacity: .84;
    }
    .sub-links a {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      text-decoration: underline;
      text-underline-offset: .32em;
      text-decoration-color: var(--hairline);
    }
    .sub-links a:hover { opacity: 1; text-decoration-color: currentColor; }
    .sub-links .icon { width: 1em; height: 1em; }

    .terminal-stage { position: relative; }
    .orbit {
      position: absolute;
      inset: -14% -8%;
      width: 116%;
      height: 128%;
      pointer-events: none;
      opacity: .6;
      z-index: -1;
    }
    [data-theme="daylight"] .orbit { opacity: .34; }
    .pane {
      position: relative;
      color: #f6f8ff;
      color-scheme: dark;
      background: linear-gradient(132deg, #eff5ff22, transparent 70%), #0a103ad4;
      backdrop-filter: blur(22px) saturate(130%);
      -webkit-backdrop-filter: blur(22px) saturate(130%);
      border: 1px solid #ffffff5c;
      border-radius: 22px;
      box-shadow:
        inset 0 0 0 1px #ffffff1a,
        inset 0 1px .8px #fff8,
        0 26px 80px -24px #070835b3,
        0 4px 26px #08184638;
      overflow: hidden;
    }
    [data-theme="obsidian"] .pane {
      background: linear-gradient(132deg, #ffffff14, transparent 70%), #111116e3;
      border-color: #ffffff38;
    }
    .chrome {
      min-height: 48px;
      display: grid;
      grid-template-columns: 1fr auto 1fr;
      align-items: center;
      padding: 0 18px;
      gap: 10px;
      border-bottom: 1px solid #ffffff24;
    }
    .traffic { display: flex; gap: 7px; }
    .traffic i { width: 11px; height: 11px; border-radius: 50%; background: #ff8c8c; }
    .traffic i:nth-child(2) { background: #ffda87; }
    .traffic i:nth-child(3) { background: #9ce2b8; }
    [data-theme="obsidian"] .traffic i { filter: grayscale(1); opacity: .7; }
    .chrome b {
      font-size: 13.5px;
      font-weight: 600;
      letter-spacing: -.015em;
      color: #eef2ff;
    }
    .verified-chip {
      justify-self: end;
      display: inline-flex;
      align-items: center;
      gap: 6px;
      font: 500 11.5px/1 var(--mono);
      color: #baffd7;
      background: #72ffb31c;
      border: 1px solid #72ffb340;
      border-radius: 999px;
      padding: 5px 10px;
      white-space: nowrap;
    }
    .verified-chip .icon { width: 13px; height: 13px; stroke-width: 2.2; }
    [data-theme="obsidian"] .verified-chip { color: #e8e8e8; background: #ffffff17; border-color: #ffffff30; }

    .pane-body { padding: 18px; }
    .code-well {
      background: #0306226b;
      border: 1px solid #ffffff22;
      border-radius: 14px;
      padding: 15px 16px;
      overflow-x: auto;
    }
    .code-well pre {
      font: 400 11.5px/1.75 var(--mono);
      color: #f4f6ff;
      white-space: pre;
      user-select: all;
      -webkit-user-select: all;
      outline: none;
    }
    .pane-foot {
      margin-top: 16px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 14px;
      flex-wrap: wrap;
    }
    .pane-copy {
      min-height: 42px;
      padding: 0 18px;
      border-radius: 11px;
      font-size: 14px;
      font-weight: 600;
      background: #e6eeff;
      color: #12182a;
      box-shadow: 0 4px 18px #050a2440;
    }
    .pane-copy:hover { background: #fff; }
    .pane-meta {
      display: flex;
      align-items: center;
      gap: 14px;
      flex-wrap: wrap;
      font: 400 12px/1.4 var(--mono);
      color: #c2caea;
    }
    .pane-meta a {
      display: inline-flex;
      align-items: center;
      gap: 5px;
      color: #e6eeff;
      text-decoration: underline;
      text-underline-offset: 4px;
      text-decoration-color: #ffffff4d;
    }
    .pane-meta a:hover { text-decoration-color: #fff; }

    .chapter {
      padding-block: clamp(64px, 8vw, 108px);
      border-top: 1px solid var(--hairline);
    }
    .chapter-head {
      display: flex;
      align-items: end;
      justify-content: space-between;
      gap: 20px;
      flex-wrap: wrap;
      margin-bottom: clamp(32px, 4vw, 48px);
    }
    .eyebrow {
      font: 500 12.5px/1.4 var(--mono);
      text-transform: uppercase;
      letter-spacing: .16em;
      color: var(--sky);
      margin-bottom: 10px;
    }
    .chapter h2 {
      font: 400 clamp(36px, 4.1vw, 52px)/1.07 var(--serif);
      font-variation-settings: "opsz" 72;
      letter-spacing: -.022em;
      color: var(--ink);
    }
    .chapter-head p {
      color: var(--muted);
      max-width: 30em;
      font-size: 16px;
    }

    .steps {
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
      border-top: 1px solid var(--hairline);
      border-left: 1px solid var(--hairline);
    }
    .steps li {
      border-right: 1px solid var(--hairline);
      border-bottom: 1px solid var(--hairline);
      padding: clamp(24px, 3vw, 36px);
      background: color-mix(in srgb, var(--sheet) 42%, transparent);
      display: flex;
      flex-direction: column;
      gap: 12px;
    }
    .step-num {
      font: 500 13px/1 var(--mono);
      color: var(--sky);
      letter-spacing: .04em;
    }
    .steps h3 {
      font-size: 19px;
      font-weight: 600;
      letter-spacing: -.022em;
      color: var(--ink);
      line-height: 1.3;
    }
    .steps p {
      font-size: 15px;
      line-height: 1.62;
      color: var(--muted);
    }
    .steps strong, .notes strong { color: var(--ink); font-weight: 600; }
    kbd {
      display: inline-block;
      padding: 1px 6px;
      border-radius: 5px;
      font: 500 12.5px/1.4 var(--mono);
      color: var(--ink);
      background: color-mix(in srgb, var(--sky) 10%, transparent);
      border: 1px solid var(--hairline);
    }

    .notes-band {
      background: var(--sheet);
      border-top: 1px solid var(--hairline);
      border-bottom: 1px solid var(--hairline);
      padding-block: clamp(56px, 7vw, 88px);
    }
    .notes {
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
      gap: clamp(28px, 4vw, 48px);
    }
    .notes li { display: flex; gap: 16px; align-items: start; }
    .note-icon {
      width: 38px;
      height: 38px;
      border-radius: 12px;
      display: grid;
      place-items: center;
      flex-shrink: 0;
      color: var(--sky);
      background: color-mix(in srgb, var(--sky) 10%, transparent);
      border: 1px solid var(--hairline);
    }
    .notes h3 {
      font-size: 17px;
      font-weight: 600;
      letter-spacing: -.02em;
      color: var(--ink);
      margin-bottom: 6px;
    }
    .notes p { font-size: 14.5px; line-height: 1.62; color: var(--muted); }
    .notes a {
      color: var(--ink);
      text-decoration: underline;
      text-underline-offset: .25em;
      text-decoration-color: var(--hairline);
    }
    .notes a:hover { text-decoration-color: currentColor; }

    footer { margin-top: auto; }
    footer .wrap {
      padding-block: 36px 84px;
      display: flex;
      align-items: center;
      flex-wrap: wrap;
      gap: 16px 28px;
    }
    footer .brand { margin-right: auto; }
    footer a:not(.brand) {
      font-size: 14.5px;
      font-weight: 500;
      color: var(--muted);
      transition: color .2s;
    }
    footer a:not(.brand):hover { color: var(--ink); }

    .appearance {
      position: fixed;
      bottom: max(18px, env(safe-area-inset-bottom));
      right: clamp(16px, 2vw, 30px);
      z-index: 12;
      display: grid;
      justify-items: end;
      gap: 9px;
      pointer-events: none;
    }
    .dock, #themes {
      border: 1px solid var(--hairline);
      box-shadow: inset 0 1px 0 #ffffff12, 0 12px 42px #01041738;
      background: var(--glass);
      backdrop-filter: blur(26px) saturate(130%);
      -webkit-backdrop-filter: blur(26px) saturate(130%);
      pointer-events: auto;
    }
    .dock { border-radius: 30px; display: flex; padding: 2px; }
    .dock button, #themes button {
      display: flex;
      gap: 9px;
      align-items: center;
      min-height: 40px;
      font-size: 14px;
      font-weight: 550;
      border-radius: 24px;
      color: var(--ink);
    }
    #theme-toggle { padding: 0 12px 0 9px; }
    #theme-toggle svg { width: 15px; }
    #themes { border-radius: 20px; padding: 6px; min-width: 184px; }
    #themes button { width: 100%; padding: 4px 12px; border-radius: 14px; min-height: 42px; }
    #themes svg { width: 16px; margin-left: auto; visibility: hidden; }
    #themes [aria-pressed="true"] svg { visibility: visible; }
    .appearance button:hover, #themes [aria-pressed="true"] {
      background: color-mix(in srgb, var(--sky) 12%, transparent);
    }
    .swatch {
      display: block;
      border-radius: 50%;
      width: 22px;
      height: 22px;
      border: 1px solid #ffffff63;
      box-shadow: 0 0 0 1px #10112825;
    }
    .sunset { background: linear-gradient(155deg, #1d377c 5%, #8c89e3 43%, #ffb498 72%, #dd749b); }
    .midnight { background: linear-gradient(155deg, #020623 12%, #224091 57%, #74d4f9); }
    .daylight { background: linear-gradient(155deg, #88bcff 12%, #fffdf5 68%, #ffd9b6); }
    .obsidian { background: linear-gradient(155deg, #888, #161617 67%); }

    @media (max-width: 1080px) {
      .hero-inner { grid-template-columns: minmax(0, 1fr); gap: 38px; padding-block: 44px 56px; }
      .lead { max-width: 38em; }
      .steps, .notes { grid-template-columns: minmax(0, 1fr); }
    }
    @media (max-width: 720px) {
      .code-well pre { white-space: pre-wrap; overflow-wrap: anywhere; font-size: 11.5px; }
    }
    @media (max-width: 640px) {
      .wrap { width: calc(100% - 32px); }
      .nav-link { display: none; }
      .identity { gap: 12px; }
      .app-icon { width: 54px; height: 54px; }
      .meta-pill { font-size: 11.5px; padding: 6px 11px; max-width: 100%; flex-wrap: wrap; }
      .chrome { padding: 0 14px; }
      .verified-chip { display: none; }
      .pane-body { padding: 14px; }
      .code-well { padding: 13px 14px; }
      .button { min-height: 46px; padding: 0 18px; font-size: 14.5px; }
      .mast .button.small { min-height: 36px; padding: 0 13px; font-size: 13px; }
      footer .wrap { padding-bottom: 68px; gap: 14px 22px; }
      footer .brand { flex-basis: 100%; }
      #theme-toggle :is(#theme-name, svg) { display: none; }
      #theme-toggle { padding-inline: 9px; }
    }
    @media (prefers-reduced-motion: reduce) {
      *, *::before, *::after { transition: none !important; animation: none !important; }
    }
    :root.switching *, :root.switching *::before, :root.switching *::after { transition: none !important; }
  </style>
</head>
<body>
  <svg class="symbols" aria-hidden="true" xmlns="http://www.w3.org/2000/svg">
    <symbol id="copy-icon" viewBox="0 0 24 24"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></symbol>
    <symbol id="check" viewBox="0 0 24 24"><path d="m4 12 5 5 11-11"/></symbol>
    <symbol id="down" viewBox="0 0 24 24"><path d="M12 3v15m-6-6 6 6 6-6"/></symbol>
    <symbol id="external" viewBox="0 0 24 24"><path d="M5 19 19 5M6 5h13v13"/></symbol>
    <symbol id="shield" viewBox="0 0 24 24"><path d="M12 3 5 6v6c0 4.6 3 8.1 7 9.5 4-1.4 7-4.9 7-9.5V6l-7-3Z"/><path d="m9.5 12.2 1.8 1.8 3.6-4"/></symbol>
    <symbol id="refresh" viewBox="0 0 24 24"><path d="M3 4v6h6M3.5 10a9 9 0 1 1 1.6 8"/></symbol>
    <symbol id="archive" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8M10 12h4"/></symbol>
    <symbol id="info" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><path d="M12 10.5v5.5M12 7.5h.01"/></symbol>
    <symbol id="switch" viewBox="0 0 24 24"><path d="m7 10 5-5 5 5M7 14l5 5 5-5"/></symbol>
    <symbol id="github" viewBox="0 0 16 16"><path d="M8 0c4.42 0 8 3.58 8 8a8.013 8.013 0 0 1-5.45 7.59c-.4.08-.55-.17-.55-.38 0-.27.01-1.13.01-2.2 0-.75-.25-1.23-.54-1.48 1.78-.2 3.65-.88 3.65-3.95 0-.88-.31-1.59-.82-2.15.08-.2.36-1.02-.08-2.12 0 0-.67-.22-2.2.82-.64-.18-1.32-.27-2-.27-.68 0-1.36.09-2 .27-1.53-1.03-2.2-.82-2.2-.82-.44 1.1-.16 1.92-.08 2.12-.51.56-.82 1.28-.82 2.15 0 3.06 1.86 3.75 3.64 3.95-.23.2-.44.55-.51 1.07-.46.21-1.61.55-2.33-.66-.15-.24-.6-.83-1.23-.82-.67.01-.27.38.01.53.34.19.73.9.82 1.13.16.45.68 1.31 2.69.94 0 .67.01 1.3.01 1.49 0 .21-.15.45-.55.38A7.995 7.995 0 0 1 0 8c0-4.42 3.58-8 8-8Z"/></symbol>
  </svg>

  <a class="skip" href="#main">Skip to content</a>

  <header class="mast">
    <div class="wrap bar">
      <a href="/" class="brand" aria-label="Cielon home">
        <img src="/assets/cielon-logo-256.png" width="36" height="36" alt="">Cielon
      </a>
      <div class="nav-tools">
        <a class="nav-link" href="/docs">Docs</a>
        <a class="nav-link" href="#steps">Setup</a>
        <a class="nav-link" href="#details">Details</a>
        <a class="git-link" href="https://github.com/${communityRepo}" aria-label="Cielon source on GitHub">
          <svg class="icon fill" aria-hidden="true"><use href="#github"/></svg>
        </a>
        <a class="button glass small" href="/docs/self-hosting">Self-host Edge</a>
      </div>
    </div>
  </header>

  <main id="main">
    <section class="hero" aria-labelledby="install-title">
      <div class="horizon" aria-hidden="true">
        <img fetchpriority="high" src="/assets/sky.webp" width="1900" height="828" alt="">
        <div class="sunbeam"></div>
      </div>

      <div class="wrap hero-inner">
        <div class="intro">
          <div class="os-switch" role="group" aria-label="Operating system">
            <button type="button" data-os="macos" aria-pressed="true">macOS</button>
            <button type="button" data-os="windows" aria-pressed="false">Windows</button>
          </div>
          <div class="identity">
            <img class="app-icon" src="/assets/cielon-app-360.png" width="64" height="64" alt="">
            <span class="meta-pill" data-os-panel="macos"><i aria-hidden="true"></i>${versionLabel}</span>
            <span class="meta-pill" data-os-panel="windows" hidden><i aria-hidden="true"></i>${winVersionLabel}</span>
          </div>
          <div data-os-panel="macos">
            <h1 id="install-title"><span>Cielon Community</span> <span>for Mac.</span></h1>
            <p class="lead">${lead}</p>
            <div class="actions">
              ${heroActions}
            </div>
          </div>
          <div data-os-panel="windows" hidden>
            <h1><span>Cielon Community</span> <span>for Windows.</span></h1>
            <p class="lead">${winLead}</p>
            <div class="actions">
              ${winHeroActions}
            </div>
          </div>
          ${subLinks}
          ${winSubLinks}
        </div>

        <div class="terminal-stage">
          <svg class="orbit" viewBox="0 0 640 460" fill="none" aria-hidden="true">
            <defs>
              <linearGradient id="trail" x2="1" y2="1">
                <stop stop-color="white" stop-opacity="0"/>
                <stop offset=".45" stop-color="#ccd7ff" stop-opacity=".68"/>
                <stop offset=".92" stop-color="white" stop-opacity=".05"/>
              </linearGradient>
            </defs>
            <ellipse cx="320" cy="230" rx="345" ry="122" transform="rotate(-24 320 230)" stroke="url(#trail)"/>
            <ellipse cx="320" cy="230" rx="320" ry="118" transform="rotate(19 320 230)" stroke="url(#trail)"/>
          </svg>
          ${macRightPane}
          ${winRightPane}
        </div>
      </div>
    </section>

    <section class="chapter" id="steps" aria-labelledby="steps-title">
      <div class="wrap">
        <div class="chapter-head">
          <div>
            <p class="eyebrow">Setup</p>
            <h2 id="steps-title">Three quick steps.</h2>
          </div>
          <p data-os-panel="macos">Paste once into Terminal without <code>sudo</code>. The script verifies the GitHub Release DMG and code signature before installing.</p>
          <p data-os-panel="windows" hidden>Paste once into PowerShell without Administrator. The script verifies the GitHub Release setup checksum and package manifest before launching.</p>
        </div>
        <ol class="steps" data-os-panel="macos">
          <li>
            <span class="step-num">01</span>
            <h3>Quit Cielon Community if open</h3>
            <p>If you already have an earlier copy of <strong>Cielon Community.app</strong> running, quit it with <kbd>⌘Q</kbd>. Your Team <code>Cielon.app</code> can stay open.</p>
          </li>
          <li>
            <span class="step-num">02</span>
            <h3>Paste into Terminal</h3>
            <p>Copy the SHA-256 pinned command above, paste it into <strong>Terminal</strong> on this Mac, and press <kbd>Return</kbd>. No Cielon account or <code>sudo</code> required.</p>
          </li>
          <li>
            <span class="step-num">03</span>
            <h3>Start locally — add a team anytime</h3>
            <p>Cielon Community opens automatically once verified. Choose <strong>Continue</strong> on <strong>Stay local on this computer</strong>, then use the sidebar switcher anytime to join a team by invite link or create one with a server password.</p>
          </li>
        </ol>
        <ol class="steps" data-os-panel="windows" hidden>
          <li>
            <span class="step-num">01</span>
            <h3>Quit Cielon Community if open</h3>
            <p>If you already have an earlier copy of <strong>Cielon Community</strong> running, quit it before updating. Your Team <code>Cielon</code> install can stay open.</p>
          </li>
          <li>
            <span class="step-num">02</span>
            <h3>Paste into PowerShell</h3>
            <p>Copy the SHA-256 pinned command above, paste it into <strong>Windows PowerShell</strong> or <strong>Windows Terminal</strong>, and press <kbd>Enter</kbd>. No Cielon account or Administrator prompt required.</p>
          </li>
          <li>
            <span class="step-num">03</span>
            <h3>Start locally — add a team anytime</h3>
            <p>Cielon Community opens automatically once verified. Choose <strong>Continue</strong> on <strong>Stay local on this computer</strong>, then use the sidebar switcher anytime to join a team by invite link or create one with a server password.</p>
          </li>
        </ol>
      </div>
    </section>

    <section class="notes-band" id="details" aria-label="Good to know">
      <div class="wrap">
        <ul class="notes" data-os-panel="macos">
          <li>
            <span class="note-icon" aria-hidden="true"><svg class="icon"><use href="#refresh"/></svg></span>
            <div>
              <h3>Signed automatic updates</h3>
              <p>Cielon Community checks GitHub’s latest stable release, verifies the Ed25519 signature, SHA-256, and <code>CDHash</code>, and installs updates when you quit.</p>
            </div>
          </li>
          <li>
            <span class="note-icon" aria-hidden="true"><svg class="icon"><use href="#archive"/></svg></span>
            <div>
              <h3>Accountless teams &amp; isolated profile</h3>
              <p>Installs as <strong>Cielon Community.app</strong> (<code>dev.cielon.community</code>) with its own <code>~/.cielon-community</code> profile, leaving any Team <code>Cielon.app</code> untouched. Personal chats stay strictly local; create teams on <code>edge.cielon.dev</code> with a server password, join via invite links, or <a href="/docs/self-hosting">self-host Cielon Edge</a>.</p>
            </div>
          </li>
          <li>
            <span class="note-icon" aria-hidden="true"><svg class="icon"><use href="#info"/></svg></span>
            <div>
              <h3>${signingNoteTitle}</h3>
              <p>${signingNoteBody}</p>
            </div>
          </li>
        </ul>
        <ul class="notes" data-os-panel="windows" hidden>
          <li>
            <span class="note-icon" aria-hidden="true"><svg class="icon"><use href="#refresh"/></svg></span>
            <div>
              <h3>Signed automatic updates</h3>
              <p>Cielon Community checks GitHub’s latest stable Windows release, verifies the Ed25519 signature, archive SHA-256, binary digest, and package manifest, and swaps in place when you quit.</p>
            </div>
          </li>
          <li>
            <span class="note-icon" aria-hidden="true"><svg class="icon"><use href="#archive"/></svg></span>
            <div>
              <h3>Accountless teams &amp; isolated profile</h3>
              <p>Installs per-user into <code>%LOCALAPPDATA%\\Programs\\Cielon Community</code> (<code>dev.cielon.community</code>) with its own <code>%LOCALAPPDATA%\\Cielon Community</code> profile, leaving any Team <code>Cielon</code> install and <code>cielon://</code> handler untouched. Personal chats stay strictly local; create teams on <code>edge.cielon.dev</code> with a server password, join via invite links, or <a href="/docs/self-hosting">self-host Cielon Edge</a>.</p>
            </div>
          </li>
          <li>
            <span class="note-icon" aria-hidden="true"><svg class="icon"><use href="#info"/></svg></span>
            <div>
              <h3>${winSigningNoteTitle}</h3>
              <p>${winSigningNoteBody}</p>
            </div>
          </li>
        </ul>
      </div>
    </section>
  </main>

  <footer>
    <div class="wrap">
      <a href="/" class="brand" aria-label="Cielon">
        <img src="/assets/cielon-logo-256.png" width="36" height="36" alt="">Cielon
      </a>
      <a href="/">cielon.dev</a>
      <a href="/docs">Docs</a>
      <a href="https://github.com/${communityRepo}">GitHub</a>
      ${release ? '<a href="/community/install.rb" data-os-panel="macos">Review installer</a>' : ''}
      ${hasWindowsRelease ? '<a href="/community/install.ps1" data-os-panel="windows" hidden>Review installer</a>' : ''}
      <a href="/docs/self-hosting">Self-host Edge</a>
      <a href="${TEAM_INSTALLER_URL}">Private team installer</a>
      <a href="https://github.com/${communityRepo}/blob/main/LICENSE">MIT License</a>
    </div>
  </footer>

  <div class="appearance" aria-label="Website appearance" role="region">
    <div id="themes" aria-label="Choose a theme" role="group" hidden>
      <button type="button" data-choice="sunset" aria-pressed="true"><span class="swatch sunset"></span>Sunset<svg class="icon" aria-hidden="true"><use href="#check"/></svg></button>
      <button type="button" data-choice="midnight" aria-pressed="false"><span class="swatch midnight"></span>Midnight<svg class="icon" aria-hidden="true"><use href="#check"/></svg></button>
      <button type="button" data-choice="daylight" aria-pressed="false"><span class="swatch daylight"></span>Daylight<svg class="icon" aria-hidden="true"><use href="#check"/></svg></button>
      <button type="button" data-choice="obsidian" aria-pressed="false"><span class="swatch obsidian"></span>Obsidian<svg class="icon" aria-hidden="true"><use href="#check"/></svg></button>
    </div>
    <div class="dock">
      <button type="button" id="theme-toggle" aria-label="Choose theme" aria-expanded="false" aria-controls="themes">
        <span class="swatch sunset"></span><span id="theme-name">Sunset</span><svg class="icon" aria-hidden="true"><use href="#switch"/></svg>
      </button>
    </div>
  </div>

  <span class="sr" id="copy-status" role="status"></span>

  <script nonce="${nonce}">
    ;(() => {
      const root = document.documentElement;
      const status = document.getElementById("copy-status");
      const copyButtons = [...document.querySelectorAll("[data-copy]")];
      const osButtons = [...document.querySelectorAll("[data-os]")];
      const osPanels = [...document.querySelectorAll("[data-os-panel]")];
      let activeOs = "macos";
      let resetTimer;

      function setCopyState(label, iconId) {
        for (const btn of copyButtons) {
          const text = btn.querySelector("span");
          const use = btn.querySelector("use");
          if (text) text.textContent = label;
          if (use) use.setAttribute("href", "#" + iconId);
        }
      }

      function applyOs(os) {
        if (!osButtons.length) return;
        activeOs = os === "windows" ? "windows" : "macos";
        for (const btn of osButtons) btn.setAttribute("aria-pressed", String(btn.dataset.os === activeOs));
        for (const panel of osPanels) panel.hidden = panel.dataset.osPanel !== activeOs;
        document.title = activeOs === "windows"
          ? "Install Cielon Community for Windows · Cielon"
          : "Install Cielon Community for Mac · Cielon";
        clearTimeout(resetTimer);
        setCopyState("Copy install command", "copy-icon");
      }

      if (osButtons.length) {
        for (const btn of osButtons) btn.addEventListener("click", () => applyOs(btn.dataset.os));
        const param = new URLSearchParams(location.search).get("os");
        const isWin = param === "windows"
          || (param !== "macos" && (navigator.userAgentData?.platform === "Windows" || /Windows/i.test(navigator.userAgent || "")));
        applyOs(isWin ? "windows" : "macos");
      }

      function activeCommand() {
        return document.getElementById("command-" + activeOs) || document.getElementById("command-macos");
      }

      async function copyCommand() {
        const command = activeCommand();
        if (!command) return;
        clearTimeout(resetTimer);
        try {
          await navigator.clipboard.writeText(command.textContent);
          setCopyState("Copied", "check");
          status.textContent = "Install command copied to clipboard.";
          resetTimer = setTimeout(() => setCopyState("Copy install command", "copy-icon"), 2600);
        } catch {
          window.getSelection().selectAllChildren(command);
          const shortcut = activeOs === "windows" ? "Ctrl+C" : "⌘C";
          setCopyState("Press " + shortcut + " to copy", "copy-icon");
          status.textContent = "Install command selected. Press " + shortcut + " to copy.";
        }
      }

      for (const btn of copyButtons) btn.addEventListener("click", copyCommand);

      const themeToggle = document.getElementById("theme-toggle");
      const themes = document.getElementById("themes");
      const themeName = document.getElementById("theme-name");
      const metaTheme = document.querySelector('meta[name="theme-color"]');
      const choices = [...document.querySelectorAll("[data-choice]")];

      function showThemes(open) {
        themes.hidden = !open;
        themeToggle.setAttribute("aria-expanded", String(open));
        if (open) {
          const current = themes.querySelector('[aria-pressed="true"]');
          if (current) current.focus({ preventScroll: true });
        }
      }

      function applyTheme(choice, persist = true) {
        const key = choice.dataset.choice;
        if (persist) root.classList.add("switching");
        root.dataset.theme = key;
        for (const el of choices) el.setAttribute("aria-pressed", String(el === choice));
        const label = choice.textContent.trim();
        themeName.textContent = label;
        themeToggle.setAttribute("aria-label", "Choose theme, currently " + label);
        themeToggle.querySelector(".swatch").className = "swatch " + key;
        if (metaTheme) metaTheme.content = getComputedStyle(root).getPropertyValue("--night").trim();
        if (persist) {
          try { localStorage.setItem("cielon-theme", key); } catch {}
          requestAnimationFrame(() => requestAnimationFrame(() => root.classList.remove("switching")));
        }
      }

      themeToggle.addEventListener("click", () => showThemes(themes.hidden));
      for (const b of choices) {
        b.addEventListener("click", () => {
          applyTheme(b);
          showThemes(false);
          themeToggle.focus({ preventScroll: true });
        });
      }
      document.addEventListener("click", e => {
        if (!e.target.closest(".appearance")) showThemes(false);
      });
      document.addEventListener("keydown", e => {
        if (e.key === "Escape" && !themes.hidden) {
          showThemes(false);
          themeToggle.focus({ preventScroll: true });
        }
      });

      const initial = choices.find(b => b.dataset.choice === (root.dataset.theme || "sunset")) || choices[0];
      applyTheme(initial, false);
    })();
  </script>
</body>
</html>`

  return new Response(html, { headers: baseHeaders(nonce) })
}
