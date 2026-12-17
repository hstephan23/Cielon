import { valid, limit } from './entries.mjs'

// The first PRs predate a consistent format. Keep their public wording stable.
// Merge dates and links still come from GitHub. Future PRs need no entry here.
const highlights = new Map([
  [8, ['Improvements', 'Separate apps and profiles',
    'The standard Cielon app now has its own install location, profile and links. You can keep your other installations alongside it.']],
  [6, ['Improvements', 'Local workspaces by default',
    'The open-source build starts locally. You choose which service to connect for sign-in and updates.']],
  [5, ['Improvements', 'Your Git settings stay yours',
    'Cielon leaves your Git hooks and commit credits alone. The sidebar and About window now take you to the Cielon project.']],
  [4, ['Features', 'Cielon Community for Mac',
    'The Apple silicon preview lets you start a local workspace without a team account. You can keep your team app installed alongside it.']],
  [3, ['Improvements', 'Glass you can tune',
    'Choose a sky for Cielon Liquid and adjust the dimming until the text feels comfortable to read.']],
  [2, ['Improvements', 'A new name and icon',
    'Look for Cielon in your Dock and app menus. The desktop and mobile apps now share the same name and icon.']],
  [1, ['Features', 'Invite a teammate into a chat',
    'Share a session so a teammate can follow along and leave a Team Note. You decide which suggestions reach the agent.']],
])

const categoryLabels = new Map([
  ['changelog:feature', 'Features'], ['changelog:fix', 'Fixes'], ['changelog:improvement', 'Improvements'],
])
const maintenance = [
  /^(?:build|chore|ci|deps?|docs?|refactor|style|tests?|infra|maintenance|release|internal)(?:\([^)]*\))?!?:/i,
  /^(?:refactor|maintenance|cleanup|clean up|internal|test only|ci only)\b/i,
  /^(?:bump|upgrade|update|pin|refresh) (?:the )?(?:deps?\b|dependencies\b|lockfiles?\b|.+ from \S+ to \S+)/i,
  /^(?:merge (?:branch|pull request)|sync (?:with )?upstream|release v?\d)/i,
]
const internalFiles = [
  /(?:^|\/)(?:\.github|\.cargo|docs?|tests?|__tests__|fixtures?|snapshots?|benchmarks?|scripts\/ci|node_modules)(?:\/|$)/i,
  /\.(?:md|mdx|rst|lock|snap)$|[._-](?:spec|test)s?\./i,
  /(?:^|\/)(?:Cargo\.toml|package(?:-lock)?\.json|pnpm-lock\.yaml|yarn\.lock|go\.sum|renovate\.json|rust-toolchain\.toml)$/i,
]

function classify(title, labels) {
  if (labels.some(label => ['fix', 'bug', 'bugfix'].includes(label)) ||
    /^(?:fix(?:es|ed)?|bugfix|hotfix|resolve|prevent|stop|correct|restore)\b/i.test(title)) return 'Fixes'
  if (labels.some(label => ['feature', 'new feature'].includes(label)) ||
    /^(?:feat(?:ure)?|add|allow|enable|introduce|support|launch|bring)\b/i.test(title)) return 'Features'
  return 'Improvements'
}

