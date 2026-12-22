;(() => {
  const rootEl = document.documentElement
  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)')
  const isMotionDisabled = () => reducedMotion.matches || rootEl.classList.contains('paused')

  /* ========================================================================
     1. Orchid Editorial Narrative (#orchestrate) — active row & 5-petal progress
     ======================================================================== */
  const initOrchid = () => {
    const section = document.querySelector('#orchestrate')
    if (!section) return
    const rows = [...section.querySelectorAll('[data-orchid-row]')]
    const dividers = [...section.querySelectorAll('[data-orchid-divider]')]
    if (!rows.length) return

    let activeIndex = 0
    let rafId = 0

    const desktopQuery = matchMedia('(min-width: 1024px)')

    const setActiveRow = (idx) => {
      activeIndex = idx
      rows.forEach((row, i) => {
        row.dataset.active = String(i === idx)
      })
      dividers.forEach((div, dIdx) => {
        const petals = div.querySelectorAll('[data-petal]')
        // Divider 0 separates Row 0 & Row 1; Divider 1 separates Row 1 & Row 2.
        const passed = idx > dIdx
        const approaching = idx === dIdx
        petals.forEach((p, pIdx) => {
          const lit = passed || (approaching && pIdx === 2)
          p.dataset.lit = String(lit)
        })
      })
    }

    const syncMode = () => {
      const enable = desktopQuery.matches && !isMotionDisabled()
      section.classList.toggle('has-orchid-motion', enable)
      if (!enable) {
        rows.forEach((row) => {
          row.dataset.active = 'true'
        })
        dividers.forEach((div) => {
          div.querySelectorAll('[data-petal]').forEach((p, pIdx) => {
            p.dataset.lit = String(pIdx === 2)
          })
        })
      } else {
        updateFromScroll()
      }
    }

    const updateFromScroll = () => {
      rafId = 0
      if (!section.classList.contains('has-orchid-motion')) return
      const mid = window.innerHeight * 0.48
      let bestIdx = 0
      let bestDist = Infinity
      rows.forEach((row, i) => {
        const rect = row.getBoundingClientRect()
        const center = rect.top + rect.height / 2
        const dist = Math.abs(center - mid)
        if (dist < bestDist) {
          bestDist = dist
          bestIdx = i
        }
      })
      if (bestIdx !== activeIndex) setActiveRow(bestIdx)
      // Also smoothly illuminate petals based on divider position relative to viewport center.
      dividers.forEach((div) => {
        const rect = div.getBoundingClientRect()
        const progress = Math.max(0, Math.min(1, (window.innerHeight * 0.72 - rect.top) / (window.innerHeight * 0.44)))
        const litCount = Math.round(progress * 5)
        const petals = div.querySelectorAll('[data-petal]')
        petals.forEach((p, pIdx) => {
          // Illuminate symmetrically from center outward or left-to-right as you cross
          const order = [2, 1, 3, 0, 4]
          p.dataset.lit = String(order.indexOf(pIdx) < litCount)
        })
      })
    }

    const onScroll = () => {
      if (!rafId && section.classList.contains('has-orchid-motion')) {
        rafId = requestAnimationFrame(updateFromScroll)
      }
    }

    window.addEventListener('scroll', onScroll, { passive: true })
    window.addEventListener('resize', onScroll, { passive: true })
    desktopQuery.addEventListener('change', syncMode)
    reducedMotion.addEventListener('change', syncMode)
    document.addEventListener('cielon-motion', syncMode)

    setActiveRow(0)
    syncMode()
  }

  /* ========================================================================
     2. Microsoft AI Sticky 3D Scroll-Flight Showcase (#showcase)
     ======================================================================== */
  const initModelsShowcase = () => {
    const root = document.querySelector('[data-models-root]')
    if (!root) return

    const track = root.querySelector('[data-models-track]')
    const intro = root.querySelector('[data-models-intro]')
    const heading = root.querySelector('[data-models-heading]')
    const stage = root.querySelector('[data-models-stage]')
    const comp = root.querySelector('[data-models-comp]')
    const grid = root.querySelector('[data-models-grid]')
    const cta = root.querySelector('[data-models-cta]')
    const cards = [...root.querySelectorAll('[data-models-card]')]

    if (!track || !intro || !heading || !stage || !comp || !grid || !cta) return

    // Exact Microsoft AI block-models constants
    const W = {
      landLower: 0.16,
      textBand: 0.24,
      startDistance: 1.05,
      curve: 0.16,
      spread: 1.15,
      sideExtra: 0.1,
      bottomExtra: 0.05,
      bank: 9,
      swing: 16,
      tilt: 14,
      startScale: 0.9,
      depth: -160,
      startOpacity: 0.3,
      blur: 3,
      stagger: 0.06,
      tileStart: 0.14,
      landAt: 0.7,
      pushEnd: 0.16,
      recede: 0.82,
      textOutEnd: 0.46,
      textBlur: 6,
      scrollLength: 3,
      extraLength: 0.8,
      smoothing: 0.82,
      drift: 60,
      zoom: 1.03,
    }

    const HEADER_OFFSET = 88
    const BOTTOM_PAD = 16
    const FLIGHT_SPAN = W.landAt - W.tileStart - W.stagger * 3
    const POINTER_THRESHOLD = 1 / 1.4
    const MAX_TRAVEL_MULT = 1.5
    const CTA_DESIRED_GAP = 52

    const clamp = (v, min, max) => Math.max(min, Math.min(max, v))
    const easeOutQuart = (e) => 1 - (1 - e) ** 4
    const easeOutCubic = (e) => 1 - (1 - e) ** 3
    const easeOutSine = (e) => Math.sin((e * Math.PI) / 2)

    let animating = false
    let focusDisabled = false
    let motionDisabled = rootEl.classList.contains('paused')
    let inView = false
    let rafId = 0
    let lastFrame = 0
    let currentProgress = 0
    let targetProgress = 0

    // Geometry state solved by placeComposition()
    let geom = {
      a: window.innerHeight,
      d: 0,
      g: 0,
      m: 0,
      h: W.drift,
      l: 0,
      o: W.scrollLength,
      gridTop: HEADER_OFFSET,
      tiles: [],
    }

    const hasVisibleFocusInside = () => {
      const active = document.activeElement
      if (!active || !root.contains(active)) return false
      try {
        return active.matches(':focus-visible')
      } catch {
        return false
      }
    }

    const canAnimate = () =>
      !focusDisabled &&
      !hasVisibleFocusInside() &&
      !motionDisabled &&
      !reducedMotion.matches &&
      window.innerWidth > 1000 &&
      cards.length >= 6 &&
      !!intro.querySelector('h2') &&
      !!grid.querySelector('img')

    const clearInlineStyles = () => {
      heading.style.transform = ''
      heading.style.opacity = ''
      heading.style.filter = ''
      heading.style.visibility = ''
      comp.style.transform = ''
      cards.forEach((card) => {
        card.style.transform = ''
        card.style.opacity = ''
        card.style.filter = ''
        card.style.pointerEvents = ''
      })
      root.style.removeProperty('--models-viewport')
      root.style.removeProperty('--models-height')
      root.style.removeProperty('--models-intro-top')
      root.style.removeProperty('--models-grid-top')
      root.style.removeProperty('--models-cta-gap')
    }

    const placeComposition = () => {
      if (!animating) return
      const a = window.innerHeight
      const stageW = stage.clientWidth || window.innerWidth
      const d = intro.offsetHeight
      const g = grid.offsetHeight
      const c = CTA_DESIRED_GAP

      const idealTop = a / 2 - g / 2 + a * W.landLower
      const gridTop = Math.max(HEADER_OFFSET, idealTop)
      const m = gridTop - a / 2

      // Solve required upward drift h so bottom row lands cleanly above viewport bottom
      const bottomAtBaseDrift = a / 2 + W.zoom * (m + g) - W.drift
      const overflow = Math.max(0, bottomAtBaseDrift - (a - BOTTOM_PAD))
      const maxTravel = Math.max(W.drift, (a - HEADER_OFFSET - BOTTOM_PAD) * MAX_TRAVEL_MULT)
      const h = Math.min(W.drift + overflow, maxTravel)

      const extraRatio = overflow > 0 ? clamp(overflow / (a * 0.75), 0, W.extraLength) : 0
      const o = W.scrollLength + extraRatio
      const l = clamp((a - d) / 2 / (o * a), 0, W.tileStart)

      const trackHeight = a + (1 - l) * o * a
      const introTop = (a - d) / 2
      const gridTopVar = a / 2 + m
      const ctaGap = c - (a / 2 + h - W.zoom * (m + g))

      root.style.setProperty('--models-viewport', a.toFixed(2) + 'px')
      root.style.setProperty('--models-height', trackHeight.toFixed(2) + 'px')
      root.style.setProperty('--models-intro-top', introTop.toFixed(2) + 'px')
      root.style.setProperty('--models-grid-top', gridTopVar.toFixed(2) + 'px')
      root.style.setProperty('--models-cta-gap', ctaGap.toFixed(2) + 'px')

      // Compute per-card 3D flight vectors from natural grid positions
      const gridW = grid.offsetWidth || Math.min(1240, stageW - 96)
      const gridLeft = (stageW - gridW) / 2
      const bandHalf = (a * W.textBand) / 2

      const tiles = cards.map((card, i) => {
        const cx = gridLeft + card.offsetLeft + card.offsetWidth / 2 - stageW / 2
        const cy = gridTop + card.offsetTop + card.offsetHeight / 2 - a / 2
        const nx = cx / (gridW / 2)
        const side = nx < -0.15 ? -1 : nx > 0.15 ? 1 : 0
        const row = Math.floor(i / 3)
        const isBottom = row >= 2

        // Rank 0..3 matching FLIGHT_SPAN = W.landAt - W.tileStart - W.stagger * 3
        let rank = 0
        if (row === 0) rank = side === 0 ? 1 : 0
        else if (row === 1) rank = side === 0 ? 2 : 1.5
        else rank = 3

        const dirX = side
        let dirY = row === 0 ? -1 : isBottom ? 1 : side === 0 ? 1 : 0.22
        if (Math.abs(cy) < bandHalf && side !== 0) {
          dirY = cy < 0 ? -0.35 : 0.35
        }

        const dx = dirX * (stageW * 0.54 * W.startDistance * W.spread + stageW * W.sideExtra)
        const dy = dirY * (a * 0.52 * W.startDistance + (isBottom ? a * W.bottomExtra : 0))

        // Bowed quadratic arc perpendicular offset (4 * eased * (1 - eased))
        const curveX = -dirY * stageW * W.curve * 0.45 * (dirX === 0 ? (i % 2 === 0 ? 1 : -1) : dirX)
        const curveY = -Math.abs(dirX) * a * W.curve

        return {
          card,
          start: W.tileStart + rank * W.stagger,
          dx,
          dy,
          curveX,
          curveY,
          dirX,
          dirY,
        }
      })

      geom = { a, d, g, m, h, l, o, gridTop, tiles }
    }

    const readTargetProgress = () => {
      const rect = track.getBoundingClientRect()
      const totalScroll = geom.o * geom.a
      if (totalScroll <= 0) return 0
      const lead = geom.l * totalScroll
      return clamp((lead - rect.top) / totalScroll, 0, 1)
    }

    const renderFrame = (p) => {
      // 1. Intro heading push + recede with blur
      if (p <= W.pushEnd) {
        const push = easeOutSine(clamp(p / W.pushEnd, 0, 1))
        const sc = 1 + 0.02 * push
        heading.style.transform = `scale(${sc.toFixed(4)})`
        heading.style.opacity = '1'
        heading.style.filter = ''
        heading.style.visibility = ''
      } else if (p < W.textOutEnd) {
        const out = easeOutCubic(clamp((p - W.pushEnd) / (W.textOutEnd - W.pushEnd), 0, 1))
        const sc = 1.02 - (1.02 - W.recede) * out
        const op = 1 - out
        const bl = W.textBlur * out
        heading.style.transform = `scale(${sc.toFixed(4)})`
        heading.style.opacity = op.toFixed(4)
        heading.style.filter = bl > 0.05 ? `blur(${bl.toFixed(2)}px)` : ''
        heading.style.visibility = ''
      } else {
        heading.style.transform = `scale(${W.recede})`
        heading.style.opacity = '0'
        heading.style.filter = `blur(${W.textBlur}px)`
        heading.style.visibility = 'hidden'
      }

      // 2. Per-card 3D arc flight
      for (let i = 0; i < geom.tiles.length; i++) {
        const t = geom.tiles[i]
        const raw = clamp((p - t.start) / FLIGHT_SPAN, 0, 1)
        if (raw >= 1) {
          t.card.style.transform = ''
          t.card.style.opacity = '1'
          t.card.style.filter = ''
          t.card.style.pointerEvents = ''
          continue
        }
        const eased = easeOutQuart(raw)
        const inv = 1 - eased
        const bow = 4 * eased * (1 - eased)

        const tx = t.dx * inv + t.curveX * bow
        const ty = t.dy * inv + t.curveY * bow
        const tz = W.depth * inv
        const rx = (t.dirY === 0 ? 1 : Math.sign(t.dirY)) * W.tilt * inv
        const ry = -t.dirX * W.swing * inv
        const rz = t.dirX * W.bank * inv
        const sc = W.startScale + (1 - W.startScale) * eased
        const op = raw <= 0 ? 0 : W.startOpacity + (1 - W.startOpacity) * easeOutSine(raw)
        const bl = W.blur * inv

        t.card.style.transform =
          `translate3d(${tx.toFixed(2)}px, ${ty.toFixed(2)}px, ${tz.toFixed(2)}px) ` +
          `rotateX(${rx.toFixed(2)}deg) rotateY(${ry.toFixed(2)}deg) rotateZ(${rz.toFixed(2)}deg) ` +
          `scale(${sc.toFixed(4)})`
        t.card.style.opacity = op.toFixed(4)
        t.card.style.filter = bl > 0.05 ? `blur(${bl.toFixed(2)}px)` : ''
        t.card.style.pointerEvents = raw >= POINTER_THRESHOLD ? '' : 'none'
      }

      // 3. Post-land composition drift & gentle zoom (landAt -> 1)
      if (p <= W.landAt) {
        comp.style.transform = ''
      } else {
        const settle = easeOutCubic(clamp((p - W.landAt) / (1 - W.landAt), 0, 1))
        const driftY = -geom.h * settle
        const zoomScale = 1 + (W.zoom - 1) * settle
        comp.style.transform = `translate3d(0, ${driftY.toFixed(2)}px, 0) scale(${zoomScale.toFixed(4)})`
      }
    }

    const stopLoop = () => {
      if (rafId) {
        cancelAnimationFrame(rafId)
        rafId = 0
      }
      lastFrame = 0
    }

    const tick = (now) => {
      rafId = 0
      if (!animating) return
      targetProgress = readTargetProgress()
      const dt = lastFrame ? clamp((now - lastFrame) * 0.06, 0, 4) : 1
      lastFrame = now

      const diff = targetProgress - currentProgress
      if (Math.abs(diff) <= 1e-5) {
        currentProgress = targetProgress
        renderFrame(currentProgress)
        lastFrame = 0
        return
      }

      const blend = 1 - W.smoothing ** dt
      currentProgress += diff * blend
      if (Math.abs(targetProgress - currentProgress) <= 1e-5) {
        currentProgress = targetProgress
      }
      renderFrame(currentProgress)

      if (inView || Math.abs(targetProgress - currentProgress) > 1e-5) {
        rafId = requestAnimationFrame(tick)
      } else {
        lastFrame = 0
      }
    }

    const kickLoop = () => {
      if (!animating || rafId) return
      rafId = requestAnimationFrame(tick)
    }

    const enableAnimation = () => {
      if (animating) return
      animating = true
      root.classList.add('is-animating')
      placeComposition()
      targetProgress = readTargetProgress()
      currentProgress = targetProgress
      renderFrame(currentProgress)
    }

    const disableAnimation = (preserveEl = null) => {
      if (!animating) return
      const beforeTop = preserveEl ? preserveEl.getBoundingClientRect().top : null
      stopLoop()
      animating = false
      root.classList.remove('is-animating')
      clearInlineStyles()
      if (preserveEl && beforeTop !== null) {
        const afterTop = preserveEl.getBoundingClientRect().top
        const delta = afterTop - beforeTop
        if (Math.abs(delta) > 1) {
          window.scrollBy({ top: delta, behavior: 'instant' })
        }
      }
    }

    const syncEligibility = (preserveEl = null) => {
      if (canAnimate()) {
        if (!animating) enableAnimation()
        else {
          placeComposition()
          targetProgress = readTargetProgress()
          currentProgress = targetProgress
          renderFrame(currentProgress)
        }
      } else {
        disableAnimation(preserveEl)
      }
    }

    // Eagerly decode card artwork as the visitor approaches #showcase
    const artworkObserver = new IntersectionObserver(
      (entries) => {
        if (!entries.some((e) => e.isIntersecting)) return
        artworkObserver.disconnect()
        grid.querySelectorAll('img').forEach((img) => {
          img.loading = 'eager'
          if (img.decode) img.decode().catch(() => {})
        })
      },
      { rootMargin: '100% 0px' },
    )
    artworkObserver.observe(root)

    // Activate RAF loop only when near/in viewport
    const visibilityObserver = new IntersectionObserver(
      ([entry]) => {
        inView = entry.isIntersecting
        if (inView && animating) kickLoop()
        else if (!inView) stopLoop()
      },
      { rootMargin: '100px 0px' },
    )
    visibilityObserver.observe(root)

    // Remeasure when intro or grid dimensions change
    if (typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(() => {
        if (!animating) return
        placeComposition()
        targetProgress = readTargetProgress()
        currentProgress = targetProgress
        renderFrame(currentProgress)
      })
      ro.observe(intro)
      ro.observe(grid)
    }

    // Disable animation cleanly for keyboard focus-visible navigation while preserving scroll position
    root.addEventListener('focusin', (e) => {
      const target = e.target
      if (!target || typeof target.matches !== 'function') return
      let visible = false
      try {
        visible = target.matches(':focus-visible')
      } catch {
        visible = false
      }
      if (visible) {
        focusDisabled = true
        syncEligibility(target)
      }
    })

    // Global motion / reduced-motion / fonts / viewport listeners
    document.addEventListener('cielon-motion', () => {
      motionDisabled = rootEl.classList.contains('paused')
      syncEligibility()
    })

    reducedMotion.addEventListener('change', () => syncEligibility())

    if (document.fonts && typeof document.fonts.addEventListener === 'function') {
      document.fonts.addEventListener('loadingdone', () => {
        if (animating) {
          placeComposition()
          targetProgress = readTargetProgress()
          currentProgress = targetProgress
          renderFrame(currentProgress)
        }
      })
    }

    window.addEventListener(
      'scroll',
      () => {
        if (animating && inView) kickLoop()
      },
      { passive: true },
    )

    window.addEventListener(
      'resize',
      () => {
        syncEligibility()
      },
      { passive: true },
    )

    syncEligibility()
  }

  initOrchid()
  initModelsShowcase()
})()
