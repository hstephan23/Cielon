import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { collect, noteFor } from './notes.mjs'
import { render, valid } from './entries.mjs'

function pr(number = 28, title = 'feat(chat): Pin a chat', extra = {}) {
  const merged_at = '2026-12-17T10:' + String(number).padStart(2, '0') + ':00Z'
  return { number, title, body: '', labels: [], base: { ref: 'main' }, merged_at, updated_at: merged_at, ...extra }
}

test('classifies changes and makes a short note from Markdown', () => {
  const entry = noteFor(pr(28, 'fix(chat): restore drafts', {
    body: '## Summary\n\n- Your **draft** now survives a reconnect. Internal details.\n\n## Testing\n- cargo test',
  }))
  assert.equal(entry.title, 'Restore drafts')
  assert.equal(entry.summary, 'Your draft now survives a reconnect.')
  assert.equal(entry.category, 'Fixes')
  assert.equal(noteFor(pr()).category, 'Features')
  assert.equal(noteFor(pr(27, 'Polish the preferences panel')).category, 'Improvements')
  assert.equal(noteFor(pr(27, 'Fix a crash during startup')).summary, 'Fixed a crash during startup.')
  assert.equal(noteFor(pr(27, 'Enable users to save drafts')).summary, 'You can now save drafts.')
})

test('honors author wording and category labels, with skip taking precedence', () => {
  const entry = pr(29, 'chore: new preferences', {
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
    assert.equal(noteFor(pr(28, 'Improve chat', extra)), null)
  }
  for (const title of ['chore(deps): Update node', 'ci: Test the build', 'Bump Wrangler from 1 to 2',
    'Refactor the database', 'docs: Update README', 'test: Check chat history']) {
    assert.equal(noteFor(pr(27, title)), null)
  }
})

test('shows four most recent merges, regardless of edits, with no duplicates or docs-only PRs', async () => {
  const list = [pr(25, 'Old note', { updated_at: '2026-12-18T00:00:00Z' }),
    pr(30), pr(29), pr(29), pr(28), pr(27), pr(26)]
  const entries = await collect(async path => {
    if (path.startsWith('pulls?')) return list
    const internal = path.includes('/30/')
    return [{ filename: internal ? 'docs/design/test.md' : 'apps/zgx/ui/app.luau' }]
  })
  assert.deepEqual(entries.map(e => e.number), [29, 28, 27, 26])
  assert.match(render(entries), /href="https:\/\/github.com\/hstephan23\/Cielon\/pull\/29"/)
})

test('paginates closed PRs and file lists, preserving mixed changes', async () => {
  const notes = await collect(async path => {
    if (path.startsWith('pulls?')) {
      return path.endsWith('page=1') ? Array(100).fill(pr(27, 'docs: changes')) : [pr(26)]
    }
    return path.endsWith('page=1') ? Array(100).fill({ filename: 'a.test.ts' }) : [{ filename: 'src/a.ts' }]
  })
  assert.equal(notes[0].number, 26)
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

test('published project notes match the standalone site, including the local merge day', () => {
  const merges = [[8, '2026-12-17T13:32:41Z'], [6, '2026-12-17T13:32:19Z'],
    [5, '2026-12-17T13:32:02Z'], [4, '2026-12-17T05:32:21Z']]
  const notes = merges.map(([number, merged_at]) => noteFor(pr(number, '', { merged_at })))
  assert.ok(readFileSync(new URL('../changelog/index.html', import.meta.url), 'utf8').includes(render(notes)))
  assert.match(render(notes), /datetime="2026-12-16"/)
})

test('skips pull request review instructions before a user-facing summary', () => {
  for (const intro of ['Third in the series. Review after #5 and #6.', 'Stacked on #5. Merge in order.']) {
    assert.equal(noteFor(pr(32, 'Restore drafts', {
      body: intro + '\n\nYou can reopen drafts after a restart.',
    })).summary, 'You can reopen drafts after a restart.')
  }
})