function plain(raw) {
  return raw.replace(/<!--[\s\S]*?-->/g, ' ')
    .replace(/!\[[^\]]*\]\([^)]+\)/g, ' ').replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/<[^>]+>/g, ' ').replace(/https?:\/\/\S+/gi, ' ')
    .replace(/(?:^|\s)(?:@[a-z0-9-]+|#\d+)(?=\s|[.,]|$)/gi, ' ')
    .replace(/\s+/g, ' ').replace(/[`*~\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g, '').trim()
}

function clip(text, max) {
  if (text.length <= max) return text
  const cut = text.slice(0, max - 1)
  const boundary = cut.lastIndexOf(' ')
  return (boundary > max / 2 ? cut.slice(0, boundary) : cut.replace(/[\ud800-\udbff]$/, ''))
    .replace(/[ \-,.:]+$/, '') + '…'
}

function firstSentence(body, explicit = false) {
  const paragraphs = body.replace(/<!--[\s\S]*?-->/g, '').replace(/```[\s\S]*?```/g, '')
    .split(/\r?\n\s*\r?\n|(?=^#{1,6}\s)/m)
  for (const block of paragraphs) {
    if (/^#+\s*(?:tests?|testing|validation|verification|screenshots?|checklist|implementation|technical details|related issues)\b/im.test(block)) break
    const text = plain(block.split(/\r?\n/).filter(line => !/^\s*(?:#|>|!|\||- \[)/.test(line))
      .join('\n').replace(/^\s*[-+]\s+/, '').split(/\n\s*[-+]\s+/)[0])
      .replace(/^this (?:pull request|pr|change) /i, 'Cielon now ')
    if (!text || (!explicit && text.length < 12)) continue
    if (!explicit && /^(?:stacked on\b|(?:first|second|third|fourth|last) in (?:the|this) series\b)/i.test(text)) continue
    if (/^(?:(?:fixes|closes|resolves)\s*$|related to|co-authored-by|signed-off-by)/i.test(text)) continue
    return text.split(/(?<=[.!?])\s+/)[0]
  }
  return ''
}

const cap = text => text.charAt(0).toUpperCase() + text.slice(1)
const sentence = text => clip(cap(/[.!?…]$/.test(text) ? text : text + '.'), 200)

function preferences(pr) {
  const labels = (pr.labels ?? []).map(label => label.name.toLowerCase())
  const body = (pr.body || '').replace(/<!--[\s\S]*?-->/g, '')
  const note = body.match(/^#{1,6}\s+changelog[ \t]*\r?\n([\s\S]*?)(?=^#{1,6}\s|(?![\s\S]))/im)?.[1]?.trim() ||
    body.match(/^changelog:[ \t]*(.+)$/im)?.[1]?.trim()
  const skip = labels.some(label => ['changelog:skip', 'skip-changelog', 'no-changelog'].includes(label)) ||
    /^(?:skip|none|n\/a)$/i.test(note || '')
  const forced = labels.map(label => categoryLabels.get(label)).find(Boolean)
  return { labels, body, note, skip, forced }
}

export function noteFor(pr, prefs = preferences(pr)) {
  if (!pr.merged_at || pr.base?.ref !== 'main' || pr.draft || prefs.skip) return null
  const { labels, body, note, forced } = prefs
  const base = { number: pr.number, merged: pr.merged_at }
  if (highlights.has(pr.number) && !note) {
    const [category, title, summary] = highlights.get(pr.number)
    return { ...base, category: forced || category, title, summary }
  }
  const raw = plain(pr.title || '').replace(/^\[(?:backport|desktop|mobile)\]\s*/i, '')
  if (!raw) return null
  const explicit = !!(note || forced)
  if (!explicit && (maintenance.some(pattern => pattern.test(raw)) || labels.some(l => ['dependencies', 'internal', 'maintenance', 'ci', 'documentation'].includes(l)) ||
    /^(?:dependabot|renovate)(?:\[bot\])?$/i.test(pr.user?.login || ''))) return null
  const category = forced || classify(raw, labels)
  const text = raw.replace(/^[a-z][\w-]*(?:\([^)]*\))?!?:\s*/i, '').replace(/\s*\(#\d+\)$/, '').trim()
  if (!text) return null
  const prose = firstSentence(note || body, !!note)
  if (prose && prose.toLowerCase().replace(/\.$/, '') !== text.toLowerCase().replace(/\.$/, '')) {
    return { ...base, category, title: clip(cap(text), 80), summary: sentence(prose) }
  }
  const scope = raw.match(/^[\w-]+\(([^)]+)\)/)?.[1]?.replaceAll(/[-_]/g, ' ')
  const area = scope && /^[\w ]{2,35}$/.test(scope) ? cap(scope) : 'Cielon'
  const title = { Features: 'New in ' + area, Improvements: area + ' improvements', Fixes: area + ' fixes' }[category]
  const description = text
    .replace(/^(?:allow|enable) (?:users|people|you) to /i, 'You can now ')
    .replace(/^fix(?:es)? /i, 'Fixed ')
    .replace(/^add /i, 'Added ')
    .replace(/^(enable|support|allow|improve|prevent|restore|update|show|keep|make|bring)\s/i,
      (_, verb) => 'Cielon now ' + verb.toLowerCase() + 's ')
  return { ...base, category, title, summary: sentence(description) }
}

export async function collect(get) {
  const entries = []
  const seen = new Set()
  for (let page = 1; ; page++) {
    const prs = await get(`pulls?base=main&state=closed&sort=updated&direction=desc&per_page=100&page=${page}`)
    for (const pr of prs) {
      // Updates are ordered by last edit, which can be later than the merge.
      if (entries.length === limit && pr.updated_at < entries.at(-1).merged) break
      const prefs = preferences(pr)
      const entry = noteFor(pr, prefs)
      if (!entry || seen.has(pr.number)) continue
      seen.add(pr.number)
      if (!highlights.has(pr.number) && !prefs.note && !prefs.forced) {
        let visible = false
        for (let n = 1; ; n++) {
          const files = await get(`pulls/${pr.number}/files?per_page=100&page=${n}`)
          if (files.some(file => !internalFiles.some(pattern => pattern.test(file.filename)))) {
            visible = true
            break
          }
          if (files.length < 100) break
        }
        if (!visible) continue
      }
      entries.push(entry)
      entries.sort((a, b) => b.merged.localeCompare(a.merged) || b.number - a.number)
      entries.splice(limit)
    }
    if (prs.length < 100 || (entries.length === limit && prs.at(-1).updated_at < entries.at(-1).merged)) break
  }
  if (!valid(entries)) throw new Error('Refusing to replace the changelog with an empty or malformed feed')
  return entries
}
