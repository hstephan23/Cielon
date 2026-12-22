import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { test } from 'node:test'

const root = new URL('../../', import.meta.url)
const read = file => readFileSync(new URL(file, root), 'utf8')
const files = dir => readdirSync(new URL(dir, root)).map(name => dir + '/' + name)

test('project and support links belong to Cielon', () => {
  const docs = readdirSync(root).filter(name => /^README.*\.md$/.test(name))
  for (const file of docs) {
    const text = read(file)
    assert.match(text, /git clone https:\/\/github\.com\/hstephan23\/Cielon\.git cielon/, file)
    assert.match(text, /https:\/\/github\.com\/zeronsh\/zeron\)/, 'Keep the original project credit')
  }
  assert.match(read('apps/zgx/ui/screens/shell/sidebar.luau'), /https:\/\/github\.com\/hstephan23\/Cielon"/)
  assert.match(read('apps/zgx/ui/screens/settings/about.luau'), /https:\/\/cielon\.dev\/#changelog/)
  assert.doesNotMatch(read('.github/CODEOWNERS'), /@SinaKhalili|@wingleeio/i)
  const funding = new URL('.github/FUNDING.yml', root)
  if (existsSync(funding)) assert.doesNotMatch(readFileSync(funding, 'utf8'), /zeronsh/i)
})

test('shipping links, service defaults and automation exclude upstream destinations', () => {
  // Exclude attribution, dependency URLs and explicit rejection tests.
  const sources = [
    ...files('.github/workflows'), '.github/actions/setup-sccache/action.yml',
    'scripts/ci/ghostty-cache.sh', 'scripts/ci/fetch-zgx-cli.sh',
    'edge/wrangler.jsonc', 'edge/vault/wrangler.jsonc', 'edge/src/install.sh',
    'crates/cli/src/env.rs', 'crates/cli/src/update_cli.rs', 'crates/client/src/auth.rs',
    'crates/engine/src/hosted_models.rs', 'crates/update/src/windows.rs',
    'apps/ios/Cielon/Shell/SignInViewController.swift', 'apps/zgx/src/auth.rs',
    'apps/zgx/ui/screens/shell/sidebar.luau', 'apps/zgx/ui/screens/settings/about.luau',
    'apps/zgx/ui/screens/settings/profile.luau', 'apps/zgx/ui/account/api.luau',
    'apps/zgx/ui/screens/onboarding/org.luau', 'apps/zgx/ui/screens/onboarding/username.luau',
    ...files('apps/zgx/ui/locales').filter(p => p.endsWith('.json')),
  ]
  for (const file of sources) {
    assert.doesNotMatch(read(file), /\bzeron\.sh\b|github\.com\/zeronsh\/(?:zeron|comet)\b|zeronsh\[bot\]|comet-native-releases|client_01KWD/i, file)
  }
  assert.doesNotMatch(read('crates/engine/src/registry.rs'), /credit\.apply\(/)
  assert.match(read('crates/update/src/community.rs'), /https:\/\/github\.com\/hstephan23\/Cielon\/releases/)
})

test('only Cielon owns the registered URL handlers', () => {
  for (const file of ['dist/macos/Info.plist', 'apps/ios/Cielon/Info.plist']) {
    const schemes = read(file).match(/<key>CFBundleURLSchemes<\/key>\s*<array>([\s\S]*?)<\/array>/)?.[1]
    assert.equal(schemes?.trim(), '<string>cielon</string>', file)
  }
  const desktop = read('dist/cielon.desktop')
  assert.match(desktop, /^MimeType=x-scheme-handler\/cielon;$/m)
  const android = read('apps/android/app/src/main/AndroidManifest.xml')
  assert.match(android, /android:scheme="cielon"/)
  assert.doesNotMatch(android, /android:scheme="zeron"/)
  const windows = read('dist/windows/cielon.iss')
  assert.match(windows, /Software\\Classes\\cielon"/i)
  assert.doesNotMatch(windows, /Software\\Classes\\zeron/i)
})

test('Cielon installers and updaters agree on which installation to change', () => {
  const installer = read('dist/windows/cielon.iss')
  const appId = installer.match(/^AppId=\{\{([A-F0-9-]{36})\}$/m)?.[1]
  assert.equal(appId, '4EC26754-27DF-454B-A848-09E6CB167FAB')
  for (const file of ['crates/update/src/windows.rs', 'scripts/test-windows-installer.ps1']) {
    assert.ok(read(file).includes('{' + appId + '}_is1'), file)
    assert.ok(read(file).includes('cielon-update.json'), file)
  }
  assert.ok(installer.includes('cielon-update.json'))
  assert.ok(read('scripts/package-windows.ps1').includes('cielon-update.json'))

  const mac = read('scripts/package-zgx-macos.sh')
  assert.match(read('dist/macos/Info.plist'), /<key>CFBundleIdentifier<\/key>\s*<string>dev\.cielon\.app<\/string>/)
  assert.match(mac, /BUNDLE_ID=dev\.cielon\.app\b/)
  assert.match(mac, /BUNDLE_ID=dev\.cielon\.community\b/)
  assert.match(mac, /plutil -remove CFBundleURLTypes/)
  for (const file of ['edge/src/install.sh', 'scripts/package-linux.sh', 'crates/cli/src/daemon.rs']) {
    assert.ok(read(file).includes('.cielon-app'), file)
    assert.doesNotMatch(read(file), /\.zeron\/app|zeron\.service|systemctl --user (?:enable|restart) zeron\b/, file)
  }
  assert.match(read('edge/src/install.sh'), /systemd\/user\/cielon\.service/)
  assert.match(read('crates/update/src/lib.rs'), /"cielon\.service"/)
})

test('mobile packages, push topics and publishing jobs use Cielon app IDs', () => {
  for (const [id, files] of [
    ['dev.cielon.ios', ['apps/ios/Cielon.xcodeproj/project.pbxproj', '.github/workflows/testflight.yml', 'edge/src/env.ts']],
    ['dev.cielon.android', ['apps/android/app/build.gradle.kts', '.github/workflows/android.yml']],
  ]) {
    for (const file of files) {
      assert.ok(read(file).includes(id), file)
      assert.doesNotMatch(read(file), /sh\.zeron\.(ios|android)/, file)
    }
  }
})
