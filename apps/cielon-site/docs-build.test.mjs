import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  DOCS_MANIFEST,
  buildDocsOutputs,
  renderInline,
  renderMarkdown,
  resolveHref,
  slugify,
  stripInlineMarkdown,
} from './docs-build.mjs'

const siteDir = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(siteDir, '../..')
const guidesDir = path.join(repoRoot, 'docs/guides')
const outDir = path.join(siteDir, 'docs')

test('renderInline preserves code spans inside bold text and links', () => {
  const sampleSrc = path.join(guidesDir, 'self-hosting.md')
  assert.equal(
    renderInline('**Profile A (`AUTH_MODE=native`):** See [`edge/vault/README.md`](../../edge/vault/README.md).', sampleSrc),
    '<strong>Profile A (<code>AUTH_MODE=native</code>):</strong> See <a href="https://github.com/hstephan23/Cielon/blob/main/edge/vault/README.md" target="_blank" rel="noopener"><code>edge/vault/README.md</code></a>.',
  )
})

test('stripInlineMarkdown preserves underscores in identifiers', () => {
  assert.equal(stripInlineMarkdown('Use `CIELON_ZGX_ENGINE_PRODUCTION=1` on x86_64.'), 'Use CIELON_ZGX_ENGINE_PRODUCTION=1 on x86_64.')
  assert.equal(stripInlineMarkdown('An _emphasized_ phrase.'), 'An emphasized phrase.')
})

test('resolveHref maps sibling guides to /docs/<slug> and repo files/dirs to GitHub', () => {
  const src = path.join(guidesDir, 'getting-started.md')
  assert.deepEqual(resolveHref('agents.md#switching-agents-mid-thread', src), {
    href: '/docs/agents#switching-agents-mid-thread',
    external: false,
  })
  assert.deepEqual(resolveHref('../../crates/microvm-host', src), {
    href: 'https://github.com/hstephan23/Cielon/tree/main/crates/microvm-host',
    external: true,
  })
  assert.throws(() => resolveHref('../does-not-exist.md', src), /Broken relative link/)
})

test('renderMarkdown parses headings, callouts, tables, and fenced code blocks cleanly', () => {
  const md = [
    '# Sample Guide',
    '',
    'Intro text.',
    '',
    '## Section One',
    '',
    '> [!WARNING]',
    '> Watch out for `dangerous_flag`.',
    '',
    '| **Col A** | `"B" & C` |',
    '| --- | ---: |',
    '| `foo` | 42 |',
    '',
    '```sh',
    'echo "hi <world>"',
    '```',
  ].join('\n')
  const src = path.join(guidesDir, 'getting-started.md')
  const res = renderMarkdown(md, src)
  assert.equal(res.title, 'Sample Guide')
  assert.equal(res.toc.length, 1)
  assert.equal(res.toc[0].id, slugify('Section One'))
  assert.match(res.html, /<aside class="callout callout-warning"/)
  assert.match(res.html, /<div class="table-wrap"><table>/)
  assert.match(res.html, /<td data-label="Col A"><code>foo<\/code><\/td>/)
  assert.match(res.html, /<td data-label="&quot;B&quot; &amp; C" style="text-align:right">42<\/td>/)
  assert.match(res.html, /echo &quot;hi &lt;world&gt;&quot;/)
})

test('every guide in docs/guides/ is registered and generated HTML matches source', () => {
  const guideFiles = fs
    .readdirSync(guidesDir)
    .filter((f) => f.endsWith('.md'))
    .sort()
  const manifestFiles = DOCS_MANIFEST.map((e) => e.file).sort()
  assert.deepEqual(manifestFiles, guideFiles, 'DOCS_MANIFEST must cover every markdown file in docs/guides/')

  const outputs = buildDocsOutputs()
  assert.equal(outputs.size, DOCS_MANIFEST.length + 2)

  for (const [relPath, expected] of outputs) {
    const actualPath = path.join(outDir, relPath)
    assert.equal(fs.existsSync(actualPath), true, `Missing generated file apps/cielon-site/docs/${relPath}`)
    const actual = fs.readFileSync(actualPath, 'utf8')
    assert.equal(actual, expected, `Stale generated file apps/cielon-site/docs/${relPath}; run node apps/cielon-site/docs-build.mjs`)
  }

  const index = JSON.parse(outputs.get('search-index.json'))
  assert.ok(index.length > DOCS_MANIFEST.length, 'Search index should include pages and headings')
})
