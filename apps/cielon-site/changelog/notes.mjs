import { categories, limit, maxNotes, tagPattern, valid } from './entries.mjs'

const autoMaxNotes = 5

const scopeLabels = new Map([
  ['api_usage', ['API usage', /\b(?:api|usage|cost|pricing|subagent|token|model)\b/i]],
  ['multiplayer', ['Multiplayer', /\bmultiplayer\b/i]],
  ['settings', ['Settings', /\bsettings?\b/i]],
  ['share_controls', ['Sharing', /\bshar(?:e|ing|ed)\b/i]],
  ['windows', ['Windows', /\bwindows\b/i]],
  ['macos', ['macOS', /\b(?:macos|mac|xcode)\b/i]],
  ['linux', ['Linux', /\blinux\b/i]],
  ['ios', ['iOS', /\bios\b/i]],
  ['android', ['Android', /\bandroid\b/i]],
  ['navigator', ['Navigator', /\b(?:navigator|mission|fleet|crew)\b/i]],
  ['composer', ['Composer', /\bcomposer\b/i]],
  ['liquid', ['Liquid', /\bliquid\b/i]],
  ['preview', ['Preview', /\bpreview\b/i]],
  ['home', ['Home', /\bhome\b/i]],
])

const maintenancePatterns = [
  /^(?:build|chore|ci|deps?|refactor|style|tests?|infra|maintenance|release|internal)(?:\([^)]*\))?!?:/i,
  /^(?:refactor|maintenance|cleanup|clean up|internal|test only|ci only)\b/i,
  /^(?:bundle|update)\s+signed\s+community\b/i,
  /^(?:bump|upgrade|update|pin|refresh)\s+(?:the\s+)?(?:deps?\b|dependencies\b|lockfiles?\b|.+ from \S+ to \S+)/i,
  /^(?:merge (?:branch|remote-tracking branch|tag)|sync (?:with )?upstream|release v?\d|revert\s+")/i,
  /^navigator\((?:wave\d+[^)]*|fix-review[^)]*|update-[^)]*tests?[^)]*|engine-navigator-fixes)\):/i,
  /\bclose\s+(?:final\s+\d+|wave\s+\d+)\b/i,
  /\breviewer\s+p[0-2]\b/i,
  /\bp[012]\/p[012]\b/i,
  /\bheredoc\b|\bgcp-bake-image\.sh\b/i,
]

const siteOnlyPatterns = [
  /^(?:site|cielon-site)(?:\([^)]*\))?!?:/i,
  /^(?:fix|feat|polish)\((?:cielon-site|site)\):/i,
  /^navigator\((?:site-|docs-)[^)]*\):/i,
]

const categoryOrder = { Features: 0, Improvements: 1, Fixes: 2 }

export function parseVersion(tag) {
  const match = typeof tag === 'string' ? tag.match(tagPattern) : null
  return match ? match[1].split('.').map(Number) : null
}

export function compareVersions(a, b) {
  const pa = Array.isArray(a) ? a : parseVersion(a)
  const pb = Array.isArray(b) ? b : parseVersion(b)
  if (!pa || !pb) return 0
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i]
  }
  return 0
}

