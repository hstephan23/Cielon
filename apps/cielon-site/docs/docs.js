;(() => {
  const one = (sel, scope = document) => scope.querySelector(sel)
  const all = (sel, scope = document) => [...scope.querySelectorAll(sel)]
  const root = document.documentElement

  // Theme selector synced with cielon.dev homepage & /community via localStorage('cielon-theme')
  const themeBtn = one('#docs-theme-toggle')
  const themeMenu = one('#docs-theme-menu')
  const themeChoices = all('[data-theme-choice]')
  const themeLabels = {
    sunset: 'Sunset',
    midnight: 'Midnight',
    daylight: 'Daylight',
    obsidian: 'Obsidian',
  }

  function applyTheme(key, persist = true) {
    if (!themeLabels[key]) key = 'sunset'
    root.dataset.theme = key
    themeChoices.forEach((btn) => btn.setAttribute('aria-pressed', String(btn.dataset.themeChoice === key)))
    if (themeBtn) {
      const swatch = one('.swatch', themeBtn)
      const label = one('.theme-label', themeBtn)
      if (swatch) swatch.className = 'swatch ' + key
      if (label) label.textContent = themeLabels[key]
      themeBtn.setAttribute('aria-label', 'Choose theme, currently ' + themeLabels[key])
    }
    const meta = one('meta[name="theme-color"]')
    if (meta) {
      const night = getComputedStyle(root).getPropertyValue('--night').trim()
      if (night) meta.content = night
    }
    if (persist) {
      try { localStorage.setItem('cielon-theme', key) } catch {}
    }
  }

  function toggleThemeMenu(open) {
    if (!themeMenu || !themeBtn) return
    themeMenu.hidden = !open
    themeBtn.setAttribute('aria-expanded', String(open))
    if (open) one('[aria-pressed="true"]', themeMenu).focus({ preventScroll: true })
  }

  if (themeBtn && themeMenu) {
    themeBtn.addEventListener('click', () => toggleThemeMenu(themeMenu.hidden))
    themeChoices.forEach((btn) => {
      btn.addEventListener('click', () => {
        applyTheme(btn.dataset.themeChoice, true)
        toggleThemeMenu(false)
        themeBtn.focus({ preventScroll: true })
      })
    })
    document.addEventListener('click', (e) => {
      if (!e.target.closest('.theme-dock')) toggleThemeMenu(false)
    })
    document.addEventListener('focusin', (e) => {
      if (!e.target.closest('.theme-dock')) toggleThemeMenu(false)
    })
  }
  applyTheme(root.dataset.theme || 'sunset', false)

  // Mobile sidebar drawer
  const sidebar = one('#docs-sidebar')
  const drawerBtn = one('#drawer-toggle')
  const backdrop = one('#drawer-backdrop')

  function setDrawer(open) {
    if (!sidebar || !drawerBtn) return
    sidebar.classList.toggle('open', open)
    drawerBtn.setAttribute('aria-expanded', String(open))
    one('use', drawerBtn).setAttribute('href', open ? '#close' : '#menu-icon')
    if (backdrop) backdrop.hidden = !open
  }

  if (drawerBtn && sidebar) {
    drawerBtn.addEventListener('click', () => setDrawer(!sidebar.classList.contains('open')))
    matchMedia('(max-width: 860px)').addEventListener('change', () => setDrawer(false))
    one('.mast').addEventListener('click', (e) => {
      if (!drawerBtn.contains(e.target)) setDrawer(false)
    })
    if (backdrop) backdrop.addEventListener('click', () => setDrawer(false))
    sidebar.addEventListener('click', (e) => {
      if (e.target.closest('a')) setDrawer(false)
    })
  }

  // Copy buttons on fenced code blocks
  all('.copy-btn').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const pre = btn.closest('.code-block')?.querySelector('pre code')
      if (!pre) return
      const text = pre.textContent || ''
      try {
        await navigator.clipboard.writeText(text)
      } catch {
        const ta = document.createElement('textarea')
        ta.value = text
        ta.style.position = 'fixed'
        ta.style.opacity = '0'
        document.body.append(ta)
        ta.select()
        document.execCommand('copy')
        ta.remove()
      }
      const label = one('span', btn)
      const prev = label ? label.textContent : ''
      btn.classList.add('copied')
      if (label) label.textContent = 'Copied'
      setTimeout(() => {
        btn.classList.remove('copied')
        if (label) label.textContent = prev || 'Copy'
      }, 1600)
    })
  })

  // Scroll-spy for right-hand "On this page" TOC
  const tocLinks = all('.toc a[href^="#"]')
  if (tocLinks.length) {
    const targets = tocLinks
      .map((a) => ({ link: a, el: document.getElementById(a.getAttribute('href').slice(1)) }))
      .filter((x) => x.el)
    if (targets.length) {
      let ticking = false
      const updateActive = () => {
        ticking = false
        const y = window.scrollY + 110
        let current = targets[0]
        for (const item of targets) {
          if (item.el.offsetTop <= y) current = item
        }
        tocLinks.forEach((a) => a.classList.toggle('active', a === current.link))
      }
      window.addEventListener('scroll', () => {
        if (!ticking) {
          ticking = true
          requestAnimationFrame(updateActive)
        }
      }, { passive: true })
      updateActive()
    }
  }

  // Instant full-text docs search dialog (Cmd/Ctrl+K or /)
  const dialog = one('#docs-search')
  const input = dialog ? one('input', dialog) : null
  const resultsEl = dialog ? one('.search-results', dialog) : null
  const emptyEl = dialog ? one('.search-empty', dialog) : null
  const closeBtn = dialog ? one('.search-close', dialog) : null
  let indexPromise = null
  let items = []
  let active = 0

  function loadIndex() {
    if (!indexPromise) {
      indexPromise = fetch('/docs/search-index.json')
        .then((res) => (res.ok ? res.json() : []))
        .catch(() => [])
    }
    return indexPromise
  }

  function scoreItem(entry, words) {
    const title = (entry.title || '').toLowerCase()
    const section = (entry.section || '').toLowerCase()
    const category = (entry.category || '').toLowerCase()
    const text = (entry.text || '').toLowerCase()
    let score = 0
    for (const w of words) {
      if (title.includes(w)) score += 12
      else if (section.includes(w)) score += 9
      else if (category.includes(w)) score += 5
      else if (text.includes(w)) score += 2
      else return 0
    }
    return score
  }

  function setSelected(idx) {
    active = idx
    const rows = all('li', resultsEl)
    rows.forEach((li, i) => li.setAttribute('aria-selected', String(i === idx)))
    if (rows[idx]) rows[idx].scrollIntoView({ block: 'nearest' })
  }

  async function renderResults() {
    if (!resultsEl || !input) return
    const data = await loadIndex()
    const q = input.value.trim().toLowerCase()
    if (!q) {
      items = data.filter((e) => !e.section).slice(0, 10)
    } else {
      const words = q.split(/\s+/).filter(Boolean)
      items = data
        .map((entry) => ({ entry, score: scoreItem(entry, words) }))
        .filter((r) => r.score > 0)
        .sort((a, b) => b.score - a.score)
        .slice(0, 14)
        .map((r) => r.entry)
    }
    resultsEl.replaceChildren()
    items.forEach((entry, i) => {
      const li = document.createElement('li')
      li.setAttribute('role', 'option')
      li.setAttribute('aria-selected', String(i === 0))
      const a = document.createElement('a')
      a.href = entry.url
      const head = document.createElement('div')
      head.className = 'search-item-head'
      const title = document.createElement('strong')
      title.textContent = entry.section ? `${entry.title} › ${entry.section}` : entry.title
      const badge = document.createElement('small')
      badge.textContent = entry.category
      head.append(title, badge)
      a.append(head)
      if (entry.snippet) {
        const p = document.createElement('div')
        p.className = 'search-item-snippet'
        p.textContent = entry.snippet
        a.append(p)
      }
      li.addEventListener('pointermove', (e) => {
        if (e.pointerType === 'mouse' && i !== active) setSelected(i)
      })
      a.addEventListener('click', () => dialog.close())
      li.append(a)
      resultsEl.append(li)
    })
    if (emptyEl) emptyEl.hidden = items.length > 0
    setSelected(0)
  }

  function openSearch() {
    if (!dialog || !input) return
    if (dialog.open) {
      dialog.close()
      return
    }
    setDrawer(false)
    toggleThemeMenu(false)
    input.value = ''
    dialog.showModal()
    renderResults()
    input.focus()
  }

  all('[data-open-search]').forEach((btn) => btn.addEventListener('click', openSearch))
  if (closeBtn && dialog) closeBtn.addEventListener('click', () => dialog.close())
  if (dialog) {
    dialog.addEventListener('click', (e) => {
      if (e.target === dialog) dialog.close()
    })
  }
  if (input) {
    input.addEventListener('input', renderResults)
    input.addEventListener('keydown', (e) => {
      if (e.isComposing) return
      if (e.key === 'Escape') {
        e.preventDefault()
        dialog.close()
      } else if (e.key === 'ArrowDown' && items.length) {
        e.preventDefault()
        setSelected((active + 1) % items.length)
      } else if (e.key === 'ArrowUp' && items.length) {
        e.preventDefault()
        setSelected((active - 1 + items.length) % items.length)
      } else if (e.key === 'Enter' && items[active]) {
        e.preventDefault()
        const target = items[active].url
        dialog.close()
        location.href = target
      }
    })
  }

  document.addEventListener('keydown', (e) => {
    const tag = e.target?.tagName
    const editing = tag === 'INPUT' || tag === 'TEXTAREA' || e.target?.isContentEditable
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k' && !e.altKey) {
      e.preventDefault()
      if (!e.repeat) openSearch()
    } else if (e.key === '/' && !editing && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault()
      openSearch()
    } else if (e.key === 'Escape') {
      if (themeMenu && !themeMenu.hidden) themeBtn.focus({ preventScroll: true })
      if (sidebar?.classList.contains('open')) drawerBtn.focus({ preventScroll: true })
      toggleThemeMenu(false)
      setDrawer(false)
    }
  })
})()
