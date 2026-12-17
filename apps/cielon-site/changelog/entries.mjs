// Shared by the GitHub job and the site. The feed carries plain text and PR
// numbers only. No markup, destinations or styles come from a pull request.
export const categories = ['Features', 'Improvements', 'Fixes']
export const limit = 4
export const feedKey = 'changelog:v1'
export const endpoint = '/api/changelog'
export const repo = 'hstephan23/Cielon'

export function valid(entries) {
  const clean = (text, max) => typeof text === 'string' && text.length > 0 &&
    text.length <= max && !/[\u0000-\u001f\u007f]/.test(text) && text.trim() === text
  return Array.isArray(entries) && entries.length > 0 && entries.length <= limit &&
    new Set(entries.map(entry => entry?.number)).size === entries.length &&
    entries.every((entry, index) => entry &&
      Number.isSafeInteger(entry.number) && entry.number > 0 &&
      categories.includes(entry.category) && clean(entry.title, 80) && clean(entry.summary, 200) &&
      typeof entry.merged === 'string' && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(entry.merged) &&
      Number.isFinite(Date.parse(entry.merged)) && (!index || entry.merged <= entries[index - 1].merged))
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
  return entries.map(({ number, merged, category, title, summary }) => {
    const when = new Date(merged)
    return `        <li>
          <div><time datetime="${isoDay.format(when)}">${date.format(when)}</time><span>${category}</span></div>
          <h3><a href="https://github.com/${repo}/pull/${number}">${escape(title)} <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a></h3>
          <p>${escape(summary)}</p>
        </li>`
  }).join('\n')
}
