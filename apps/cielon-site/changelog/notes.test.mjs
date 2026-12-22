import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { collect, firstParentCommits, noteForRelease, summarizeCommit } from './notes.mjs'
import { render, valid } from './entries.mjs'

function release(version = '0.1.14', extra = {}) {
  const minor = Number(version.split('.').at(-1)) || 0
  const published_at = '2026-12-21T10:' + String(minor % 60).padStart(2, '0') + ':00Z'
  return {
    tag_name: `community-v${version}`,
    name: `Cielon Community ${version}`,
    body: '',
    draft: false,
    prerelease: false,
    published_at,
    ...extra,
  }
}

function commit(sha, message, parents = []) {
  return { sha, commit: { message }, parents: parents.map(p => ({ sha: p })) }
}

test('summarizes conventional, multi-crate, and merge-PR commits while skipping maintenance and review waves', () => {
  assert.deepEqual(
    summarizeCommit('proto,harness,edge(api_usage): fix Antigravity double-counting, subagent attribution, and pricing gaps'),
    { category: 'Fixes', text: 'Fix Antigravity double-counting, subagent attribution, and pricing gaps.', siteOnly: false },
  )
  assert.deepEqual(
    summarizeCommit('proto,harness,zgx(api_usage): group models across thinking variants and clarify total vs subagents breakdown'),
    { category: 'Improvements', text: 'API usage: Group models across thinking variants and clarify total vs subagents breakdown.', siteOnly: false },
  )
  assert.deepEqual(
    summarizeCommit('edge,proto,sync,engine,zgx: add Live Studio Split, live typing drafts, and 11 muted sound packs'),
    { category: 'Features', text: 'Add Live Studio Split, live typing drafts, and 11 muted sound packs.', siteOnly: false },
  )
  assert.deepEqual(
    summarizeCommit('Merge pull request #17 from hstephan23/cielon/windows-pr6\n\nfeat(preview): native Windows local preview auto-discovery (PR 6)'),
    { category: 'Features', text: 'Native Windows local preview auto-discovery.', siteOnly: false },
  )
  assert.deepEqual(
    summarizeCommit('engine,zgx(multiplayer): fix guest relay host and control grant sync'),
    { category: 'Fixes', text: 'Multiplayer: Fix guest relay host and control grant sync.', siteOnly: false },
  )
  assert.equal(summarizeCommit('site: refine the Multiplayer showcase')?.siteOnly, true)
  assert.equal(summarizeCommit('cielon-site: polish theme palette')?.siteOnly, true)

  for (const skipped of [
    "Merge branch 'cielon/swift-onyx'",
    'Bundle signed Community v0.1.6 fallback for cielon.dev',
    'navigator(wave10-git-toplevel): Require distinct GitToplevel::Found checkouts',
    'navigator(fix-review-ui): Fix all Reviewer P1/P2 UI findings',
    'navigator(update-navigator-tests): Update Navigator test stubs',
    'chore(deps): Update node',
    'ci: Test the build',
    'Bump Wrangler from 1 to 2',
    'Refactor the database',
    'test: Check chat history',
  ]) {
    assert.equal(summarizeCommit(skipped), null, `expected commit to be skipped: ${skipped}`)
  }
})

test('extracts only the first-parent chain from GitHub compare responses', () => {
  const comparison = {
    base_commit: { sha: 'base0' },
    commits: [
      commit('side1', 'feat: side branch detail', ['base0']),
      commit('main1', 'Merge pull request #17 from fork/branch\n\nfeat: top feature', ['base0', 'side1']),
      commit('main2', 'zgx(settings): regroup settings sidebar', ['main1']),
    ],
  }
  assert.deepEqual(firstParentCommits(comparison).map(c => c.sha), ['main2', 'main1'])
})

test('honors explicit ## Changelog sections, Category directives, and Changelog: skip', () => {
  const explicit = noteForRelease(release('0.1.14', {
    body: [
      'Cielon Community 0.1.14 for Apple Silicon Macs.',
      '',
      '## Changelog',
      '### Navigators & Mission Board',
      'Coordinate multiple agents across isolated worktrees.',
      '- Configure Auto Crew and custom subagent roles',
      '- Redesigned Mission Board and Crew Settings',
      '',
      '## Checksums',
      '- SHA-256: abc',
    ].join('\n'),
  }))
  assert.equal(explicit.title, 'Cielon v0.1.14 — Navigators & Mission Board')
  assert.equal(explicit.category, 'Improvements')
  assert.equal(explicit.summary, 'Coordinate multiple agents across isolated worktrees.')
  assert.deepEqual(explicit.notes, [
    'Configure Auto Crew and custom subagent roles.',
    'Redesigned Mission Board and Crew Settings.',
  ])

  const forcedFix = noteForRelease(release('0.1.13', {
    body: 'Category: Fixes\nChangelog: Fixed macOS window restoration after sleep',
  }))
  assert.equal(forcedFix.category, 'Fixes')
  assert.equal(forcedFix.summary, 'Fixed macOS window restoration after sleep.')
  assert.deepEqual(forcedFix.notes, [])

  assert.equal(noteForRelease(release('0.1.12', { body: 'Changelog: skip' })), null)
  assert.equal(noteForRelease(release('0.1.12', { body: 'Changelog: none' })), null)
  assert.equal(noteForRelease(release('0.1.12', { draft: true })), null)
  assert.equal(noteForRelease(release('0.1.12', { prerelease: true })), null)
})

