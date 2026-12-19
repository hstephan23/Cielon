;(() => {
  const one = (selector, scope = document) => scope.querySelector(selector)
  const all = (selector, scope = document) => [...scope.querySelectorAll(selector)]
  const root = document.documentElement
  root.classList.add('interactive')
  if (root.classList.contains('opening')) {
    // Don't replay the prelude if the visitor later resumes animations.
    setTimeout(() => root.classList.remove('opening'), 2200)
  }
  const reduce = matchMedia('(prefers-reduced-motion: reduce)')
  const still = () => reduce.matches || root.classList.contains('paused')
  const pressed = (button, selected) => button.setAttribute('aria-pressed', String(selected))
  const use = (button, id) => one('use', button).setAttribute('href', '#' + id)
  const save = (key, value) => {
    try {
      localStorage.setItem('cielon-' + key, value)
    } catch {}
  }
  const menu = one('#menu')
  const navigation = one('#navigation')
  const themeToggle = one('#theme-toggle')
  const themes = one('#themes')
  const motionToggle = one('#animation-toggle')
  const palette = one('#commands')
  const commandInput = one('input', palette)
  function showMenu(open) {
    menu.setAttribute('aria-expanded', String(open))
  }
  function showThemes(open) {
    themes.hidden = !open
    themeToggle.setAttribute('aria-expanded', String(open))
    if (open) one('[aria-pressed="true"]', themes).focus({ preventScroll: true })
  }
  menu.addEventListener('click', () => showMenu(menu.getAttribute('aria-expanded') !== 'true'))
  themeToggle.addEventListener('click', () => showThemes(themes.hidden))
  matchMedia('(max-width: 800px)').addEventListener('change', () => showMenu(false))
  document.addEventListener('click', (e) => {
    if (!menu.contains(e.target)) showMenu(false)
    if (!e.target.closest('.appearance')) showThemes(false)
  })
  document.addEventListener('focusin', (e) => {
    if (!navigation.contains(e.target) && e.target !== menu) showMenu(false)
    if (!e.target.closest('.appearance')) showThemes(false)
  })
  function setTheme(choice, persist = true) {
    const key = choice.dataset.choice
    if (persist) root.classList.add('switching')
    root.dataset.theme = key
    all('[data-choice]').forEach((el) => pressed(el, el === choice))
    one('#theme-name').textContent = choice.textContent.trim()
    themeToggle.setAttribute('aria-label', 'Choose theme, currently ' + choice.textContent.trim())
    one('.swatch', themeToggle).className = 'swatch ' + key
    one('meta[name="theme-color"]').content = getComputedStyle(root).getPropertyValue('--night').trim()
    if (persist) {
      save('theme', key)
      requestAnimationFrame(() => requestAnimationFrame(() => root.classList.remove('switching')))
    }
  }
  all('[data-choice]').forEach((b) =>
    b.addEventListener('click', () => {
      setTheme(b)
      showThemes(false)
      themeToggle.focus({ preventScroll: true })
    }),
  )
  setTheme(one('[data-choice="' + (root.dataset.theme || 'sunset') + '"]'), false)

  // All session data stays in memory in this tab. Only display preferences persist.
  const lab = one('.lab')
  const watch = one('#watch')
  const prompt = one('#prompt')
  const send = one('#send')
  const status = one('#demo-status')
  const steps = all('[data-step]')
  const demo = one('#demo')
  let current = 0,
    agent = 'Claude Code',
    author = agent,
    changed = false,
    draft = prompt.defaultValue
  let timer
  const other = (name) => (name === 'Codex' ? 'Claude Code' : 'Codex')
  function chooseAgent(name) {
    agent = name
    if (current === 0) author = name
    all('[data-agent]').forEach((b) => pressed(b, b.dataset.agent === agent))
    all('[data-speaker]').forEach((el) => (el.textContent = agent))
    one('#proposal').textContent =
      agent === 'Claude Code'
        ? 'I’ll retry the payment when the connection returns.'
        : 'I’ll add a retry around the checkout request.'
    one('#context').textContent = author + ' added an automatic retry.'
  }
  function layout(view) {
    one('.simulation').dataset.view = view
    all('button[data-view]').forEach((b) => pressed(b, b.dataset.view === view))
  }
  function playback(playing) {
    clearTimeout(timer)
    timer = undefined
    if (playing && current < 3) timer = setTimeout(() => scene(current + 1, true), 4600)
    one('span', watch).textContent = timer ? 'Pause demo' : current === 3 ? 'Replay demo' : 'Watch demo'
    use(watch, timer ? 'pause' : current === 3 ? 'replay' : 'play')
  }
  function reset() {
    changed = false
    draft = prompt.defaultValue
    prompt.value = draft
    send.disabled = false
    author = 'Claude Code'
    chooseAgent(author)
    layout('desktop')
    one('.kept').hidden = true
    one('#keep').hidden = false
    one('#sent').textContent = ''
    scene(0)
  }
  function scene(index, playing = false, focus = false) {
    const previous = current
    current = index
    if (previous === 3 && index !== 3) layout('desktop')
    if (index === 2 && !changed) chooseAgent(other(author))
    if (index === 0) {
      author = agent
      changed = false
    }
    if (index === 1) {
      one('.kept').hidden = true
      one('#keep').hidden = false
    }
    if (index === 3) {
      if (previous !== 2 && !changed) chooseAgent(other(author))
      const sent = prompt.value.trim() || draft
      one('#sent').textContent = sent
      one('#responder').textContent = agent
      one('#answer').textContent =
        sent !== prompt.defaultValue.trim()
          ? 'This is a sample result for the checkout scenario. Your draft stayed in this browser.'
          : agent === 'Codex'
            ? 'I simulated a lost response. Both attempts used the same payment key. The customer paid once.'
            : 'I reused the original payment key and tested the retry. Only one payment was recorded.'
      one('.result').hidden = sent !== prompt.defaultValue.trim()
      layout('phone')
    }
    one('#guest').hidden = index === 0
    steps.forEach((b, i) => pressed(b, i === index))
    all('[data-scene]').forEach((el, i) => (el.hidden = i !== index))
    playback(playing)
    if (focus) one('.conversation').focus({ preventScroll: true })
    status.textContent =
      'Step ' + (index + 1) + ' of 4. ' + steps[index].lastChild.textContent + '. ' + agent + '.'
  }
  steps.forEach((b, i) =>
    b.addEventListener('click', () => {
      scene(i)
      if (matchMedia('(max-width:800px)').matches && lab.getBoundingClientRect().bottom > innerHeight)
        lab.scrollIntoView({ block: 'nearest' })
    }),
  )
  all('button[data-view]').forEach((b) => b.addEventListener('click', () => layout(b.dataset.view)))
  all('[data-agent]').forEach((b) =>
    b.addEventListener('click', () => {
      chooseAgent(b.dataset.agent)
      // A new choice at the end prepares the next draft without rewriting a past reply.
      changed = current !== 0
      if (current === 3) scene(2)
      status.textContent = agent + ' selected for this thread.'
    }),
  )
  all('[data-next]').forEach((b) =>
    b.addEventListener('click', () => {
      if (b.dataset.next === '0') reset()
      else scene(Number(b.dataset.next), false, true)
    }),
  )
  prompt.addEventListener('input', () => {
    send.disabled = !prompt.value.trim()
  })
  send.addEventListener('click', () => {
    if (prompt.value.trim()) scene(3, false, true)
  })
  function keepPrivate() {
    scene(1, false, true)
    one('#keep').hidden = true
    one('.kept').hidden = false
    status.textContent = one('.kept').textContent
  }
  one('#keep').addEventListener('click', keepPrivate)
  one('#discard').addEventListener('click', keepPrivate)
  one('#reset').addEventListener('click', reset)
  watch.addEventListener('click', () => {
    if (timer) return playback(false)
    if (current === 3) reset()
    playback(true)
    if (lab.getBoundingClientRect().bottom > innerHeight) lab.scrollIntoView({ block: 'nearest' })
  })
  for (const event of ['pointerdown', 'focusin', 'keydown'])
    lab.addEventListener(event, () => playback(false))
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) playback(false)
  })
  new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) playback(false)
  }).observe(demo)
  reset()

  const agentButtons = all('.agent-list button')
  const info = one('.agent-info')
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
    one('strong', info).textContent = b.textContent.trim()
    one('p', info).textContent = b.dataset.detail
  }
  function animateAgent(b) {
    const mark = one('.metal', b)
    if (still() || !mark.animate || mark.getAnimations().length) return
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

  // The small-screen menu and keyboard palette share ordinary fragment links.
  const list = one('#results')
  const commands = [
    ['Home', 'top'],
    ['Try the playground', 'demo'],
    ['Sharing and access', 'sharing'],
    ['Explore agents', 'agents'],
    ['Devices', 'devices'],
    ['Why I built Cielon', 'story'],
    ['Changelog', 'changelog'],
    ['Frequently asked questions', 'faq'],
    ['Get Cielon', 'get'],
  ].map(([label, id]) => ({
    label,
    icon: 'up',
    group: 'Navigate',
    run: () => {
      location.hash = id
      const el = one('#' + id)
      el.scrollIntoView({ block: 'start' })
      if (id !== 'top') {
        el.setAttribute('tabindex', '-1')
        el.focus({ preventScroll: true })
      } else one('.mast .brand').focus({ preventScroll: true })
    },
  }))
  commands.push(
    {
      label: 'Documentation & Guides',
      group: 'Docs',
      icon: 'book',
      run: () => {
        location.href = '/docs'
      },
    },
    {
      label: 'Self-Hosting Edge & Cloud',
      group: 'Docs',
      icon: 'book',
      run: () => {
        location.href = '/docs/self-hosting'
      },
    },
    {
      label: 'Install Cielon Community for Mac',
      group: 'Install',
      icon: 'down',
      run: () => {
        location.href = '/community'
      },
    },
  )
  for (const b of all('[data-choice]')) {
    commands.push({
      label: b.textContent.trim(),
      group: 'Theme',
      icon: 'orbit-mark',
      run: () => setTheme(b),
    })
  }
  let matches = [],
    active = 0
  function selectCommand(index) {
    active = index
    const items = all('[role=option]', list)
    items.forEach((el, i) => el.setAttribute('aria-selected', String(index === i)))
    if (items[index]) {
      commandInput.setAttribute('aria-activedescendant', items[index].id)
      items[index].scrollIntoView({ block: 'nearest', behavior: 'instant' })
    } else commandInput.removeAttribute('aria-activedescendant')
  }
  function filter() {
    const words = commandInput.value.toLowerCase().trim().split(/\s+/)
    matches = commands.filter((c) =>
      words.every((w) =>
        (c.group + ' ' + c.label + ' ' + (c.label.startsWith('Frequently') ? 'faq' : ''))
          .toLowerCase()
          .includes(w),
      ),
    )
    list.replaceChildren()
    matches.forEach((c, i) => {
      const item = document.createElement('li')
      item.setAttribute('role', 'option')
      item.id = 'command-' + i
      // Only known local commands become options. The search text never becomes markup.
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
    one('.empty', palette).hidden = matches.length > 0
    selectCommand(0)
  }
  function run(index) {
    if (!matches[index]) return
    palette.close()
    matches[index].run()
  }
  function openCommands() {
    if (palette.open) {
      palette.close()
      return
    }
    showMenu(false)
    showThemes(false)
    playback(false)
    commandInput.value = ''
    palette.showModal()
    filter()
    commandInput.focus()
  }
  one('.command-trigger').addEventListener('click', openCommands)
  one('button', palette).addEventListener('click', () => palette.close())
  palette.addEventListener('click', (e) => {
    if (e.target === palette) palette.close()
  })
  commandInput.addEventListener('input', filter)
  commandInput.addEventListener('keydown', (e) => {
    if (e.isComposing) return
    if (e.key === 'Enter') {
      e.preventDefault()
      run(active)
    } else if (['ArrowDown', 'ArrowUp'].includes(e.key) && matches.length) {
      e.preventDefault()
      selectCommand((active + (e.key === 'ArrowDown' ? 1 : -1) + matches.length) % matches.length)
    }
  })
  document.addEventListener('keydown', (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k' && !e.altKey) {
      e.preventDefault()
      if (!e.repeat) openCommands()
    } else if (e.key === 'Escape' && !palette.open) {
      if (!themes.hidden) {
        showThemes(false)
        themeToggle.focus({ preventScroll: true })
      }
      if (menu.getAttribute('aria-expanded') === 'true') {
        showMenu(false)
        menu.focus()
      }
    }
  })

  const hero = one('.hero')
  const pane = one('.pane')
  let frame = 0,
    inView = true
  function paintScroll() {
    frame = 0
    const rect = hero.getBoundingClientRect()
    const t = still() ? 0 : Math.max(0, Math.min(1, -rect.top / (rect.height * 0.61)))
    pane.style.setProperty('--arrive', String(t))
  }
  function onScroll() {
    if (!frame && inView && !still()) frame = requestAnimationFrame(paintScroll)
  }
  new IntersectionObserver(([entry]) => {
    inView = entry.isIntersecting
    hero.classList.toggle('out-of-view', !inView)
    onScroll()
  }).observe(hero)
  window.addEventListener('scroll', onScroll, { passive: true })
  window.addEventListener('resize', onScroll)
  function motionState() {
    motionToggle.hidden = reduce.matches
    motionToggle.setAttribute('aria-label', still() ? 'Resume animations' : 'Pause animations')
    use(motionToggle, still() ? 'play' : 'pause')
    if (still()) {
      all('.metal').forEach((el) => el.getAnimations?.().forEach((animation) => animation.cancel()))
      playback(false)
    }
    paintScroll()
    document.dispatchEvent(new Event('cielon-motion'))
  }
  motionToggle.addEventListener('click', () => {
    root.classList.toggle('paused')
    save('motion', still() ? 'paused' : 'playing')
    motionState()
  })
  reduce.addEventListener('change', motionState)
  motionState()

  // A small surprise on the regular home link. The link always keeps its target.
  const shower = one('#shower')
  const signal = one('#signal')
  let vanish
  window.addEventListener('hashchange', () => {
    if (location.hash !== '#top') {
      signal.textContent = ''
      shower.replaceChildren()
    }
  })
  one('.mast .brand').addEventListener('click', (e) => {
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
})()
