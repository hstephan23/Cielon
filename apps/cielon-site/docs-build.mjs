#!/usr/bin/env node
// Compiles docs/guides/*.md into static HTML pages and search-index.json under
// apps/cielon-site/docs/. Zero external dependencies so CI and contributors can
// regenerate or verify (`--check`) with plain Node.js 22+.

import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const SITE_ORIGIN = 'https://cielon.dev'
const REPO_URL = 'https://github.com/hstephan23/Cielon'
const siteDir = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(siteDir, '../..')
const guidesDir = path.join(repoRoot, 'docs/guides')
const outDir = path.join(siteDir, 'docs')

export const DOCS_MANIFEST = [
  {
    slug: 'getting-started',
    file: 'getting-started.md',
    title: 'Getting Started',
    category: 'Start Here',
    summary: 'Editions (Community, Team, Self-Hosted, Source), Apple Silicon Mac install, building from source, and Personal Local mode.',
  },
  {
    slug: 'agents',
    file: 'agents.md',
    title: 'AI Coding Agents',
    category: 'Core Workspace',
    summary: '12 built-in coding agents (native & ACP), switching agents mid-thread, explicit CLI installs, ACP Registry, and multi-account slots.',
  },
  {
    slug: 'navigators',
    file: 'navigators.md',
    title: 'Navigators & Fleets',
    category: 'Core Workspace',
    summary: 'Autonomous multi-agent orchestration with Fleet Presets, Mission Board oversight, adaptive Git worktrees, cross-harness review gates, guardrails, and CLI/MCP tools.',
  },
  {
    slug: 'workspace',
    file: 'workspace.md',
    title: 'Workspace & Shortcuts',
    category: 'Core Workspace',
    summary: 'Spaces, Ribbon Horizon home, split chats (up to 6 panes), composer completions, Ghostty terminals, browser annotations, dictation, Appshots, and shortcuts.',
  },
  {
    slug: 'multiplayer',
    file: 'multiplayer.md',
    title: 'Multiplayer & Sharing',
    category: 'Collaborate',
    summary: 'Viewer-first sharing, Team Notes & Review in composer, Consented Request Control, Fork & Propose, Catch me up, and Local vs. Cloud security.',
  },
  {
    slug: 'accountless-teams',
    file: 'accountless-teams.md',
    title: 'Accountless Teams',
    category: 'Collaborate',
    summary: 'Ed25519 cryptographic identities, shareable invite links, promoting local chats, recovery keys, E2EE device pairing, and multi-edge routing.',
  },
  {
    slug: 'customization',
    file: 'customization.md',
    title: 'Customization',
    category: 'Customize',
    summary: 'Templates (v3, v2, Cielon Liquid), Safe Mode, preview consent, 19 built-in themes + VS Code import, WCAG contrast hardening, and signed plugins.',
  },
  {
    slug: 'cloud-and-usage',
    file: 'cloud-and-usage.md',
    title: 'Cloud & API Usage',
    category: 'Cloud & Costs',
    summary: 'Estimated API cost tracking, past & future cost graphs, models.dev rate fallback, Personal & Org Cloud sandboxes, and credit metering.',
  },
  {
    slug: 'cli-and-mcp',
    file: 'cli-and-mcp.md',
    title: 'CLI, MCP & Headless',
    category: 'CLI & Automation',
    summary: 'Complete cielon CLI reference, Linux headless daemon, cielon tool & cielon mcp fast-path commands, external MCP pool, and mobile companions.',
  },
  {
    slug: 'self-hosting',
    file: 'self-hosting.md',
    title: 'Self-Hosting Edge & Cloud',
    category: 'Self-Hosting',
    summary: 'Deploy a minimal AUTH_MODE=native Teams Edge or full WorkOS + Vault + Cloud stack with Boat, GCP GCE, or GCP Firecracker KVM microVMs.',
  },
]

const CATEGORIES = [
  'Start Here',
  'Core Workspace',
  'Collaborate',
  'Customize',
  'Cloud & Costs',
  'CLI & Automation',
  'Self-Hosting',
]

const GUIDE_SLUGS = new Map(DOCS_MANIFEST.map((g) => [g.file, g.slug]))

export function escapeHtml(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
}