function plain(raw) {
  return String(raw || '')
    .replace(/<!--[\s\S]*?-->/g, ' ')
    .replace(/!\[[^\]]*\]\([^)]+\)/g, ' ')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/<[^>]+>/g, ' ')
    .replace(/https?:\/\/\S+/gi, ' ')
    .replace(/(?:^|\s)(?:@[a-z0-9-]+|#\d+)(?=\s|[.,]|$)/gi, ' ')
    .replace(/[`*~\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
}

function clip(text, max) {
  if (text.length <= max) return text
  const cut = text.slice(0, max - 1)
  const boundary = cut.lastIndexOf(' ')
  return (boundary > max / 2 ? cut.slice(0, boundary) : cut.replace(/[\ud800-\udbff]$/, ''))
    .replace(/[ \-,.:;]+$/, '') + '…'
}

const cap = text => text ? text.charAt(0).toUpperCase() + text.slice(1) : ''
const sentence = (text, max) => clip(cap(/[.!?…]$/.test(text) ? text : text + '.'), max)

function classifyCommit(prefix, text) {
  const primary = prefix.split(',')[0].toLowerCase()
  if (/^fix(?:es|ed)?$|^bugfix$|^hotfix$/.test(primary) ||
    /^(?:fix(?:es|ed)?|bugfix|hotfix|resolve|prevent|stop|correct|restore)\b/i.test(text)) {
    return 'Fixes'
  }
  if (/^feat(?:ure)?$/.test(primary) ||
    /^(?:feat(?:ure)?|add|allow|enable|introduce|support|launch|bring|configure|monitor)\b/i.test(text)) {
    return 'Features'
  }
  return 'Improvements'
}

function effectiveSubject(message) {
  const lines = String(message || '').split(/\r?\n/).map(line => line.trim())
  const first = lines[0] || ''
  if (!first) return ''
  if (/^merge pull request #\d+\b/i.test(first)) {
    return lines.slice(1).find(Boolean) || ''
  }
  if (/^merge (?:branch|remote-tracking branch|tag)\b/i.test(first)) return ''
  return first
}

export function summarizeCommit(message) {
  const subject = effectiveSubject(message)
  if (!subject) return null
  const raw = plain(subject)
    .replace(/^\[(?:backport|desktop|mobile)\]\s*/i, '')
    .replace(/\s*\((?:PR\s*\d+|#\d+)\)\s*$/i, '')
    .trim()
  if (!raw || maintenancePatterns.some(pattern => pattern.test(raw))) return null

  const siteOnly = siteOnlyPatterns.some(pattern => pattern.test(raw))
  const match = raw.match(/^([a-z][\w-]*(?:,[a-z][\w-]*)*)(?:\(([^)]*)\))?!?:\s*(.+)$/i)
  const prefix = match ? match[1] : ''
  const scope = match ? (match[2] || '').trim().toLowerCase() : ''
  const bodyText = (match ? match[3] : raw).trim()
  if (!bodyText) return null

  const category = classifyCommit(prefix, bodyText)
  const scopeMeta = scopeLabels.get(scope)
  let formatted = cap(bodyText)
  if (scopeMeta && !scopeMeta[1].test(formatted)) {
    formatted = `${scopeMeta[0]}: ${formatted}`
  }
  return {
    category,
    text: sentence(formatted, 180),
    siteOnly,
  }
}

export function firstParentCommits(comparison) {
  const commits = Array.isArray(comparison) ? comparison : comparison?.commits
  if (!Array.isArray(commits) || commits.length === 0) return []
  const baseSha = !Array.isArray(comparison) ? comparison?.base_commit?.sha : null
  const bySha = new Map()
  for (const item of commits) {
    if (item?.sha) bySha.set(item.sha, item)
  }
  const head = Array.isArray(comparison) ? commits[0] : commits.at(-1)
  if (!head?.sha || !Array.isArray(head.parents)) {
    return Array.isArray(comparison) ? commits : [...commits].reverse()
  }
  const chain = []
  const visited = new Set()
  let cursor = head
  while (cursor && cursor.sha && cursor.sha !== baseSha && !visited.has(cursor.sha)) {
    visited.add(cursor.sha)
    chain.push(cursor)
    const parentSha = cursor.parents?.[0]?.sha
    cursor = parentSha ? bySha.get(parentSha) : null
  }
  return chain
}

function parseExplicitSection(section) {
  const lines = section.replace(/```[\s\S]*?```/g, '').split(/\r?\n/)
  let headline = ''
  const paragraphs = []
  const bullets = []
  let currentPara = []

  const flushPara = () => {
    if (!currentPara.length) return
    const text = plain(currentPara.join(' '))
    if (text) paragraphs.push(text)
    currentPara = []
  }

  for (const rawLine of lines) {
    const line = rawLine.trim()
    if (!line) {
      flushPara()
      continue
    }
    const subheading = line.match(/^#{3,6}\s+(.+)$/)
    if (subheading && !headline && !paragraphs.length && !bullets.length) {
      headline = plain(subheading[1])
      continue
    }
    const bullet = line.match(/^[-*+]\s+(.+)$/)
    if (bullet) {
      flushPara()
      const text = plain(bullet[1])
      if (text) bullets.push(sentence(text, 180))
      continue
    }
    if (/^>/.test(line)) continue
    currentPara.push(line)
  }
  flushPara()

  const summary = paragraphs.length ? sentence(paragraphs[0], 220) : ''
  return {
    headline,
    summary,
    notes: bullets.slice(0, maxNotes),
  }
}

export function releasePreferences(release) {
  const body = String(release?.body || '').replace(/<!--[\s\S]*?-->/g, '')
  const directive = body.match(/^changelog:[ \t]*(.+)$/im)?.[1]?.trim() || ''
  const skip = /^(?:skip|none|n\/a)$/i.test(directive)
  const categoryLine = body.match(/^category:[ \t]*(features|improvements|fixes)$/im)?.[1]?.trim()
  const forcedCategory = categoryLine
    ? categories.find(c => c.toLowerCase() === categoryLine.toLowerCase()) || null
    : null
  const section = body.match(/^#{1,6}\s+(?:changelog|highlights)[ \t]*\r?\n([\s\S]*?)(?=^#{1,2}\s|(?![\s\S]))/im)?.[1]?.trim() || ''
  if (section) {
    const parsed = parseExplicitSection(section)
    if (parsed.summary || parsed.notes.length) {
      return { skip, forcedCategory, explicit: parsed }
    }
  }
  if (directive && !skip) {
    return {
      skip: false,
      forcedCategory,
      explicit: { headline: '', summary: sentence(plain(directive), 220), notes: [] },
    }
  }
  return { skip, forcedCategory, explicit: null }
}

export function noteForRelease(release, commits = [], prefs = releasePreferences(release)) {
  if (!release || release.draft || release.prerelease || prefs.skip) return null
  const tag = release.tag_name
  const match = typeof tag === 'string' ? tag.match(tagPattern) : null
  if (!match) return null
  const version = match[1]
  const published = release.published_at
  if (typeof published !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(published)) return null

  if (prefs.explicit) {
    const { headline, summary, notes } = prefs.explicit
    const title = headline ? clip(`Cielon v${version} — ${headline}`, 80) : `Cielon v${version}`
    const inferred = prefs.forcedCategory ||
      classifyCommit('', headline || summary || notes[0] || '')
    return {
      tag,
      version,
      published,
      category: inferred,
      title,
      summary,
      notes,
    }
  }

  const parsed = commits
    .map(commit => summarizeCommit(commit?.commit?.message ?? commit?.message ?? ''))
    .filter(Boolean)

  const productItems = parsed.filter(item => !item.siteOnly)
  const chosen = productItems.length ? productItems : parsed

  const deduped = []
  const seen = new Set()
  for (const item of chosen) {
    const key = item.text.toLowerCase().replace(/[^a-z0-9]+/g, ' ').trim()
    if (!key || seen.has(key)) continue
    seen.add(key)
    deduped.push(item)
  }

  deduped.sort((a, b) => categoryOrder[a.category] - categoryOrder[b.category])

  const category = prefs.forcedCategory ||
    (deduped.some(item => item.category === 'Features') ? 'Features'
      : deduped.some(item => item.category === 'Improvements') ? 'Improvements'
      : 'Fixes')

  if (deduped.length === 0) {
    return {
      tag,
      version,
      published,
      category,
      title: `Cielon v${version}`,
      summary: 'Maintenance release with internal fixes and packaging updates.',
      notes: [],
    }
  }

  if (deduped.length === 1) {
    return {
      tag,
      version,
      published,
      category,
      title: `Cielon v${version}`,
      summary: clip(deduped[0].text, 220),
      notes: [],
    }
  }

  return {
    tag,
    version,
    published,
    category,
    title: `Cielon v${version}`,
    summary: '',
    notes: deduped.slice(0, autoMaxNotes).map(item => item.text),
  }
}

export async function collect(get) {
  const releases = []
  const seenTags = new Set()
  for (let page = 1; page <= 5; page++) {
    const batch = await get(`releases?per_page=100&page=${page}`)
    if (!Array.isArray(batch) || batch.length === 0) break
    for (const release of batch) {
      if (!release || release.draft || release.prerelease) continue
      if (typeof release.tag_name !== 'string' || !tagPattern.test(release.tag_name)) continue
      if (typeof release.published_at !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(release.published_at)) continue
      if (seenTags.has(release.tag_name)) continue
      seenTags.add(release.tag_name)
      releases.push(release)
    }
    if (batch.length < 100) break
  }

  releases.sort((a, b) =>
    b.published_at.localeCompare(a.published_at) || compareVersions(b.tag_name, a.tag_name))

  const tagPrefix = tag => (tag.startsWith('community-') ? 'community-' : '')

  const entries = []
  for (let i = 0; i < releases.length && entries.length < limit; i++) {
    const release = releases[i]
    const prefs = releasePreferences(release)
    if (prefs.skip) continue

    let commits = []
    if (!prefs.explicit) {
      const prefix = tagPrefix(release.tag_name)
      const previous = releases.slice(i + 1).find(r => tagPrefix(r.tag_name) === prefix) || releases[i + 1]
      if (previous) {
        const comparison = await get(
          `compare/${encodeURIComponent(previous.tag_name)}...${encodeURIComponent(release.tag_name)}`,
        )
        commits = firstParentCommits(comparison)
      } else {
        const recent = await get(`commits?sha=${encodeURIComponent(release.tag_name)}&per_page=20`)
        commits = firstParentCommits(recent)
      }
    }

    const entry = noteForRelease(release, commits, prefs)
    if (entry) entries.push(entry)
  }

  if (!valid(entries)) throw new Error('Refusing to replace the changelog with an empty or malformed feed')
  return entries
}
