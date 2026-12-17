import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { collect, noteFor } from './notes.mjs'
import { render, valid } from './entries.mjs'

function pr(number = 8, title = 'feat(chat): Pin a chat', extra = {}) {
  const merged_at = '2026-12-17T10:' + String(number).padStart(2, '0') + ':00Z'
  return { number, title, body: '', labels: [], base: { ref: 'main' }, merged_at, updated_at: merged_at, ...extra }
}

test('classifies changes and makes a short note from Markdown', () => {
  const entry = noteFor(pr(8, 'fix(chat): restore drafts', {
    body: '## Summary\n\n- Your **draft** now survives a reconnect. Internal details.\n\n## Testing\n- cargo test',
  }))
  assert.equal(entry.title, 'Restore drafts')
  assert.equal(entry.summary, 'Your draft now survives a reconnect.')
  assert.equal(entry.category, 'Fixes')
  assert.equal(noteFor(pr()).category, 'Features')
  assert.equal(noteFor(pr(7, 'Polish the preferences panel')).category, 'Improvements')
  assert.equal(noteFor(pr(7, 'Fix a crash during startup')).summary, 'Fixed a crash during startup.')
  assert.equal(noteFor(pr(7, 'Enable users to save drafts')).summary, 'You can now save drafts.')
})

test('honors author wording and category labels, with skip taking precedence', () => {
  const entry = pr(9, 'chore: new preferences', {
    body: '## Summary\nAn internal explanation.\n\n## Changelog\n\nAdjust text size in Preferences.\n\n## Tests\nDone',
    labels: [{ name: 'changelog:feature' }],
  })
  assert.equal(noteFor(entry).summary, 'Adjust text size in Preferences.')
  assert.equal(noteFor(entry).category, 'Features')
  assert.equal(noteFor({ ...entry, body: 'Changelog: none' }), null)
  assert.equal(noteFor({ ...entry, labels: [{ name: 'changelog:skip' }] }), null)
})

test('skips unmerged, off-branch, dependency and internal work', () => {
  for (const extra of [{ merged_at: null }, { draft: true }, { base: { ref: 'other' } },
    { user: { login: 'dependabot[bot]' } }, { labels: [{ name: 'dependencies' }] }]) {
    assert.equal(noteFor(pr(8, 'Improve chat', extra)), null)
  }
  for (const title of ['chore(deps): Update node', 'ci: Test the build', 'Bump Wrangler from 1 to 2',
    'Refactor the database', 'docs: Update README', 'test: Check chat history']) {
    assert.equal(noteFor(pr(7, title)), null)
  }
})

test('shows four most recent merges, regardless of edits, with no duplicates or docs-only PRs', async () => {
  const list = [pr(5, 'Old note', { updated_at: '2026-12-18T00:00:00Z' }),
    pr(10), pr(9), pr(9), pr(8), pr(7), pr(6)]
  const entries = await collect(async path => {
    if (path.startsWith('pulls?')) return list
    const internal = path.includes('/10/')
    return [{ filename: internal ? 'docs/design/test.md' : 'apps/zgx/ui/app.luau' }]
  })
  assert.deepEqual(entries.map(e => e.number), [9, 8, 7, 6])
  assert.match(render(entries), /href="https:\/\/github.com\/hstephan23\/Cielon\/pull\/9"/)
})

test('paginates closed PRs and file lists, preserving mixed changes', async () => {
  const notes = await collect(async path => {
    if (path.startsWith('pulls?')) {
      return path.endsWith('page=1') ? Array(100).fill(pr(7, 'docs: changes')) : [pr(6)]
    }
    return path.endsWith('page=1') ? Array(100).fill({ filename: 'a.test.ts' }) : [{ filename: 'src/a.ts' }]
  })
  assert.equal(notes[0].number, 6)
  await assert.rejects(collect(async () => []), /empty/)
})

test('rejects malformed feeds and renders only escaped text and fixed destinations', () => {
  const entry = noteFor(pr())
  assert.equal(valid([]), false)
  assert.equal(valid([entry, entry]), false)
  for (const change of [{ number: '../' }, { category: 'wrong' }, { merged: '' }, { title: 'a'.repeat(81) }]) {
    assert.throws(() => render([{ ...entry, ...change }]), /Invalid/)
  }
  const text = render([{ ...entry, title: '<script>alert(1)</script>', summary: 'Cats & dogs' }])
  assert.doesNotMatch(text, /<script>/)
  assert.match(text, /Cats &amp; dogs/)
})

test('initial notes match the standalone site, including the local merge day', () => {
  const dates = ['2026-12-15T12:45:52Z', '2026-12-15T19:55:48Z', '2026-12-16T15:20:43Z', '2026-12-17T05:32:21Z']
  const notes = dates.map((merged_at, i) => noteFor(pr(i + 1, '', { merged_at }))).reverse()
  assert.ok(readFileSync(new URL('../index.html', import.meta.url), 'utf8').includes(render(notes)))
  assert.match(render(notes), /datetime="2026-12-16"/)
})
