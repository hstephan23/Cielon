// Shared by the GitHub job and the site. The feed carries plain text and
// validated release tags only. No markup, destinations or styles come from
// release notes or commit messages.
export const categories = ['Features', 'Improvements', 'Fixes']
export const limit = 10
export const maxNotes = 6
export const feedKey = 'changelog:v2'
export const endpoint = '/api/changelog'
export const repo = 'hstephan23/Cielon'
export const tagPattern = /^(?:community-)?v((?:0|[1-9]\d{0,4})\.(?:0|[1-9]\d{0,4})\.(?:0|[1-9]\d{0,4}))$/

const clean = (text, max) => typeof text === 'string' && text.length > 0 &&
  text.length <= max && !/[\u0000-\u001f\u007f]/.test(text) && text.trim() === text

export function valid(entries) {
  return Array.isArray(entries) && entries.length > 0 && entries.length <= limit &&
    new Set(entries.map(entry => entry?.tag)).size === entries.length &&
    entries.every((entry, index) => {
      if (!entry || typeof entry !== 'object') return false
      const tagMatch = typeof entry.tag === 'string' ? entry.tag.match(tagPattern) : null
      if (!tagMatch || entry.version !== tagMatch[1]) return false
      if (!categories.includes(entry.category)) return false
      if (!clean(entry.title, 80)) return false
      if (typeof entry.summary !== 'string' || (entry.summary.length > 0 && !clean(entry.summary, 220))) return false
      if (!Array.isArray(entry.notes) || entry.notes.length > maxNotes ||
        !entry.notes.every(note => clean(note, 180))) return false
      if (!entry.summary.length && !entry.notes.length) return false
      return typeof entry.published === 'string' &&
        /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(entry.published) &&
        Number.isFinite(Date.parse(entry.published)) &&
        (!index || entry.published <= entries[index - 1].published)
    })
}

const date = new Intl.DateTimeFormat('en-US', {
  timeZone: 'America/Boise', year: 'numeric', month: 'short', day: 'numeric',
})
const isoDay = new Intl.DateTimeFormat('sv-SE', {
  timeZone: 'America/Boise', year: 'numeric', month: '2-digit', day: '2-digit',
})
const escape = text => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
  .replaceAll('"', '&quot;').replaceAll("'", '&#39;')

export function render(entries) {
  if (!valid(entries)) throw new Error('Invalid changelog')
  return entries.map(({ tag, published, category, title, summary, notes }) => {
    const when = new Date(published)
    const parts = [
      `        <li>`,
      `          <div><time datetime="${isoDay.format(when)}">${date.format(when)}</time><span>${category}</span></div>`,
      `          <h3><a href="https://github.com/${repo}/releases/tag/${tag}">${escape(title)} <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a></h3>`,
    ]
    if (summary) parts.push(`          <p>${escape(summary)}</p>`)
    if (notes.length) {
      parts.push(`          <ul class="release-notes">`)
      for (const note of notes) parts.push(`            <li>${escape(note)}</li>`)
      parts.push(`          </ul>`)
    }
    parts.push(`        </li>`)
    return parts.join('\n')
  }).join('\n')
}
