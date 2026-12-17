import { createHmac } from 'node:crypto'
import { collect } from './notes.mjs'
import { endpoint, render, repo } from './entries.mjs'

const headers = {
  Accept: 'application/vnd.github+json',
  'User-Agent': 'Cielon-Changelog',
}
if (process.env.GH_TOKEN) headers.Authorization = 'Bearer ' + process.env.GH_TOKEN

async function github(path) {
  const response = await fetch('https://api.github.com/repos/' + repo + '/' + path, {
    headers, redirect: 'error', signal: AbortSignal.timeout(20000),
  })
  if (!response.ok) throw new Error('Could not read merged PRs from GitHub (HTTP ' + response.status + ')')
  return response.json()
}

const notes = await collect(github)
if (process.argv[2] === '--publish') {
  const key = process.env.CIELON_CHANGELOG_KEY
  if (!key) throw new Error('Missing the site publishing key')
  const timestamp = String(Date.now())
  const body = JSON.stringify(notes)
  const signature = createHmac('sha256', key).update(timestamp + '.' + body).digest('hex')
  const response = await fetch('https://cielon.dev' + endpoint, {
    method: 'PUT', redirect: 'error', signal: AbortSignal.timeout(20000),
    headers: {
      'Content-Type': 'application/json', 'X-Cielon-Timestamp': timestamp, 'X-Cielon-Signature': signature,
    }, body,
  })
  if (!response.ok) throw new Error('Changelog publish failed (HTTP ' + response.status + ')')
  console.log('Changelog', response.status === 204 ? 'unchanged' : 'updated', notes.map(n => '#' + n.number).join(', '))
} else {
  console.log(render(notes))
}