test('collects up to 10 newest stable releases, prefers product commits over site churn, and handles maintenance releases', async () => {
  const releases = [
    release('0.1.15', { draft: true }),
    release('0.1.14', { published_at: '2026-12-22T04:12:47Z' }),
    release('0.1.13', { published_at: '2026-12-21T16:40:15Z', body: 'Changelog: skip' }),
    release('0.1.12', { published_at: '2026-12-21T14:55:54Z' }),
    release('0.1.11', { published_at: '2026-12-21T10:04:47Z' }),
    release('0.1.10', { published_at: '2026-12-21T04:32:54Z', prerelease: true }),
    release('0.1.9', { published_at: '2026-12-20T12:47:43Z' }),
    release('0.1.8', { published_at: '2026-12-20T00:33:38Z' }),
    release('0.1.7', { published_at: '2026-12-19T17:39:39Z' }),
    release('0.1.6', { published_at: '2026-12-18T22:21:49Z' }),
    release('0.1.5', { published_at: '2026-12-18T21:10:07Z' }),
    release('0.1.4', { published_at: '2026-12-18T17:30:44Z' }),
    release('0.1.3', { published_at: '2026-12-18T17:05:16Z' }),
    release('0.1.2', { published_at: '2026-12-18T14:13:41Z' }),
    release('0.1.1', { published_at: '2026-12-17T22:15:09Z' }),
  ]

  const entries = await collect(async path => {
    if (path.startsWith('releases?')) return path.endsWith('page=1') ? releases : []
    if (path.includes('community-v0.1.13...community-v0.1.14')) {
      return {
        base_commit: { sha: 'b13' },
        commits: [
          commit('c1', 'site: tweak hero padding', ['b13']),
          commit('c2', 'zgx(navigator): add Mission Board', ['c1']),
          commit('c3', 'zgx(settings): overhaul Crew Settings', ['c2']),
        ],
      }
    }
    if (path.includes('community-v0.1.11...community-v0.1.12')) {
      return {
        base_commit: { sha: 'b11' },
        commits: [commit('c4', 'chore: bump lockfile', ['b11'])],
      }
    }
    if (path.includes('community-v0.1.9...community-v0.1.11')) {
      return {
        base_commit: { sha: 'b09' },
        commits: [commit('c5', 'site: refresh homepage showcase', ['b09'])],
      }
    }
    return {
      base_commit: { sha: 'prev' },
      commits: [commit('cx', 'zgx: polish workspace layout', ['prev'])],
    }
  })

  assert.equal(entries.length, 10)
  assert.deepEqual(entries.map(e => e.version), [
    '0.1.14', '0.1.12', '0.1.11', '0.1.9', '0.1.8', '0.1.7', '0.1.6', '0.1.5', '0.1.4', '0.1.3',
  ])
  // v0.1.14 kept product commits and dropped site churn
  assert.equal(entries[0].category, 'Features')
  assert.equal(entries[0].summary, '')
  assert.deepEqual(entries[0].notes, [
    'Add Mission Board.',
    'Overhaul Crew Settings.',
  ])
  // v0.1.12 had only chore commits -> clean maintenance fallback
  assert.equal(entries[1].category, 'Fixes')
  assert.match(entries[1].summary, /Maintenance release/)
  // v0.1.11 had only site commits -> kept the site commit
  assert.equal(entries[2].summary, 'Refresh homepage showcase.')

  await assert.rejects(collect(async () => []), /empty/)
})

test('rejects malformed feeds and renders only escaped text and fixed GitHub release destinations', () => {
  const entry = noteForRelease(release('0.1.14', { published_at: '2026-12-22T04:12:47Z' }), [
    commit('a1', 'feat: add live studio split'),
  ])
  assert.equal(valid([]), false)
  assert.equal(valid([entry, entry]), false)
  assert.equal(valid([{ number: 12, title: 'Legacy PR', summary: 'Old format', merged: '2026-12-17T10:00:00Z', category: 'Features' }]), false)

  for (const change of [
    { tag: '../evil' },
    { tag: 'community-v0.1.14', version: '9.9.9' },
    { category: 'wrong' },
    { published: '' },
    { title: 'a'.repeat(81) },
    { summary: '', notes: [] },
    { notes: Array(7).fill('Too many bullets.') },
  ]) {
    assert.throws(() => render([{ ...entry, ...change }]), /Invalid/)
  }

  const html = render([{
    ...entry,
    title: '<script>alert(1)</script>',
    summary: 'Cats & dogs',
    notes: ['<b>Bold</b> & "quoted"'],
  }])
  assert.doesNotMatch(html, /<script>|<b>/)
  assert.match(html, /href="https:\/\/github\.com\/hstephan23\/Cielon\/releases\/tag\/community-v0\.1\.14"/)
  assert.match(html, /Cats &amp; dogs/)
  assert.match(html, /&lt;b&gt;Bold&lt;\/b&gt; &amp; &quot;quoted&quot;/)
})

test('standalone changelog HTML matches rendered release output, including local Boise date', () => {
  const entry = noteForRelease(release('0.1.13', { published_at: '2026-12-21T16:40:15Z' }), [
    commit('a1', 'proto,harness,edge(api_usage): fix Antigravity double-counting, subagent attribution, and pricing gaps'),
  ])
  const standalone = readFileSync(new URL('./index.html', import.meta.url), 'utf8')
  assert.ok(standalone.includes(render([entry])))

  const utcNextDay = noteForRelease(release('0.1.14', { published_at: '2026-12-22T04:12:47Z' }), [
    commit('a2', 'feat: add Navigators'),
  ])
  assert.match(render([utcNextDay]), /datetime="2026-12-21"/)
})
