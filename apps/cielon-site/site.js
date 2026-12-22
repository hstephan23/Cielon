;(() => {
  const one = (selector, scope = document) => scope.querySelector(selector)
  const all = (selector, scope = document) => [...scope.querySelectorAll(selector)]
  const root = document.documentElement
  root.classList.add('interactive')
  if (root.classList.contains('opening')) {
    setTimeout(() => root.classList.remove('opening'), 2200)
  }

  const reduce = matchMedia('(prefers-reduced-motion: reduce)')
  const still = () => reduce.matches || root.classList.contains('paused')
  const pressed = (button, selected) => button && button.setAttribute('aria-pressed', String(selected))
  const use = (button, id) => {
    const u = button && one('use', button)
    if (u) u.setAttribute('href', '#' + id)
  }
  const save = (key, value) => {
    try {
      localStorage.setItem('cielon-' + key, value)
    } catch {}
  }

  /* ========================================================================
     Header menu & theme dock (shared across / and /changelog)
     ======================================================================== */
  const menu = one('#menu')
  const navigation = one('#navigation')
  const themeToggle = one('#theme-toggle')
  const themes = one('#themes')
  const motionToggle = one('#animation-toggle')
  const palette = one('#commands')
  const commandInput = palette ? one('input', palette) : null

  function showMenu(open) {
    if (menu) menu.setAttribute('aria-expanded', String(open))
  }
  function showThemes(open) {
    if (!themes || !themeToggle) return
    themes.hidden = !open
    themeToggle.setAttribute('aria-expanded', String(open))
    if (open) {
      const current = one('[aria-pressed="true"]', themes)
      if (current) current.focus({ preventScroll: true })
    }
  }
  if (menu) menu.addEventListener('click', () => showMenu(menu.getAttribute('aria-expanded') !== 'true'))
  if (themeToggle && themes) themeToggle.addEventListener('click', () => showThemes(themes.hidden))
  matchMedia('(max-width: 800px)').addEventListener('change', () => showMenu(false))

  document.addEventListener('click', (e) => {
    if (menu && !menu.contains(e.target)) showMenu(false)
    if (!e.target.closest('.appearance')) showThemes(false)
  })
  document.addEventListener('focusin', (e) => {
    if (menu && navigation && !navigation.contains(e.target) && e.target !== menu) showMenu(false)
    if (!e.target.closest('.appearance')) showThemes(false)
  })

  function setTheme(choice, persist = true) {
    if (!choice) return
    const key = choice.dataset.choice
    if (persist) root.classList.add('switching')
    root.dataset.theme = key
    all('[data-choice]').forEach((el) => pressed(el, el === choice))
    const nameEl = one('#theme-name')
    if (nameEl) nameEl.textContent = choice.textContent.trim()
    if (themeToggle) {
      themeToggle.setAttribute('aria-label', 'Choose theme, currently ' + choice.textContent.trim())
      const swatch = one('.swatch', themeToggle)
      if (swatch) swatch.className = 'swatch ' + key
    }
    const metaTheme = one('meta[name="theme-color"]')
    if (metaTheme) metaTheme.content = getComputedStyle(root).getPropertyValue('--night').trim()
    if (persist) {
      save('theme', key)
      requestAnimationFrame(() => requestAnimationFrame(() => root.classList.remove('switching')))
    }
  }

  all('[data-choice]').forEach((b) =>
    b.addEventListener('click', () => {
      setTheme(b)
      showThemes(false)
      if (themeToggle) themeToggle.focus({ preventScroll: true })
    }),
  )
  setTheme(one('[data-choice="' + (root.dataset.theme || 'sunset') + '"]'), false)

  /* ========================================================================
     Beat 1 — Fora Unpinned Scroll Parallax (clouds + app window tuck)
     ======================================================================== */
  const hero = one('.hero')
  const parallaxLayers = hero ? all('[data-parallax-speed]', hero) : []
  let parallaxRaf = 0

  function applyParallax() {
    parallaxRaf = 0
    if (!hero || !parallaxLayers.length) return
    if (still()) {
      for (const el of parallaxLayers) el.style.removeProperty('transform')
      return
    }
    const maxScroll = Math.max(hero.offsetHeight, 600)
    const y = Math.max(0, Math.min(window.scrollY, maxScroll))
    for (const el of parallaxLayers) {
      const speed = Number(el.dataset.parallaxSpeed) || 100
      // Keep the app within the bottom gutter and render its text on device pixels.
      const distance = el.classList.contains('hero-stage') ? Math.min(y, 600) : y
      const dy = Math.round(distance * (1 - speed / 100) * devicePixelRatio) / devicePixelRatio
      el.style.transform = dy ? `translate3d(0, ${dy}px, 0)` : ''
    }
  }

  function scheduleParallax() {
    if (!parallaxRaf && parallaxLayers.length) {
      parallaxRaf = requestAnimationFrame(applyParallax)
    }
  }

  if (parallaxLayers.length) {
    window.addEventListener('scroll', scheduleParallax, { passive: true })
    window.addEventListener('resize', scheduleParallax, { passive: true })
    applyParallax()
  }

  /* ========================================================================
     Beat 1 — Faithful Interactive Cielon Desktop App Window
     ======================================================================== */
  const appEl = one('.cielon-app')
  if (appEl) {
    let appAutoTimer = 0
    let appUserInteracted = false
    let appInView = false
    const sessionButtons = all('[data-session-btn]', appEl)
    const sessionPanels = all('[data-session-panel]', appEl)
    const topTitle = one('#app-topbar-title', appEl)
    const topIcon = one('#app-topbar-icon', appEl)
    const topPresence = one('#app-topbar-presence', appEl)
    const appStatus = one('#app-live-status', appEl)
    const composerForm = one('#app-composer-form', appEl)
    const composerInput = one('#app-composer-input', appEl)
    const composerWrap = one('.app-composer', appEl)
    const composerModelLabel = one('#app-composer-model-label', appEl)
    const composerModelMark = one('#app-composer-model-mark', appEl)
    const sentNote = one('#app-draft-sent', appEl)
    const compactSessions = matchMedia('(max-width: 860px)')

    // Offline-safe mark & captain banks (inlined by motion/build.mjs)
    const markSrc = {}
    all('[data-mark-bank] img', appEl).forEach((img) => {
      markSrc[img.dataset.markKey] = img.src
    })
    const captainBank = all('[data-captain-bank] img', appEl).map((img) => ({
      src: img.src,
      name: img.alt,
    }))
    let captainIndex = 0

    const sessionMeta = {
      checkout: {
        title: 'Checkout retries',
        iconKind: 'mark',
        mark: 'claude',
        presence: 'Viewer · 2 online',
        model: 'claude-sonnet-4',
        modelMark: 'claude',
        modelMono: false,
      },
      oauth: {
        title: 'OAuth PKCE migration',
        iconKind: 'captain',
        presence: 'Wave 2 · 2 active',
        model: 'Auto Fleet',
        modelMark: 'openai',
        modelMono: true,
      },
      release: {
        title: 'Cross-review release',
        iconKind: 'captain-fixed',
        captainIdx: 1,
        presence: 'Landed on main',
        model: 'gpt-5.4',
        modelMark: 'openai',
        modelMono: true,
      },
    }

    let activeSession = 'checkout'

    function syncTopbar(key) {
      const meta = sessionMeta[key]
      if (!meta) return
      if (topTitle) topTitle.textContent = meta.title
      if (topIcon) {
        if (meta.iconKind === 'mark') {
          topIcon.src = markSrc[meta.mark] || topIcon.src
          topIcon.className = 'app-mark'
        } else if (meta.iconKind === 'captain' && captainBank[captainIndex]) {
          topIcon.src = captainBank[captainIndex].src
          topIcon.className = 'app-captain-18'
        } else if (meta.iconKind === 'captain-fixed' && captainBank[meta.captainIdx]) {
          topIcon.src = captainBank[meta.captainIdx].src
          topIcon.className = 'app-captain-18'
        }
      }
      if (topPresence) {
        topPresence.textContent = meta.presence
      }
      if (composerModelLabel) composerModelLabel.textContent = meta.model
      if (composerModelMark && markSrc[meta.modelMark]) {
        composerModelMark.src = markSrc[meta.modelMark]
        composerModelMark.className = meta.modelMono ? 'app-mark app-mark-mono' : 'app-mark'
      }
    }

    function setSession(key, announce = false) {
      if (!sessionMeta[key]) return
      sessionMeta[activeSession].draft = composerInput.value
      activeSession = key
      sessionButtons.forEach((btn) => {
        const selected = btn.dataset.sessionBtn === key
        btn.setAttribute('aria-selected', String(selected))
        btn.tabIndex = selected ? 0 : -1
      })
      sessionPanels.forEach((panel) => {
        panel.hidden = panel.dataset.sessionPanel !== key
      })
      syncTopbar(key)
      composerInput.value = sessionMeta[key].draft || ''
      composerWrap.classList.toggle('has-draft', !!composerInput.value)
      sentNote.textContent = sessionMeta[key].sent || ''
      sentNote.hidden = !sentNote.textContent
      if (announce && appStatus) {
        appStatus.textContent = 'Switched to ' + sessionMeta[key].title
      }
    }

    function stopAppAutoCycle() {
      appUserInteracted = true
      clearInterval(appAutoTimer)
      appAutoTimer = 0
    }

    function startAppAutoCycle() {
      clearInterval(appAutoTimer)
      appAutoTimer = 0
      if (appUserInteracted || still() || !appInView || document.hidden || compactSessions.matches) return
      appAutoTimer = setInterval(() => {
        setSession(activeSession === 'checkout' ? 'oauth' : 'checkout', false)
      }, 6000)
    }

    appEl.addEventListener('pointerdown', stopAppAutoCycle, { passive: true })
    appEl.addEventListener('keydown', stopAppAutoCycle)
    appEl.addEventListener('focusin', stopAppAutoCycle)

    sessionButtons.forEach((btn) => {
      btn.addEventListener('click', () => {
        stopAppAutoCycle()
        setSession(btn.dataset.sessionBtn, true)
      })
      btn.addEventListener('keydown', (e) => {
        const tabs = all('[role="tab"]', btn.parentElement)
        const i = tabs.indexOf(btn)
        const next = {
          ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1, ArrowUp: i - 1,
          Home: 0, End: tabs.length - 1,
        }[e.key]
        if (next == null) return
        e.preventDefault()
        const target = tabs[(next + tabs.length) % tabs.length]
        target.click()
        target.focus({ preventScroll: true })
      })
    })

    // Multiplayer "Use as draft" -> populates bottom "Do anything..." composer pill cleanly
    const useDraftBtn = one('[data-use-draft]', appEl)
    if (useDraftBtn && composerInput) {
      useDraftBtn.addEventListener('click', () => {
        stopAppAutoCycle()
        composerInput.value =
          'Reuse the same idempotency key on every retry and add a duplicate-charge test.'
        if (composerWrap) composerWrap.classList.add('has-draft')
        composerInput.focus({ preventScroll: true })
        composerWrap.scrollIntoView({ block: 'nearest', behavior: 'instant' })
        useDraftBtn.textContent = 'Loaded in composer'
        if (appStatus) appStatus.textContent = 'Team note copied into composer draft.'
      })
    }

    if (composerForm && composerInput) {
      composerInput.addEventListener('input', () => {
        composerWrap.classList.toggle('has-draft', !!composerInput.value)
        if (activeSession === 'checkout' && !composerInput.value) useDraftBtn.textContent = 'Use as draft'
      })
      composerInput.addEventListener('keydown', (e) => {
        if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return
        e.preventDefault()
        composerForm.requestSubmit()
      })
      composerForm.addEventListener('submit', (e) => {
        e.preventDefault()
        stopAppAutoCycle()
        const text = composerInput.value.trim()
        if (!text) return
        sessionMeta[activeSession].sent = 'Queued in preview · “' + text + '”'
        sentNote.textContent = sessionMeta[activeSession].sent
        sentNote.hidden = false
        composerInput.value = ''
        if (composerWrap) composerWrap.classList.remove('has-draft')
        if (activeSession === 'checkout') useDraftBtn.textContent = 'Use as draft'
        if (appStatus) appStatus.textContent = 'Draft preview updated in demo.'
      })
    }

    // Navigator Mission Board — clickable 20px captain icon cycles 6 offline-safe captains
    const captainBtn = one('#mb-captain-cycle', appEl)
    const captainBoardImg = one('#mb-captain-img', appEl)
    const oauthSidebarIcon = one('[data-oauth-captain-icon]', appEl)
    const oauthMobileIcon = one('[data-oauth-mobile-icon]', appEl)
    if (captainBtn && captainBoardImg && captainBank.length) {
      captainBtn.addEventListener('click', () => {
        stopAppAutoCycle()
        captainIndex = (captainIndex + 1) % captainBank.length
        const next = captainBank[captainIndex]
        captainBoardImg.src = next.src
        captainBoardImg.alt = next.name
        if (oauthSidebarIcon) oauthSidebarIcon.src = next.src
        if (oauthMobileIcon) oauthMobileIcon.src = next.src
        if (activeSession === 'oauth' && topIcon) topIcon.src = next.src
        captainBtn.setAttribute('title', 'Captain · ' + next.name + ' (click to switch)')
        if (appStatus) appStatus.textContent = 'Navigator captain switched to ' + next.name + '.'
      })
    }

    // Mission Board collapsible borderless shelves
    all('[data-shelf-toggle]', appEl).forEach((btn) => {
      btn.addEventListener('click', () => {
        stopAppAutoCycle()
        const expanded = btn.getAttribute('aria-expanded') === 'true'
        btn.setAttribute('aria-expanded', String(!expanded))
        const body = one('#' + btn.getAttribute('aria-controls'), appEl)
        if (body) body.hidden = expanded
      })
    })

    // Mission Board "Needs you" interactive approval row (Allow once / Deny / Reset)
    const approvalCard = one('#mb-approval-card', appEl)
    const approvalResolved = one('#mb-approval-resolved', appEl)
    const approvalResolvedText = one('#mb-approval-resolved-text', appEl)
    const needsCount = one('#mb-needs-count', appEl)
    const allowBtn = one('#mb-allow-once', appEl)
    const denyBtn = one('#mb-deny', appEl)
    const resetApprovalBtn = one('#mb-reset-approval', appEl)

    const boardStatus = one('#mb-status', appEl)
    const nextStep = one('#mb-next-step', appEl)
    const pendingStatus = boardStatus.textContent
    const pendingStep = nextStep.textContent
    const testTask = one('#mb-test-task', appEl)
    const testName = testTask.textContent
    const workingLabel = one('#mb-working-label', appEl)
    const activePresence = sessionMeta.oauth.presence
    function resolveApproval(allowed) {
      stopAppAutoCycle()
      const reset = allowed == null
      const denied = allowed === false
      approvalCard.hidden = !reset
      approvalResolved.hidden = reset
      approvalResolved.dataset.denied = String(denied)
      approvalResolvedText.textContent = allowed ? 'Allowed once · resuming worker' : 'Denied · worker paused'
      needsCount.textContent = reset ? '1' : '0'
      needsCount.parentElement.dataset.tone = reset ? 'warn' : ''
      workingLabel.textContent = denied ? '1 working · 1 paused' : 'Working'
      testTask.textContent = denied ? 'Refresh tests · paused' : testName
      sessionMeta.oauth.presence = denied ? 'Wave 2 · 1 active' : activePresence
      topPresence.textContent = sessionMeta.oauth.presence
      boardStatus.textContent = reset ? pendingStatus : allowed
        ? '2 worktrees active · test run approved'
        : '2 worktrees · test run denied'
      nextStep.textContent = reset ? pendingStep : allowed
        ? 'Codex is running the tests. The Reviewer will check the commit before it lands.'
        : 'Codex paused without running the command. Reset the request to review it again.'
      appStatus.textContent = reset ? 'Approval request reset.' : approvalResolvedText.textContent
      const focus = reset ? allowBtn : resetApprovalBtn
      focus.focus({ preventScroll: true })
    }

    if (allowBtn) allowBtn.addEventListener('click', () => resolveApproval(true))
    if (denyBtn) denyBtn.addEventListener('click', () => resolveApproval(false))
    resetApprovalBtn.addEventListener('click', () => resolveApproval(null))

    new IntersectionObserver(([entry]) => {
      appInView = entry.isIntersecting
      startAppAutoCycle()
    }).observe(appEl)

    compactSessions.addEventListener('change', startAppAutoCycle)
    document.addEventListener('visibilitychange', startAppAutoCycle)
    document.addEventListener('cielon-motion', startAppAutoCycle)

    setSession('checkout', false)
  }

  /* ========================================================================
     Beat 2 — Calm Fora Dim-to-Bright Intro (#intro)
     ======================================================================== */
  const introParagraphs = all('#intro p')
  if (introParagraphs.length) {
    if ('IntersectionObserver' in window) {
      const introObserver = new IntersectionObserver(
        (entries) => {
          for (const entry of entries) {
            // Keep tracking while paused. CSS shows the full copy until motion resumes.
            const lit = entry.intersectionRatio >= 0.55 || entry.boundingClientRect.top < 0
            entry.target.dataset.lit = String(lit)
          }
        },
        { threshold: 0.55 },
      )
      introParagraphs.forEach((p) => introObserver.observe(p))
    } else {
      introParagraphs.forEach((p) => {
        p.dataset.lit = 'true'
      })
    }
  }

  /* ========================================================================
     Beat 4 — 12 Agents Metallic Grid (#agents)
     ======================================================================== */
  const agentButtons = all('.agent-list button')
  const info = one('.agent-info')
  if (agentButtons.length && info) {
    const gestures = {
      turn: 'rotate(105deg)',
      float: 'rotate(-35deg) scale(1.1)',
      tilt: 'rotate3d(1,1,0,52deg)',
      rise: 'translateY(-8px) rotateY(-31deg)',
      sway: 'rotate(17deg)',
      flip: 'rotateY(155deg)',
      drift: 'translate(6px,-4px) rotate(10deg)',
      bounce: 'translateY(-9px) scale(.97,1.13)',
      lift: 'translateY(-12px) rotate(-8deg)',
      wave: 'rotateX(54deg) rotate(8deg)',
      pulse: 'scale(1.26)',
      lean: 'skewX(-14deg) translateX(6px)',
    }
    function previewAgent(b) {
      if (b.getAttribute('aria-pressed') === 'true') return
      agentButtons.forEach((el) => pressed(el, el === b))
      const strong = one('strong', info)
      const p = one('p', info)
      if (strong) strong.textContent = b.textContent.trim()
      if (p) p.textContent = b.dataset.detail
    }
    function animateAgent(b) {
      const mark = one('.metal', b)
      if (!mark || still() || !mark.animate || mark.getAnimations().length) return
      mark.animate(
        [
          { transform: 'none', backgroundPosition: '0% 50%' },
          { transform: gestures[b.dataset.effect], backgroundPosition: '86% 50%', offset: 0.43 },
          { transform: 'none', backgroundPosition: '100% 50%' },
        ],
        { duration: 800, easing: 'cubic-bezier(.2,.73,.35,1)' },
      )
    }
    for (const b of agentButtons) {
      const pick = () => {
        previewAgent(b)
        animateAgent(b)
      }
      b.addEventListener('pointerenter', (e) => {
        if (e.pointerType === 'mouse') pick()
      })
      b.addEventListener('focus', pick)
      b.addEventListener('click', pick)
    }
  }

  /* ========================================================================
     Cmd+K Command Palette (shared cleanly by / and /changelog)
     ======================================================================== */
  const list = palette ? one('#results', palette) : null
  const isHome = !!one('#showcase')
  const openPage = (path) => {
    location.href = location.protocol === 'file:' ? 'https://cielon.dev' + path : path
  }

  const navTarget = (id) => () => {
    const el = isHome && one('#' + id)
    if (el) {
      location.hash = id
      el.scrollIntoView({ block: 'start' })
      if (id !== 'top') {
        el.setAttribute('tabindex', '-1')
        el.focus({ preventScroll: true })
      } else {
        const brand = one('.mast .brand')
        if (brand) brand.focus({ preventScroll: true })
      }
    } else {
      openPage(id === 'top' ? '/' : '/#' + id)
    }
  }

  const commands = [
    { label: 'Home', group: 'Navigate', icon: 'up', run: navTarget('top') },
    { label: 'Capabilities', group: 'Navigate', icon: 'up', run: navTarget('showcase') },
    { label: 'Agents', group: 'Navigate', icon: 'up', run: navTarget('agents') },
    { label: 'Get Cielon', group: 'Navigate', icon: 'up', run: navTarget('get') },
    {
      label: 'Changelog',
      group: 'Pages',
      icon: 'up',
      run: () => {
        if (one('#changelog')) {
          one('#changelog').scrollIntoView({ block: 'start' })
        } else {
          openPage('/changelog')
        }
      },
    },
    {
      label: 'Documentation & Guides',
      group: 'Docs',
      icon: 'book',
      run: () => openPage('/docs'),
    },
    {
      label: 'Multiplayer Sessions',
      group: 'Docs',
      icon: 'book',
      run: () => openPage('/docs/multiplayer'),
    },
    {
      label: 'Navigators & Fleets',
      group: 'Docs',
      icon: 'book',
      run: () => openPage('/docs/navigators'),
    },
    {
      label: 'Install Cielon Community for Mac',
      group: 'Install',
      icon: 'down',
      run: () => openPage('/community'),
    },
  ]

  if (isHome) {
    commands.splice(1, 0, {
      label: 'Editorial Overview',
      group: 'Navigate',
      icon: 'up',
      run: navTarget('intro'),
    })
  }

  for (const b of all('[data-choice]')) {
    commands.push({
      label: b.textContent.trim(),
      group: 'Theme',
      icon: 'orbit-mark',
      run: () => setTheme(b),
    })
  }

  let matches = []
  let active = 0

  function selectCommand(index) {
    if (!list || !commandInput) return
    active = index
    const items = all('[role=option]', list)
    items.forEach((el, i) => el.setAttribute('aria-selected', String(index === i)))
    if (items[index]) {
      commandInput.setAttribute('aria-activedescendant', items[index].id)
      items[index].scrollIntoView({ block: 'nearest', behavior: 'instant' })
    } else commandInput.removeAttribute('aria-activedescendant')
  }

  function filter() {
    if (!list || !commandInput || !palette) return
    const words = commandInput.value.toLowerCase().trim().split(/\s+/)
    matches = commands.filter((c) =>
      words.every((w) => (c.group + ' ' + c.label).toLowerCase().includes(w)),
    )
    list.replaceChildren()
    matches.forEach((c, i) => {
      const item = document.createElement('li')
      item.setAttribute('role', 'option')
      item.id = 'command-' + i
      item.innerHTML =
        '<svg class="icon" aria-hidden="true"><use href="#' +
        c.icon +
        '"/></svg><span></span><small></small>'
      one('span', item).textContent = c.label
      one('small', item).textContent = c.group
      item.addEventListener('pointermove', (e) => {
        if (e.pointerType === 'mouse' && i !== active) selectCommand(i)
      })
      item.addEventListener('click', () => run(i))
      list.append(item)
    })
    const emptyEl = one('.empty', palette)
    if (emptyEl) emptyEl.hidden = matches.length > 0
    selectCommand(0)
  }

  function run(index) {
    if (!matches[index] || !palette) return
    palette.close()
    matches[index].run()
  }

  function openCommands() {
    if (!palette || !commandInput) return
    if (palette.open) {
      palette.close()
      return
    }
    showMenu(false)
    showThemes(false)
    commandInput.value = ''
    palette.showModal()
    filter()
    commandInput.focus()
  }

  const trigger = one('.command-trigger')
  if (trigger && palette && commandInput) {
    trigger.addEventListener('click', openCommands)
    const closeBtn = one('button', palette)
    if (closeBtn) closeBtn.addEventListener('click', () => palette.close())
    palette.addEventListener('click', (e) => {
      if (e.target === palette) palette.close()
    })
    commandInput.addEventListener('input', filter)
    commandInput.addEventListener('keydown', (e) => {
      if (e.isComposing) return
      if (e.key === 'Escape') {
        // A native search field otherwise consumes Escape to clear the query.
        e.preventDefault()
        palette.close()
      } else if (e.key === 'Enter') {
        e.preventDefault()
        run(active)
      } else if (['ArrowDown', 'ArrowUp'].includes(e.key) && matches.length) {
        e.preventDefault()
        selectCommand((active + (e.key === 'ArrowDown' ? 1 : -1) + matches.length) % matches.length)
      }
    })
  }

  document.addEventListener('keydown', (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k' && !e.altKey) {
      if (!palette) return
      e.preventDefault()
      if (!e.repeat) openCommands()
    } else if (e.key === 'Escape' && (!palette || !palette.open)) {
      if (themes && !themes.hidden) {
        showThemes(false)
        if (themeToggle) themeToggle.focus({ preventScroll: true })
      }
      if (menu && menu.getAttribute('aria-expanded') === 'true') {
        showMenu(false)
        menu.focus()
      }
    }
  })

  /* ========================================================================
     Motion pause toggle
     ======================================================================== */
  function motionState() {
    if (motionToggle) {
      motionToggle.hidden = reduce.matches
      motionToggle.setAttribute('aria-label', still() ? 'Resume animations' : 'Pause animations')
      use(motionToggle, still() ? 'play' : 'pause')
    }
    if (still()) {
      all('.metal').forEach((el) => el.getAnimations?.().forEach((animation) => animation.cancel()))
    }
    applyParallax()
    document.dispatchEvent(new Event('cielon-motion'))
  }

  if (motionToggle) {
    motionToggle.addEventListener('click', () => {
      root.classList.toggle('paused')
      save('motion', still() ? 'paused' : 'playing')
      motionState()
    })
  }
  reduce.addEventListener('change', motionState)
  motionState()

  /* ========================================================================
     Subtle logo signal easter egg on home brand link
     ======================================================================== */
  const shower = one('#shower')
  const signal = one('#signal')
  const brand = one('.mast .brand')
  if (shower && signal && brand && brand.getAttribute('href') === '#top') {
    let vanish
    window.addEventListener('hashchange', () => {
      if (location.hash !== '#top') {
        signal.textContent = ''
        shower.replaceChildren()
      }
    })
    brand.addEventListener('click', (e) => {
      if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
      clearTimeout(vanish)
      shower.replaceChildren()
      signal.textContent = '✦  Signal received. Welcome home.'
      if (!still()) {
        for (let i = 0; i < 17; i++) {
          const streak = document.createElement('i')
          streak.style.left = 14 + Math.random() * 102 + 'vw'
          streak.style.top = -12 + Math.random() * 54 + 'vh'
          streak.style.animationDelay = i * 76 + 'ms'
          streak.style.animationDuration = 660 + Math.random() * 590 + 'ms'
          shower.append(streak)
        }
      }
      vanish = setTimeout(() => {
        signal.textContent = ''
        shower.replaceChildren()
      }, 2700)
    })
  }
})()
