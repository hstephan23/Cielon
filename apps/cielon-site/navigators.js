;(() => {
  const section = document.querySelector('#navigators')
  if (!section) return

  const one = (selector, scope = section) => scope.querySelector(selector)
  const all = (selector, scope = section) => [...scope.querySelectorAll(selector)]
  const root = document.documentElement
  const reduce = matchMedia('(prefers-reduced-motion: reduce)')
  const still = () => reduce.matches || root.classList.contains('paused')
  const pressed = (button, selected) => button.setAttribute('aria-pressed', String(selected))

  // Capture already-inlined data URLs from HTML so portable previews work 100% offline.
  const markSrc = {}
  all('.nav-mark-bank img[data-mark-src]').forEach((img) => {
    markSrc[img.dataset.markSrc] = img.src
  })

  const captainTiles = all('.captain-tile')
  const captainDeck = one('.captain-deck')
  const captainSaluteBtn = one('#nav-captain-salute')
  const captainImg = one('#nav-captain-img')
  const miniAvatar = one('#nav-mini-avatar')
  const captainName = one('#nav-captain-name')
  const captainTrait = one('#nav-captain-trait')
  const captainState = one('#nav-captain-state')
  const captainLog = one('#nav-captain-log')
  const randomBtn = one('#nav-random-captain')

  const presetButtons = all('[data-preset]')
  const reviewerToggle = one('#nav-reviewer-toggle')
  const reviewerNote = one('#nav-reviewer-note')
  const goalButtons = all('[data-goal]')
  const goalTitleEl = one('#nav-goal-title')
  const wavePill = one('#nav-wave-pill')
  const playBtn = one('#nav-play')
  const restartBtn = one('#nav-restart')
  const approvalCard = one('#nav-approval-card')
  const approvalWorker = one('#nav-approval-worker')
  const approvalCmd = one('#nav-approval-cmd')
  const approvalNote = one('#nav-approval-note')
  const approvalActions = one('#nav-approval-actions')
  const approvalResult = one('#nav-approval-result')
  const allowBtn = one('#nav-allow')
  const denyBtn = one('#nav-deny')
  const waveCallout = one('#nav-wave-callout')
  const calloutTag = one('#nav-callout-tag')
  const calloutText = one('#nav-callout-text')
  const taskList = one('#nav-task-list')
  const waveButtons = all('[data-wave]')
  const activeWorkersEl = one('#nav-active-workers')
  const guardrailsEl = one('#nav-guardrails')
  const statusEl = one('#nav-status')

  const BRIDGE_LINES = [
    '“Aye! Ready for Wave 1.”',
    '“No dirty main branch on my watch.”',
    '“Worktrees warmed up. Tool approvals stay with you.”',
    '“Cross-harness review armed and ready.”',
    '“Zero idle polling—waking on signal only.”',
    '“Merge conflict? Dispatching a specialist Integrator.”',
  ]

  const HARNESS_LABELS = {
    claude: 'Claude Code',
    openai: 'Codex',
    antigravity: 'Antigravity',
  }

  const PRESETS = {
    'auto-crew': {
      name: 'Auto Crew',
      defaultReviewer: false,
      isolation: 'worktree',
      harnesses: { scout: 'antigravity', implA: 'claude', implB: 'openai', reviewer: 'claude' },
      landVerb: 'merged 2 verified branches cleanly into',
      cleanup: '2 worktrees hibernated · recovery refs kept',
    },
    'cross-review': {
      name: 'Cross-Review',
      defaultReviewer: true,
      isolation: 'worktree',
      harnesses: { scout: 'antigravity', implA: 'openai', implB: 'openai', reviewer: 'claude' },
      landVerb: 'merged 2 Reviewer-verified branches cleanly into',
      cleanup: '2 worktrees hibernated · recovery refs kept',
    },
    'cloud-parallel': {
      name: 'Cloud Parallel',
      defaultReviewer: false,
      isolation: 'cloud',
      harnesses: { scout: 'antigravity', implA: 'claude', implB: 'openai', reviewer: 'claude' },
      landVerb: 'imported verified Cloud patch bundles into',
      cleanup: '2 Cloud sandboxes released · patch bundle archived',
    },
  }

  const GOALS = [
    {
      title: 'Ship dark-mode charts & export tests',
      scout: 'Map chart tokens & export hooks',
      implA: { title: 'Add dark-mode palette & contrast scales', branch: 'cielon/nav-charts', add: '+148', del: '-19' },
      implB: { title: 'Write SVG/PNG export snapshot suite', branch: 'cielon/nav-exports', add: '+94', del: '-8' },
      reviewer: 'Cross-harness audit before landing',
      planSummary:
        'Scout maps chart theme tokens and SVG export hooks read-only. Two concurrent writers isolate into clean workspaces.',
      approvalCmd: 'npm test -- --coverage',
      allowSummary: 'Approved · 42/42 chart & export tests passed (96% coverage).',
      denySummary: 'Denied · Worker skipped coverage run and noted manual test TODO.',
      reviewSha: 'a4f9c2e',
      reviewFinding: 'Guard empty-state divide-by-zero',
      landSha: 'f8c31a9',
    },
    {
      title: 'Refactor auth tokens + audit edge cases',
      scout: 'Trace token rotation & session middleware',
      implA: { title: 'Migrate Ed25519 refresh claims & TTLs', branch: 'cielon/nav-auth', add: '+214', del: '-63' },
      implB: { title: 'Add clock-skew & revocation unit tests', branch: 'cielon/nav-audit', add: '+112', del: '-14' },
      reviewer: 'Cross-harness security diff audit',
      planSummary:
        'Scout maps token signing paths and middleware guards read-only before dispatching parallel refactor and audit workers.',
      approvalCmd: 'cargo test --workspace -- auth::',
      allowSummary: 'Approved · 68/68 workspace auth tests passed.',
      denySummary: 'Denied · Worker proceeded with static check only and flagged test run.',
      reviewSha: '7d2e81b',
      reviewFinding: 'Reject negative leeway on refresh jitter',
      landSha: 'e29b04d',
    },
    {
      title: 'Add offline queue across API & mobile',
      scout: 'Inspect CRDT command queue & retry hooks',
      implA: { title: 'Persist idempotent mutations in local store', branch: 'cielon/nav-queue', add: '+186', del: '-27' },
      implB: { title: 'Wire reconnect replay & mobile status pill', branch: 'cielon/nav-mobile', add: '+131', del: '-22' },
      reviewer: 'Cross-harness replay & ordering audit',
      planSummary:
        'Scout inspects CRDT queue invariants read-only so API persistence and mobile replay ship cleanly in parallel.',
      approvalCmd: 'pnpm test --filter offline-queue',
      allowSummary: 'Approved · 31/31 offline replay & ordering tests passed.',
      denySummary: 'Denied · Worker kept replay spec ready without executing local suite.',
      reviewSha: 'c91f3a4',
      reviewFinding: 'Deduplicate retry IDs after network flap',
      landSha: 'b74d92e',
    },
  ]

  const WAVE_LABELS = ['Wave 1/4 · Plan', 'Wave 2/4 · Fan-out', 'Wave 3/4 · Verify', 'Wave 4/4 · Landed']

  const state = {
    captainIndex: 0,
    logIndex: 0,
    preset: 'cross-review',
    reviewer: true,
    goal: 0,
    wave: 0,
    approval: 'pending', // 'pending' | 'allowed' | 'denied'
    playing: false,
    waitingApproval: false,
    playTimer: null,
    shuffleTimer: null,
  }

  function announce(message) {
    statusEl.textContent = message
  }

  function setCaptain(index, opts = {}) {
    const tile = captainTiles[index]
    if (!tile) return
    state.captainIndex = index
    captainTiles.forEach((b, i) => pressed(b, i === index))

    // Copy the already-inlined img src from the roster tile so offline previews work.
    const tileImg = one('img', tile)
    if (tileImg) {
      captainImg.src = tileImg.src
      miniAvatar.src = tileImg.src
    }

    const name = tile.dataset.name
    const trait = tile.dataset.trait
    const accent = tile.dataset.accent || '#b6caff'
    captainImg.alt = name + ' Navigator captain'
    captainSaluteBtn.setAttribute('aria-label', 'Salute ' + name)
    captainName.textContent = name
    captainTrait.textContent = trait
    captainDeck.style.setProperty('--cap-accent', accent)

    if (opts.logLine) {
      captainLog.textContent = opts.logLine
    } else if (opts.fromUser) {
      state.logIndex = (state.logIndex + 1) % BRIDGE_LINES.length
      captainLog.textContent = BRIDGE_LINES[state.logIndex]
    }
    if (opts.fromUser) {
      announce(name + ' at the helm. ' + trait)
    }
  }

  function playSaluteHop() {
    if (still()) return
    captainSaluteBtn.classList.remove('saluting')
    void captainSaluteBtn.offsetWidth
    captainSaluteBtn.classList.add('saluting')
  }

  function triggerSalute() {
    state.logIndex = (state.logIndex + 1) % BRIDGE_LINES.length
    const line = BRIDGE_LINES[state.logIndex]
    captainLog.textContent = line
    announce(captainName.textContent + ' says: ' + line.replace(/[“”]/g, ''))
    playSaluteHop()
  }

  captainSaluteBtn.addEventListener('animationend', () => {
    captainSaluteBtn.classList.remove('saluting')
  })

  function pickRandomCaptain() {
    clearInterval(state.shuffleTimer)
    state.shuffleTimer = null
    let target = Math.floor(Math.random() * captainTiles.length)
    if (target === state.captainIndex) target = (target + 1) % captainTiles.length

    if (still()) {
      setCaptain(target, { fromUser: true })
      return
    }

    let ticks = 0
    const maxTicks = 6
    let lastPreview = state.captainIndex
    state.shuffleTimer = setInterval(() => {
      captainTiles.forEach((b) => b.classList.remove('shuffling'))
      ticks++
      if (ticks >= maxTicks) {
        clearInterval(state.shuffleTimer)
        state.shuffleTimer = null
        setCaptain(target, { fromUser: true })
        playSaluteHop()
        return
      }
      lastPreview = (lastPreview + 3 + Math.floor(Math.random() * 4)) % captainTiles.length
      captainTiles[lastPreview].classList.add('shuffling')
      setCaptain(lastPreview)
    }, 68)
  }

  function stopPlayback() {
    clearTimeout(state.playTimer)
    state.playTimer = null
    state.playing = false
    state.waitingApproval = false
    updateTransport()
  }

  function updateTransport() {
    const label = one('span', playBtn)
    const iconUse = one('use', playBtn)
    if (state.playing) {
      label.textContent = state.waitingApproval ? 'Waiting on you' : 'Pause'
      iconUse.setAttribute('href', '#pause')
    } else if (state.wave === 3) {
      label.textContent = 'Replay mission'
      iconUse.setAttribute('href', '#replay')
    } else {
      label.textContent = 'Play mission'
      iconUse.setAttribute('href', '#play')
    }
  }

  function scheduleNextWave(delay = 2600) {
    clearTimeout(state.playTimer)
    state.playTimer = null
    if (!state.playing) return

    if (state.wave === 1 && state.approval === 'pending') {
      state.waitingApproval = true
      updateTransport()
      announce('Mission paused for your tool approval. Choose Allow once or Deny to continue.')
      return
    }

    state.waitingApproval = false
    if (state.wave >= 3) {
      state.playing = false
      updateTransport()
      return
    }

    state.playTimer = setTimeout(() => {
      if (!state.playing) return
      setWave(state.wave + 1, { keepPlaying: true })
    }, delay)
  }

  function buildTaskRow(task) {
    const li = document.createElement('li')
    li.className = 'task-row'
    li.dataset.status = task.status

    const dot = document.createElement('span')
    dot.className = 'task-dot'
    dot.setAttribute('aria-hidden', 'true')

    const main = document.createElement('div')
    main.className = 'task-main'

    const top = document.createElement('div')
    top.className = 'task-top'
    const title = document.createElement('strong')
    title.className = 'task-title'
    title.textContent = task.title
    const role = document.createElement('span')
    role.className = 'role-badge'
    role.textContent = task.role
    top.append(title, role)

    const meta = document.createElement('div')
    meta.className = 'task-meta'

    const hChip = document.createElement('span')
    hChip.className = 'harness-chip'
    hChip.dataset.harness = task.harness
    const img = document.createElement('img')
    img.width = 14
    img.height = 14
    img.alt = ''
    if (markSrc[task.harness]) img.src = markSrc[task.harness]
    hChip.append(img, document.createTextNode(HARNESS_LABELS[task.harness] || task.harness))

    const iso = document.createElement('span')
    iso.className = 'iso-badge'
    if (task.isoIcon) {
      iso.innerHTML = '<svg class="icon" aria-hidden="true"><use href="#' + task.isoIcon + '"/></svg>'
    }
    iso.append(document.createTextNode(task.isolation))

    meta.append(hChip, iso)
    main.append(top, meta)

    if (task.subnote) {
      const sub = document.createElement('span')
      sub.className = 'task-subnote'
      sub.textContent = task.subnote
      main.append(sub)
    }

    const stat = document.createElement('span')
    stat.className = 'task-stat'
    if (task.diff) {
      const add = document.createElement('span')
      add.className = 'diff-add'
      add.textContent = task.diff.add
      const del = document.createElement('span')
      del.className = 'diff-del'
      del.textContent = task.diff.del
      stat.append(add, del)
      if (task.statSuffix) {
        const suf = document.createElement('span')
        suf.className = task.statClass || ''
        suf.textContent = ' · ' + task.statSuffix
        stat.append(suf)
      }
    } else {
      const lbl = document.createElement('span')
      if (task.statClass) lbl.className = task.statClass
      lbl.textContent = task.statText
      stat.append(lbl)
    }

    li.append(dot, main, stat)
    return li
  }

  function render() {
    const preset = PRESETS[state.preset]
    const goal = GOALS[state.goal]
    const w = state.wave
    const isCloud = preset.isolation === 'cloud'

    // Sync toolbar controls
    presetButtons.forEach((b) => pressed(b, b.dataset.preset === state.preset))
    reviewerToggle.setAttribute('aria-checked', String(state.reviewer))
    reviewerNote.textContent = state.reviewer ? 'Cross-harness audit' : 'Captain direct check'
    goalButtons.forEach((b) => pressed(b, Number(b.dataset.goal) === state.goal))
    waveButtons.forEach((b) => pressed(b, Number(b.dataset.wave) === w))

    // Bridge header & captain state pill
    goalTitleEl.textContent = goal.title
    wavePill.textContent = WAVE_LABELS[w]
    wavePill.dataset.waveState = w === 3 ? 'landed' : 'active'

    if (w === 3) {
      captainState.textContent = 'Quiescent · Direct writes unlocked'
      captainState.dataset.state = 'quiescent'
    } else {
      captainState.textContent = 'Read-only helm'
      captainState.dataset.state = 'readonly'
    }

    // Pinned "Needs You" Approval Card (Wave 2)
    const showApproval = w === 1
    approvalCard.hidden = !showApproval
    if (showApproval) {
      const implBHarness = HARNESS_LABELS[preset.harnesses.implB]
      approvalWorker.textContent = 'Implementer B · ' + implBHarness
      approvalCmd.textContent = goal.approvalCmd
      approvalCard.dataset.decision = state.approval
      if (state.approval === 'pending') {
        approvalNote.textContent = 'Navigators never self-approve tool permissions — your call.'
        approvalActions.hidden = false
        approvalResult.hidden = true
      } else if (state.approval === 'allowed') {
        approvalNote.textContent = 'Permission granted once for this worker command.'
        approvalActions.hidden = true
        approvalResult.hidden = false
        approvalResult.textContent = goal.allowSummary
      } else {
        approvalNote.textContent = 'Permission denied. Navigator steered worker to wrap up without running it.'
        approvalActions.hidden = true
        approvalResult.hidden = false
        approvalResult.textContent = goal.denySummary
      }
    }

    // Wave Callout Banner
    if (w === 0) {
      waveCallout.dataset.tone = 'plan'
      calloutTag.textContent = 'Wave 1 · Plan'
      calloutText.textContent = goal.planSummary
    } else if (w === 1) {
      waveCallout.dataset.tone = 'fanout'
      calloutTag.textContent = isCloud ? 'Wave 2 · Cloud Fan-out' : 'Wave 2 · Isolated Fan-out'
      calloutText.textContent =
        state.approval === 'pending'
          ? isCloud
            ? 'Two parallel writers are active in isolated Cloud sandboxes. Implementer B paused for your command approval.'
            : 'Two parallel writers received automatic managed worktrees. Implementer B paused for your command approval.'
          : state.approval === 'allowed'
            ? 'Command approved. Both parallel writers finished cleanly and pushed commits for verification.'
            : 'Denial recorded. Both parallel writers wrapped up without executing the test command.'
    } else if (w === 2) {
      waveCallout.dataset.tone = 'verify'
      if (state.reviewer) {
        const revName = HARNESS_LABELS[preset.harnesses.reviewer]
        const impName = HARNESS_LABELS[preset.harnesses.implA]
        calloutTag.textContent = 'Wave 3 · Cross-Harness Review (' + revName + ' auditing ' + impName + ')'
        calloutText.innerHTML =
          'Audited commit <code>' +
          goal.reviewSha +
          '</code>, flagged <strong>' +
          goal.reviewFinding +
          '</strong>, ran Fix Wave 1/3 in the same ' +
          (isCloud ? 'sandbox' : 'worktree') +
          ', and stamped <strong>Verified ✓</strong>.'
      } else {
        calloutTag.textContent = 'Wave 3 · Captain Direct Verification'
        calloutText.innerHTML =
          'Reviewer gate off — Captain verified both branch diffs and test outcomes read-only on <code>' +
          goal.reviewSha +
          '</code>. Ready for <code>mission_land</code>.'
      }
    } else {
      waveCallout.dataset.tone = 'landed'
      calloutTag.textContent = 'Wave 4 · Land & Hibernate'
      calloutText.innerHTML =
        'Engine-owned <code>mission_land</code> ' +
        preset.landVerb +
        ' <code>main</code> (<code>' +
        goal.landSha +
        '</code>). <strong>' +
        preset.cleanup +
        '.</strong>'
    }

    // Task Graph Rows
    const writerIsoA = isCloud ? 'Cloud sandbox' : 'worktree · ' + goal.implA.branch
    const writerIsoB = isCloud ? 'Cloud sandbox' : 'worktree · ' + goal.implB.branch
    const writerIcon = isCloud ? 'cloud' : 'branch'

    const tasks = [
      {
        title: goal.scout,
        role: 'Scout',
        harness: preset.harnesses.scout,
        isolation: 'shared · read-only',
        status: w === 0 ? 'running' : w === 3 ? 'landed' : 'verified',
        statText: w === 0 ? 'Scanning…' : 'Done',
        statClass: w === 0 ? '' : 'stat-verified',
      },
      {
        title: goal.implA.title,
        role: 'Implementer',
        harness: preset.harnesses.implA,
        isolation: writerIsoA,
        isoIcon: writerIcon,
        status: w === 0 ? 'planned' : w === 1 ? (state.approval === 'pending' ? 'running' : 'verified') : w === 2 ? 'verified' : 'landed',
        diff: w >= 1 ? { add: goal.implA.add, del: goal.implA.del } : null,
        statText: 'Queued',
        statSuffix: w === 3 ? 'Landed ✓' : w === 2 && state.reviewer ? 'Fixed ✓' : '',
        statClass: w >= 2 ? 'stat-verified' : '',
        subnote:
          w === 2 && state.reviewer
            ? 'Fix wave 1/3 · ' + goal.reviewFinding + ' (same ' + (isCloud ? 'sandbox' : 'worktree') + ')'
            : w === 3
              ? isCloud
                ? 'Patch bundle merged · sandbox released'
                : 'Merged to main · worktree hibernated'
              : '',
      },
      {
        title: goal.implB.title,
        role: 'Implementer',
        harness: preset.harnesses.implB,
        isolation: writerIsoB,
        isoIcon: writerIcon,
        status:
          w === 0
            ? 'planned'
            : w === 1
              ? state.approval === 'pending'
                ? 'awaiting'
                : 'verified'
              : w === 2
                ? 'verified'
                : 'landed',
        diff: w >= 1 && (w > 1 || state.approval !== 'pending') ? { add: goal.implB.add, del: goal.implB.del } : null,
        statText: w === 0 ? 'Queued' : 'Needs approval',
        statSuffix:
          w === 3
            ? 'Landed ✓'
            : w === 1 && state.approval === 'denied'
              ? 'No test run'
              : w >= 2
                ? 'Ready'
                : '',
        statClass: w === 1 && state.approval === 'pending' ? 'stat-warn' : w >= 2 ? 'stat-verified' : '',
        subnote:
          w === 1 && state.approval === 'pending'
            ? 'Waiting for human approval on `' + goal.approvalCmd + '`'
            : w === 3
              ? isCloud
                ? 'Patch bundle merged · sandbox released'
                : 'Merged to main · worktree hibernated'
              : '',
      },
    ]

    if (state.reviewer) {
      tasks.push({
        title: goal.reviewer,
        role: 'Reviewer',
        harness: preset.harnesses.reviewer,
        isolation: 'shared · read-only',
        status: w < 2 ? 'planned' : w === 2 ? 'verified' : 'landed',
        statText: w === 0 ? 'Gate armed' : w === 1 ? 'Waiting' : 'Verified ✓',
        statClass: w >= 2 ? 'stat-verified' : '',
        subnote:
          w >= 2 ? 'Audited SHA ' + goal.reviewSha + ' · ' + goal.reviewFinding + ' resolved' : '',
      })
    }

    const fragment = document.createDocumentFragment()
    tasks.forEach((t) => fragment.append(buildTaskRow(t)))
    taskList.replaceChildren(fragment)

    // Telemetry Footer
    const activeCount = w === 0 ? 1 : w === 1 ? 2 : w === 2 ? (state.reviewer ? 2 : 0) : 0
    activeWorkersEl.textContent = activeCount + '/4'
    guardrailsEl.textContent = '3 fix waves max · Depth 1'

    updateTransport()
  }

  function setWave(index, opts = {}) {
    const clamped = Math.max(0, Math.min(3, index))
    if (!opts.keepPlaying) stopPlayback()
    state.wave = clamped
    if (clamped === 0) state.approval = 'pending'
    if (clamped === 3) {
      captainLog.textContent = '“Mission landed on main! Worktrees tucked away safely.”'
    } else if (clamped === 2 && state.reviewer) {
      captainLog.textContent = '“Reviewer caught a subtle edge case—fixing in place.”'
    } else if (clamped === 1) {
      captainLog.textContent = '“Two writers fanned out. One command needs your approval.”'
    } else {
      captainLog.textContent = '“Aye! Ready for Wave 1.”'
    }
    render()
    if (opts.announce !== false) {
      announce(WAVE_LABELS[clamped] + '. ' + GOALS[state.goal].title + '.')
    }
    if (state.playing) scheduleNextWave(clamped === 2 ? 3200 : 2500)
  }

  // Event listeners
  captainTiles.forEach((tile, i) => {
    tile.addEventListener('click', () => {
      clearInterval(state.shuffleTimer)
      state.shuffleTimer = null
      captainTiles.forEach((b) => b.classList.remove('shuffling'))
      setCaptain(i, { fromUser: true })
    })
  })

  captainSaluteBtn.addEventListener('click', triggerSalute)
  randomBtn.addEventListener('click', pickRandomCaptain)

  presetButtons.forEach((b) => {
    b.addEventListener('click', () => {
      stopPlayback()
      state.preset = b.dataset.preset
      state.reviewer = PRESETS[state.preset].defaultReviewer
      render()
      announce(PRESETS[state.preset].name + ' preset selected.')
    })
  })

  reviewerToggle.addEventListener('click', () => {
    state.reviewer = !state.reviewer
    render()
    announce('Reviewer gate ' + (state.reviewer ? 'enabled' : 'disabled') + '.')
  })

  goalButtons.forEach((b) => {
    b.addEventListener('click', () => {
      stopPlayback()
      state.goal = Number(b.dataset.goal)
      state.approval = 'pending'
      render()
      announce('Mission goal set to ' + GOALS[state.goal].title + '.')
    })
  })

  waveButtons.forEach((b) => {
    b.addEventListener('click', () => setWave(Number(b.dataset.wave)))
  })

  allowBtn.addEventListener('click', () => {
    state.approval = 'allowed'
    captainLog.textContent = '“Permission granted. Worker test suite green!”'
    render()
    announce(GOALS[state.goal].allowSummary)
    if (state.playing) scheduleNextWave(1250)
  })

  denyBtn.addEventListener('click', () => {
    state.approval = 'denied'
    captainLog.textContent = '“Copy that—command denied. Steering worker onward.”'
    render()
    announce(GOALS[state.goal].denySummary)
    if (state.playing) scheduleNextWave(1250)
  })

  playBtn.addEventListener('click', () => {
    if (state.playing) {
      stopPlayback()
      announce('Mission playback paused.')
      return
    }
    if (state.wave === 3) {
      state.wave = 0
      state.approval = 'pending'
    }
    state.playing = true
    render()
    announce('Playing simulated mission.')
    scheduleNextWave(state.wave === 0 ? 1500 : 2000)
  })

  restartBtn.addEventListener('click', () => {
    stopPlayback()
    state.approval = 'pending'
    setWave(0)
    announce('Mission restarted at Wave 1.')
  })

  // Respect Cielon global motion pause, reduced motion, tab visibility, and viewport.
  function handleMotionPause() {
    if (still()) {
      clearInterval(state.shuffleTimer)
      state.shuffleTimer = null
      captainTiles.forEach((b) => b.classList.remove('shuffling'))
      stopPlayback()
    }
  }
  document.addEventListener('cielon-motion', handleMotionPause)
  reduce.addEventListener('change', handleMotionPause)
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) stopPlayback()
  })
  new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) stopPlayback()
  }).observe(section)

  setCaptain(0)
  render()
})()
