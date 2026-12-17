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
    'apps/ios/Zeron/Shell/SignInViewController.swift', 'apps/zgx/src/auth.rs',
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