export function slugify(text) {
  return stripInlineMarkdown(text)
    .toLowerCase()
    .replace(/['’`]/g, '')
    .replace(/[^a-z0-9\s-]/g, '')
    .trim()
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-')
}

export function stripInlineMarkdown(md) {
  return String(md)
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\*([^*]+)\*/g, '$1')
    .replace(/(^|[\s(])_([^_]+)_(?=[\s).,;:!?]|$)/g, '$1$2')
    .replace(/~~([^~]+)~~/g, '$1')
    .trim()
}

export function resolveHref(rawHref, sourceFilePath) {
  if (!rawHref) return { href: '#', external: false }
  if (/^(https?:|mailto:)/i.test(rawHref)) {
    return { href: rawHref, external: true }
  }
  if (rawHref.startsWith('#')) {
    return { href: rawHref, external: false }
  }
  const [rawPath, hash] = rawHref.split('#')
  const suffix = hash ? '#' + hash : ''

  // Link to another guide in docs/guides/
  const baseName = path.basename(rawPath)
  const resolvedAbs = path.resolve(path.dirname(sourceFilePath), rawPath)
  if (path.dirname(resolvedAbs) === guidesDir && GUIDE_SLUGS.has(baseName)) {
    return { href: `/docs/${GUIDE_SLUGS.get(baseName)}${suffix}`, external: false }
  }

  // Verify the relative repository target exists on disk so broken links fail build/tests
  if (!fs.existsSync(resolvedAbs)) {
    throw new Error(`Broken relative link "${rawHref}" in ${path.relative(repoRoot, sourceFilePath)}`)
  }
  const relFromRepo = path.relative(repoRoot, resolvedAbs).split(path.sep).join('/')
  const isDir = fs.statSync(resolvedAbs).isDirectory()
  return {
    href: `${REPO_URL}/${isDir ? 'tree' : 'blob'}/main/${relFromRepo}${suffix}`,
    external: true,
  }
}

export function renderInline(text, sourceFilePath) {
  // Replace inline code spans with opaque tokens first so bold (**... `code` ...**)
  // and links ([`code`](url)) spanning code spans parse cleanly while code contents stay verbatim.
  const codeTokens = []
  let working = String(text).replace(/`([^`]+)`/g, (_, code) => {
    const idx = codeTokens.length
    codeTokens.push(`<code>${escapeHtml(code)}</code>`)
    return `\u0000CODE${idx}\u0000`
  })

  // Extract markdown links before escaping so URLs stay intact.
  const linkTokens = []
  working = working.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, label, href) => {
    const idx = linkTokens.length
    linkTokens.push({ label, href })
    return `\u0000LINK${idx}\u0000`
  })

  working = escapeHtml(working)
  working = working.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
  working = working.replace(/\*([^*]+)\*/g, '<em>$1</em>')
  working = working.replace(/(^|[\s(])_([^_]+)_(?=[\s).,;:!?]|$)/g, '$1<em>$2</em>')

  working = working.replace(/\u0000LINK(\d+)\u0000/g, (_, idxStr) => {
    const { label, href } = linkTokens[Number(idxStr)]
    const { href: resolved, external } = resolveHref(href, sourceFilePath)
    let inner = escapeHtml(label)
    inner = inner.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    inner = inner.replace(/\*([^*]+)\*/g, '<em>$1</em>')
    inner = inner.replace(/\u0000CODE(\d+)\u0000/g, (__, cIdx) => codeTokens[Number(cIdx)])
    const attrs = external ? ' target="_blank" rel="noopener"' : ''
    return `<a href="${escapeHtml(resolved)}"${attrs}>${inner}</a>`
  })

  working = working.replace(/\u0000CODE(\d+)\u0000/g, (_, idxStr) => codeTokens[Number(idxStr)])
  return working
}

function splitTableRow(line) {
  let trimmed = line.trim()
  if (trimmed.startsWith('|')) trimmed = trimmed.slice(1)
  if (trimmed.endsWith('|')) trimmed = trimmed.slice(0, -1)
  // Support escaped \| inside table cells
  const cells = []
  let cur = ''
  for (let i = 0; i < trimmed.length; i++) {
    if (trimmed[i] === '\\' && trimmed[i + 1] === '|') {
      cur += '|'
      i++
    } else if (trimmed[i] === '|') {
      cells.push(cur.trim())
      cur = ''
    } else {
      cur += trimmed[i]
    }
  }
  cells.push(cur.trim())
  return cells
}

function isTableSeparator(line) {
  return /^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(line)
}

function tableAlignments(sepLine) {
  return splitTableRow(sepLine).map((cell) => {
    const left = cell.startsWith(':')
    const right = cell.endsWith(':')
    if (left && right) return 'center'
    if (right) return 'right'
    return 'left'
  })
}

export function renderMarkdown(markdown, sourceFilePath) {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n')
  const html = []
  const toc = []
  const sections = []
  const slugCounts = new Map()
  let title = ''
  let currentSection = { heading: '', id: '', text: [] }

  const nextSlug = (text) => {
    const base = slugify(text) || 'section'
    const count = slugCounts.get(base) || 0
    slugCounts.set(base, count + 1)
    return count === 0 ? base : `${base}-${count}`
  }

  let i = 0
  while (i < lines.length) {
    const line = lines[i]

    // Blank line
    if (!line.trim()) {
      i++
      continue
    }

    // Fenced code block
    const fence = line.match(/^```([\w-]*)\s*$/)
    if (fence) {
      const lang = fence[1] || 'text'
      const codeLines = []
      i++
      while (i < lines.length && !/^```\s*$/.test(lines[i])) {
        codeLines.push(lines[i])
        i++
      }
      i++ // skip closing fence
      const codeText = codeLines.join('\n')
      html.push(
        `<div class="code-block">` +
          `<div class="code-head"><span class="code-lang">${escapeHtml(lang)}</span>` +
          `<button type="button" class="copy-btn" aria-label="Copy code"><svg class="icon" aria-hidden="true"><use href="#copy"/></svg><span>Copy</span></button></div>` +
          `<pre><code class="language-${escapeHtml(lang)}">${escapeHtml(codeText)}</code></pre>` +
          `</div>`,
      )
      continue
    }

    // Horizontal rule
    if (/^\s*---+\s*$/.test(line)) {
      html.push('<hr>')
      i++
      continue
    }

    // Heading (# .. ####)
    const heading = line.match(/^(#{1,4})\s+(.+?)\s*$/)
    if (heading) {
      const level = heading[1].length
      const rawText = heading[2]
      const plain = stripInlineMarkdown(rawText)
      if (level === 1 && !title) {
        title = plain
        html.push(`<h1>${renderInline(rawText, sourceFilePath)}</h1>`)
      } else {
        const id = nextSlug(rawText)
        if (level === 2 || level === 3) {
          toc.push({ level, id, text: plain })
          if (currentSection.text.length || currentSection.heading) {
            sections.push(currentSection)
          }
          currentSection = { heading: plain, id, text: [] }
        }
        html.push(
          `<h${level} id="${escapeHtml(id)}">${renderInline(rawText, sourceFilePath)}` +
            `<a class="heading-anchor" href="#${escapeHtml(id)}" aria-label="Link to ${escapeHtml(plain)}">#</a></h${level}>`,
        )
      }
      i++
      continue
    }

    // Blockquote or GitHub callout (> [!NOTE] ...)
    if (/^\s*>\s?/.test(line)) {
      const qLines = []
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        qLines.push(lines[i].replace(/^\s*>\s?/, ''))
        i++
      }
      const alertMatch = qLines[0]?.match(/^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*$/i)
      if (alertMatch) {
        const kind = alertMatch[1].toLowerCase()
        const bodyLines = qLines.slice(1)
        const paras = splitParagraphs(bodyLines)
        currentSection.text.push(...paras.map(stripInlineMarkdown))
        const label = kind[0].toUpperCase() + kind.slice(1)
        html.push(
          `<aside class="callout callout-${kind}" role="note">` +
            `<div class="callout-title">${escapeHtml(label)}</div>` +
            paras.map((p) => `<p>${renderInline(p, sourceFilePath)}</p>`).join('') +
            `</aside>`,
        )
      } else {
        const paras = splitParagraphs(qLines)
        currentSection.text.push(...paras.map(stripInlineMarkdown))
        html.push(`<blockquote>${paras.map((p) => `<p>${renderInline(p, sourceFilePath)}</p>`).join('')}</blockquote>`)
      }
      continue
    }

    // GFM Table
    if (line.includes('|') && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
      const headers = splitTableRow(line)
      const aligns = tableAlignments(lines[i + 1])
      i += 2
      const rows = []
      while (i < lines.length && lines[i].trim() && lines[i].includes('|')) {
        rows.push(splitTableRow(lines[i]))
        i++
      }
      currentSection.text.push(
        ...headers.map(stripInlineMarkdown),
        ...rows.flat().map(stripInlineMarkdown),
      )
      const thHtml = headers
        .map((cell, idx) => {
          const style = aligns[idx] && aligns[idx] !== 'left' ? ` style="text-align:${aligns[idx]}"` : ''
          return `<th${style}>${renderInline(cell, sourceFilePath)}</th>`
        })
        .join('')
      const bodyHtml = rows
        .map(
          (row) =>
            '<tr>' +
            headers
              .map((header, idx) => {
                const style = aligns[idx] && aligns[idx] !== 'left' ? ` style="text-align:${aligns[idx]}"` : ''
                const label = escapeHtml(stripInlineMarkdown(header))
                return `<td data-label="${label}"${style}>${renderInline(row[idx] ?? '', sourceFilePath)}</td>`
              })
              .join('') +
            '</tr>',
        )
        .join('')
      html.push(
        `<div class="table-wrap"><table><thead><tr>${thHtml}</tr></thead><tbody>${bodyHtml}</tbody></table></div>`,
      )
      continue
    }

    // Lists (unordered or ordered, supporting 1 level of nested sub-items and continuation lines)
    if (/^(\s*)([-*]|\d+\.)\s+/.test(line)) {
      const { rendered, nextIndex, plainItems } = parseList(lines, i, sourceFilePath)
      currentSection.text.push(...plainItems)
      html.push(rendered)
      i = nextIndex
      continue
    }

    // Paragraph
    const pLines = []
    while (
      i < lines.length &&
      lines[i].trim() &&
      !/^```/.test(lines[i]) &&
      !/^#{1,4}\s+/.test(lines[i]) &&
      !/^\s*---+\s*$/.test(lines[i]) &&
      !/^\s*>\s?/.test(lines[i]) &&
      !/^(\s*)([-*]|\d+\.)\s+/.test(lines[i]) &&
      !(lines[i].includes('|') && i + 1 < lines.length && isTableSeparator(lines[i + 1]))
    ) {
      pLines.push(lines[i].trim())
      i++
    }
    const para = pLines.join(' ')
    currentSection.text.push(stripInlineMarkdown(para))
    html.push(`<p>${renderInline(para, sourceFilePath)}</p>`)
  }

  if (currentSection.text.length || currentSection.heading) {
    sections.push(currentSection)
  }

  const wordCount = sections
    .flatMap((s) => s.text)
    .join(' ')
    .split(/\s+/)
    .filter(Boolean).length
  const readMinutes = Math.max(2, Math.round(wordCount / 210))

  return {
    title,
    html: html.join('\n'),
    toc,
    sections,
    readMinutes,
  }
}

function splitParagraphs(lines) {
  const paras = []
  let buf = []
  for (const l of lines) {
    if (!l.trim()) {
      if (buf.length) {
        paras.push(buf.join(' '))
        buf = []
      }
    } else {
      buf.push(l.trim())
    }
  }
  if (buf.length) paras.push(buf.join(' '))
  return paras
}

function parseList(lines, startIndex, sourceFilePath) {
  const firstMatch = lines[startIndex].match(/^(\s*)([-*]|\d+\.)\s+(.*)$/)
  const baseIndent = firstMatch[1].length
  const ordered = /\d+\./.test(firstMatch[2])
  const tag = ordered ? 'ol' : 'ul'
  const items = []
  const plainItems = []
  let i = startIndex

  while (i < lines.length) {
    const line = lines[i]
    if (!line.trim()) {
      // Check if next non-empty line continues this list at the same or deeper indent
      let peek = i + 1
      while (peek < lines.length && !lines[peek].trim()) peek++
      if (peek < lines.length && /^(\s*)([-*]|\d+\.)\s+/.test(lines[peek])) {
        const m = lines[peek].match(/^(\s*)([-*]|\d+\.)\s+/)
        if (m[1].length >= baseIndent && (m[1].length > baseIndent || /\d+\./.test(m[2]) === ordered)) {
          i = peek
          continue
        }
      }
      break
    }

    const match = line.match(/^(\s*)([-*]|\d+\.)\s+(.*)$/)
    if (!match) break
    const indent = match[1].length
    const itemOrdered = /\d+\./.test(match[2])
    if (indent < baseIndent) break
    if (indent > baseIndent) {
      // Nested list attached to previous item
      const nested = parseList(lines, i, sourceFilePath)
      plainItems.push(...nested.plainItems)
      if (items.length) {
        items[items.length - 1] += nested.rendered
      }
      i = nested.nextIndex
      continue
    }
    if (itemOrdered !== ordered) break

    const chunks = [{ kind: 'text', value: match[3].trim() }]
    i++

    // Gather indented continuation lines, nested lists, or fenced code blocks in source order
    while (i < lines.length) {
      const next = lines[i]
      if (!next.trim()) break
      const nestedFence = next.match(/^(\s+)```([\w-]*)\s*$/)
      if (nestedFence && nestedFence[1].length > baseIndent) {
        const lang = nestedFence[2] || 'text'
        const fenceIndent = nestedFence[1].length
        const codeLines = []
        i++
        while (i < lines.length && !/^\s*```\s*$/.test(lines[i])) {
          codeLines.push(lines[i].startsWith(' '.repeat(fenceIndent)) ? lines[i].slice(fenceIndent) : lines[i].trimStart())
          i++
        }
        i++
        chunks.push({
          kind: 'html',
          value:
            `<div class="code-block">` +
            `<div class="code-head"><span class="code-lang">${escapeHtml(lang)}</span>` +
            `<button type="button" class="copy-btn" aria-label="Copy code"><svg class="icon" aria-hidden="true"><use href="#copy"/></svg><span>Copy</span></button></div>` +
            `<pre><code class="language-${escapeHtml(lang)}">${escapeHtml(codeLines.join('\n'))}</code></pre>` +
            `</div>`,
        })
        continue
      }
      const nextList = next.match(/^(\s*)([-*]|\d+\.)\s+/)
      if (nextList) {
        if (nextList[1].length > baseIndent) {
          const nested = parseList(lines, i, sourceFilePath)
          plainItems.push(...nested.plainItems)
          chunks.push({ kind: 'html', value: nested.rendered })
          i = nested.nextIndex
          continue
        }
        break
      }
      if (/^\s+/.test(next)) {
        const prev = chunks[chunks.length - 1]
        if (prev && prev.kind === 'text') {
          prev.value += ' ' + next.trim()
        } else {
          chunks.push({ kind: 'para', value: next.trim() })
        }
        i++
        continue
      }
      break
    }

    const renderedChunks = chunks.map((c) => {
      if (c.kind === 'text') {
        plainItems.push(stripInlineMarkdown(c.value))
        return renderInline(c.value, sourceFilePath)
      }
      if (c.kind === 'para') {
        plainItems.push(stripInlineMarkdown(c.value))
        return `<p>${renderInline(c.value, sourceFilePath)}</p>`
      }
      return c.value
    })
    items.push(renderedChunks.join(''))
  }

  return {
    rendered: `<${tag}>${items.map((item) => `<li>${item}</li>`).join('')}</${tag}>`,
    nextIndex: i,
    plainItems,
  }
}

const SVG_SPRITE = `<svg class="symbols" aria-hidden="true" xmlns="http://www.w3.org/2000/svg">
    <symbol id="search" viewBox="0 0 24 24"><circle cx="10" cy="10" r="6.6"/><path d="m15 15 6 6"/></symbol>
    <symbol id="close" viewBox="0 0 24 24"><path d="m5 5 14 14M5 19 19 5"/></symbol>
    <symbol id="menu-icon" viewBox="0 0 24 24"><path d="M4 7h16M4 12h16M4 17h16"/></symbol>
    <symbol id="arrow" viewBox="0 0 24 24"><path d="M4 12h16m-7-7 7 7-7 7"/></symbol>
    <symbol id="external" viewBox="0 0 24 24"><path d="M5 19 19 5M6 5h13v13"/></symbol>
    <symbol id="copy" viewBox="0 0 24 24"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></symbol>
    <symbol id="check" viewBox="0 0 24 24"><path d="m4 12 5 5 11-11"/></symbol>
    <symbol id="switch" viewBox="0 0 24 24"><path d="m7 10 5-5 5 5M7 14l5 5 5-5"/></symbol>
    <symbol id="edit" viewBox="0 0 24 24"><path d="M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/></symbol>
  </svg>`

const THEME_DOCK = `<div class="theme-dock" aria-label="Website appearance" role="region">
    <div id="docs-theme-menu" class="theme-menu" role="group" aria-label="Choose a theme" hidden>
      <button type="button" data-theme-choice="sunset" aria-pressed="true"><span class="swatch sunset"></span>Sunset<svg class="icon check" aria-hidden="true"><use href="#check"/></svg></button>
      <button type="button" data-theme-choice="midnight" aria-pressed="false"><span class="swatch midnight"></span>Midnight<svg class="icon check" aria-hidden="true"><use href="#check"/></svg></button>
      <button type="button" data-theme-choice="daylight" aria-pressed="false"><span class="swatch daylight"></span>Daylight<svg class="icon check" aria-hidden="true"><use href="#check"/></svg></button>
      <button type="button" data-theme-choice="obsidian" aria-pressed="false"><span class="swatch obsidian"></span>Obsidian<svg class="icon check" aria-hidden="true"><use href="#check"/></svg></button>
    </div>
    <button type="button" id="docs-theme-toggle" class="theme-pill" aria-expanded="false" aria-controls="docs-theme-menu">
      <span class="swatch sunset"></span><span class="theme-label">Sunset</span><svg class="icon" aria-hidden="true"><use href="#switch"/></svg>
    </button>
  </div>`

const SEARCH_DIALOG = `<dialog id="docs-search" aria-label="Search Cielon documentation">
    <div class="search-bar">
      <svg class="icon" aria-hidden="true"><use href="#search"/></svg>
      <input type="search" autocomplete="off" placeholder="Search guides, commands, settings…" aria-label="Search documentation">
      <button type="button" class="search-close" aria-label="Close search"><svg class="icon" aria-hidden="true"><use href="#close"/></svg></button>
    </div>
    <ul class="search-results" role="listbox" aria-label="Search results"></ul>
    <p class="search-empty" hidden>No matching pages or sections. Try “agents”, “request control”, or “self-hosting”.</p>
    <div class="search-foot"><span>↑ ↓ Navigate</span><span>↵ Open</span><span>Esc Close</span></div>
  </dialog>`

function renderHeader(showDrawerToggle) {
  return `<header class="mast">
    <div class="mast-inner">
      <div class="mast-left">
        ${showDrawerToggle ? `<button type="button" id="drawer-toggle" class="drawer-toggle" aria-controls="docs-sidebar" aria-expanded="false" aria-label="Toggle documentation navigation"><svg class="icon" aria-hidden="true"><use href="#menu-icon"/></svg></button>` : ''}
        <a href="/" class="brand" aria-label="Cielon home"><img src="/assets/cielon-logo-256.png" width="32" height="32" alt="">Cielon</a>
        <span class="brand-sep" aria-hidden="true"></span>
        <a href="/docs" class="brand-sub">Docs</a>
        <nav class="mast-nav" aria-label="Primary">
          <a href="/docs" aria-current="page">Guides</a>
          <a href="/community">Community</a>
          <a href="/changelog">Changelog</a>
          <a href="${REPO_URL}/blob/main/ARCHITECTURE.md" target="_blank" rel="noopener">Architecture</a>
        </nav>
      </div>
      <div class="mast-tools">
        <button type="button" class="search-btn" data-open-search aria-label="Search docs" aria-keyshortcuts="Meta+K Control+K /">
          <svg class="icon" aria-hidden="true"><use href="#search"/></svg>
          <span class="search-label">Search docs…</span>
          <kbd>⌘ K</kbd>
        </button>
        ${THEME_DOCK}
        <a class="git-link" href="${REPO_URL}" target="_blank" rel="noopener" aria-label="Cielon on GitHub"><img src="/assets/marks/github.svg" width="19" height="19" alt=""></a>
        <a class="button primary" href="/community">Install Mac <svg class="icon" aria-hidden="true"><use href="#arrow"/></svg></a>
      </div>
    </div>
  </header>`
}

function renderSidebar(activeSlug) {
  const groups = CATEGORIES.map((cat) => {
    const pages = DOCS_MANIFEST.filter((p) => p.category === cat)
    if (!pages.length) return ''
    return `<div class="sidebar-group">
      <div class="sidebar-heading">${escapeHtml(cat)}</div>
      <ul>${pages
        .map(
          (p) =>
            `<li><a href="/docs/${escapeHtml(p.slug)}"${p.slug === activeSlug ? ' aria-current="page"' : ''}>${escapeHtml(p.title)}</a></li>`,
        )
        .join('')}</ul>
    </div>`
  }).join('')

  return `<aside id="docs-sidebar" class="sidebar" aria-label="Documentation navigation">
    <div class="sidebar-group">
      <ul><li><a href="/docs"${activeSlug === '' ? ' aria-current="page"' : ''}>Overview</a></li></ul>
    </div>
    ${groups}
    <div class="sidebar-divider" aria-hidden="true"></div>
    <div class="sidebar-group">
      <div class="sidebar-heading">Engineering & Source</div>
      <ul>
        <li><a href="${REPO_URL}/blob/main/docs/README.md" target="_blank" rel="noopener">Full Repo Docs Index</a></li>
        <li><a href="${REPO_URL}/blob/main/ARCHITECTURE.md" target="_blank" rel="noopener">Architecture</a></li>
        <li><a href="${REPO_URL}/blob/main/CONTRIBUTORS.md" target="_blank" rel="noopener">Contributing</a></li>
        <li><a href="${REPO_URL}/blob/main/apps/zgx/docs/plugins.md" target="_blank" rel="noopener">Plugin API Spec</a></li>
        <li><a href="${REPO_URL}/blob/main/apps/zgx/docs/templates.md" target="_blank" rel="noopener">Template Spec</a></li>
      </ul>
    </div>
  </aside>`
}

function renderFooter() {
  return `<footer class="site-foot">
    <div class="site-foot-inner">
      <a href="/" class="brand"><img src="/assets/cielon-logo-256.png" width="30" height="30" alt="">Cielon</a>
      <a href="/docs">Documentation</a>
      <a href="/community">Community for Mac</a>
      <a href="${REPO_URL}" target="_blank" rel="noopener">GitHub</a>
      <a href="${REPO_URL}/blob/main/LICENSE" target="_blank" rel="noopener">MIT License</a>
    </div>
  </footer>`
}

function renderDocPage(entry, rendered, index) {
  const prev = index > 0 ? DOCS_MANIFEST[index - 1] : null
  const next = index < DOCS_MANIFEST.length - 1 ? DOCS_MANIFEST[index + 1] : null
  const canonical = `${SITE_ORIGIN}/docs/${entry.slug}`
  const editUrl = `${REPO_URL}/blob/main/docs/guides/${entry.file}`

  const tocHtml = rendered.toc.length
    ? `<aside class="toc" aria-label="On this page">
        <div class="toc-title">On this page</div>
        <ul>${rendered.toc
          .map(
            (h) =>
              `<li class="toc-h${h.level}"><a href="#${escapeHtml(h.id)}">${escapeHtml(h.text)}</a></li>`,
          )
          .join('')}</ul>
      </aside>`
    : `<aside class="toc" aria-hidden="true"></aside>`

  const pagerHtml = `<nav class="pager" aria-label="Adjacent guides">
    ${
      prev
        ? `<a class="pager-card prev" href="/docs/${escapeHtml(prev.slug)}"><span>← Previous</span><strong>${escapeHtml(prev.title)}</strong></a>`
        : '<div></div>'
    }
    ${
      next
        ? `<a class="pager-card next" href="/docs/${escapeHtml(next.slug)}"><span>Next →</span><strong>${escapeHtml(next.title)}</strong></a>`
        : '<div></div>'
    }
  </nav>`

  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escapeHtml(entry.title)} · Cielon Docs</title>
  <meta name="description" content="${escapeHtml(entry.summary)}">
  <meta name="theme-color" content="#0e0e15">
  <link rel="canonical" href="${escapeHtml(canonical)}">
  <meta property="og:title" content="${escapeHtml(entry.title)} · Cielon Docs">
  <meta property="og:description" content="${escapeHtml(entry.summary)}">
  <meta property="og:type" content="article">
  <meta property="og:url" content="${escapeHtml(canonical)}">
  <meta property="og:image" content="${SITE_ORIGIN}/assets/social.jpg">
  <link rel="icon" href="/assets/cielon-favicon.png" type="image/png">
  <script src="/appearance.js"></script>
  <link rel="stylesheet" href="/docs/docs.css">
  <script src="/docs/docs.js" defer></script>
</head>
<body>
  ${SVG_SPRITE}
  <a class="skip" href="#content">Skip to content</a>
  ${renderHeader(true)}
  <div id="drawer-backdrop" class="drawer-backdrop" hidden></div>
  <div class="docs-shell">
    ${renderSidebar(entry.slug)}
    <main id="content" class="doc-main">
      <div class="doc-eyebrow">
        <span>${escapeHtml(entry.category)}</span>
        <span class="dot" aria-hidden="true">·</span>
        <span class="read-time">${rendered.readMinutes} min read</span>
      </div>
      <article class="prose">
        ${rendered.html}
      </article>
      <div class="doc-meta-foot">
        <a href="${escapeHtml(editUrl)}" target="_blank" rel="noopener"><svg class="icon" aria-hidden="true"><use href="#edit"/></svg> Edit this page on GitHub</a>
        <a href="${REPO_URL}/issues" target="_blank" rel="noopener">Report a doc issue <svg class="icon" aria-hidden="true"><use href="#external"/></svg></a>
      </div>
      ${pagerHtml}
    </main>
    ${tocHtml}
  </div>
  ${renderFooter()}
  ${SEARCH_DIALOG}
</body>
</html>
`
}

function renderHubPage() {
  const sectionsHtml = CATEGORIES.map((cat) => {
    const pages = DOCS_MANIFEST.filter((p) => p.category === cat)
    if (!pages.length) return ''
    return `<section class="hub-section" aria-labelledby="cat-${escapeHtml(slugify(cat))}">
      <div class="hub-section-head">
        <h2 id="cat-${escapeHtml(slugify(cat))}">${escapeHtml(cat)}</h2>
      </div>
      <div class="hub-grid">
        ${pages
          .map(
            (p) => `<a class="hub-card" href="/docs/${escapeHtml(p.slug)}">
          <div class="hub-card-top"><span class="hub-card-tag">${escapeHtml(p.category)}</span></div>
          <h3>${escapeHtml(p.title)}</h3>
          <p>${escapeHtml(p.summary)}</p>
          <span class="hub-card-foot">Read guide <svg class="icon" aria-hidden="true"><use href="#arrow"/></svg></span>
        </a>`,
          )
          .join('\n        ')}
      </div>
    </section>`
  }).join('\n')

  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Documentation · Cielon</title>
  <meta name="description" content="Official guides for Cielon: install Community for Mac, drive 12+ AI coding agents, share sessions safely, create accountless teams, customize Liquid & themes, and self-host Edge and Firecracker Cloud.">
  <meta name="theme-color" content="#0e0e15">
  <link rel="canonical" href="${SITE_ORIGIN}/docs">
  <meta property="og:title" content="Documentation · Cielon">
  <meta property="og:description" content="Everything you need to install, collaborate with, customize, and self-host Cielon.">
  <meta property="og:type" content="website">
  <meta property="og:url" content="${SITE_ORIGIN}/docs">
  <meta property="og:image" content="${SITE_ORIGIN}/assets/social.jpg">
  <link rel="icon" href="/assets/cielon-favicon.png" type="image/png">
  <link rel="preload" as="image" href="/assets/sky.webp">
  <script src="/appearance.js"></script>
  <link rel="stylesheet" href="/docs/docs.css">
  <script src="/docs/docs.js" defer></script>
</head>
<body>
  ${SVG_SPRITE}
  <a class="skip" href="#content">Skip to content</a>
  ${renderHeader(false)}
  <section class="hub-hero" aria-labelledby="hub-title">
    <div class="hub-horizon" aria-hidden="true"><img src="/assets/sky.webp" width="1900" height="828" alt=""></div>
    <div class="hub-wrap">
      <span class="hub-kicker">Cielon Documentation</span>
      <h1 id="hub-title">Build together, locally or across your team.</h1>
      <p>Learn how to install Cielon Community, connect your coding agents, collaborate safely with Viewers and Request Control, create accountless Ed25519 teams, and self-host Edge or Firecracker Cloud.</p>
      <div class="hub-actions">
        <a class="button primary" href="/docs/getting-started">Start with Getting Started <svg class="icon" aria-hidden="true"><use href="#arrow"/></svg></a>
        <button type="button" class="button glass" data-open-search><svg class="icon" aria-hidden="true"><use href="#search"/></svg> Search docs (⌘ K)</button>
        <a class="button glass" href="/docs/self-hosting">Self-Host Edge</a>
      </div>
    </div>
  </section>
  <main id="content" class="hub-body">
    <div class="hub-wrap">
      ${sectionsHtml}
      <section class="hub-section" aria-labelledby="cat-engineering">
        <div class="hub-section-head">
          <h2 id="cat-engineering">Engineering &amp; Reference on GitHub</h2>
        </div>
        <div class="hub-grid">
          <a class="hub-card" href="${REPO_URL}/blob/main/ARCHITECTURE.md" target="_blank" rel="noopener">
            <div class="hub-card-top"><span class="hub-card-tag">Architecture</span></div>
            <h3>System Architecture</h3>
            <p>Topology, local-first workspace profiles, Loro CRDT data model, Rust crate map, Durable Objects, and Cloud Vault design.</p>
            <span class="hub-card-foot">View on GitHub <svg class="icon" aria-hidden="true"><use href="#external"/></svg></span>
          </a>
          <a class="hub-card" href="${REPO_URL}/blob/main/apps/zgx/docs/plugins.md" target="_blank" rel="noopener">
            <div class="hub-card-top"><span class="hub-card-tag">Extensions</span></div>
            <h3>Plugin &amp; Template Specs</h3>
            <p>Author hot-reloading Luau templates, signed .cielon-plugin bundles (with .zeron-plugin compatibility), headless plugin services, and custom themes via MCP.</p>
            <span class="hub-card-foot">View on GitHub <svg class="icon" aria-hidden="true"><use href="#external"/></svg></span>
          </a>
          <a class="hub-card" href="${REPO_URL}/blob/main/CONTRIBUTORS.md" target="_blank" rel="noopener">
            <div class="hub-card-top"><span class="hub-card-tag">Open Source</span></div>
            <h3>Contributing Guide</h3>
            <p>Platform setup, test suites, cross-version wire compatibility rules, design system rules, and pull request checklist.</p>
            <span class="hub-card-foot">View on GitHub <svg class="icon" aria-hidden="true"><use href="#external"/></svg></span>
          </a>
        </div>
      </section>
    </div>
  </main>
  ${renderFooter()}
  ${SEARCH_DIALOG}
</body>
</html>
`
}

export function buildDocsOutputs() {
  const outputs = new Map()
  const searchIndex = []

  outputs.set('index.html', renderHubPage())

  DOCS_MANIFEST.forEach((entry, idx) => {
    const srcPath = path.join(guidesDir, entry.file)
    const raw = fs.readFileSync(srcPath, 'utf8')
    const rendered = renderMarkdown(raw, srcPath)
    const html = renderDocPage(entry, rendered, idx)
    outputs.set(`${entry.slug}/index.html`, html)

    searchIndex.push({
      title: entry.title,
      section: '',
      category: entry.category,
      url: `/docs/${entry.slug}`,
      snippet: entry.summary,
      text: rendered.sections.flatMap((s) => s.text).join(' ').slice(0, 1200),
    })

    for (const sec of rendered.sections) {
      if (!sec.heading || !sec.id) continue
      const joined = sec.text.join(' ').replace(/\s+/g, ' ').trim()
      searchIndex.push({
        title: entry.title,
        section: sec.heading,
        category: entry.category,
        url: `/docs/${entry.slug}#${sec.id}`,
        snippet: joined.slice(0, 160) + (joined.length > 160 ? '…' : ''),
        text: joined.slice(0, 600),
      })
    }
  })

  outputs.set('search-index.json', JSON.stringify(searchIndex, null, 2) + '\n')
  return outputs
}

function main() {
  const checkMode = process.argv.includes('--check')
  const outputs = buildDocsOutputs()
  const stale = []

  for (const [relPath, content] of outputs) {
    const targetPath = path.join(outDir, relPath)
    if (checkMode) {
      const existing = fs.existsSync(targetPath) ? fs.readFileSync(targetPath, 'utf8') : null
      if (existing !== content) stale.push(relPath)
    } else {
      fs.mkdirSync(path.dirname(targetPath), { recursive: true })
      fs.writeFileSync(targetPath, content)
    }
  }

  if (checkMode) {
    if (stale.length) {
      console.error('Generated docs are out of sync with docs/guides/*.md:\n  ' + stale.join('\n  '))
      console.error('Run: node apps/cielon-site/docs-build.mjs')
      process.exit(1)
    }
    console.log(`Docs up to date (${outputs.size} generated files verified).`)
  } else {
    console.log(`Built ${outputs.size} docs files into ${path.relative(repoRoot, outDir)}/.`)
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main()
}
