;(() => {
  const rootEl = document.documentElement
  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)')
  const isMotionDisabled = () => reducedMotion.matches || rootEl.classList.contains('paused')

  // Keep the floating controls clear of wide content, including when paused.
  const wideSections = new Set()
  const dockObserver = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) {
      if (isIntersecting) wideSections.add(target)
      else wideSections.delete(target)
    }
    rootEl.classList.toggle('compact-dock', wideSections.size > 0)
  })
  document.querySelectorAll('#demo, #navigators, #orchestrate, #showcase').forEach((section) => {
    dockObserver.observe(section)
  })

  /* ========================================================================
     1. Orchid Editorial Narrative (#orchestrate) — active row & 5-petal progress
     ======================================================================== */
  const initOrchid = () => {
    const section = document.querySelector('#orchestrate')
    if (!section) return
    const rows = [...section.querySelectorAll('[data-orchid-row]')]
    const dividers = [...section.querySelectorAll('[data-orchid-divider]')]
    if (!rows.length) return

    const petals = dividers.map((divider) => [...divider.querySelectorAll('[data-petal]')])
    const order = [2, 1, 3, 0, 4]
    let activeIndex = -1
    let rafId = 0

    const desktopQuery = matchMedia('(min-width: 1024px)')

    const setActiveRow = (idx) => {
      activeIndex = idx
      rows.forEach((row, i) => {
        row.dataset.active = String(i === idx)
      })
    }

    const lightPetals = (index, count) => {
      for (const [rank, position] of order.entries()) {
        const petal = petals[index][position]
        const lit = String(rank < count)
        if (petal.dataset.lit !== lit) petal.dataset.lit = lit
      }
    }

    const syncMode = () => {
      const enable = desktopQuery.matches && !isMotionDisabled()
      section.classList.toggle('has-orchid-motion', enable)
      if (!enable) {
        activeIndex = -1
        rows.forEach((row) => {
          row.dataset.active = 'true'
        })
        dividers.forEach((_, i) => lightPetals(i, 1))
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
      dividers.forEach((div, i) => {
        const rect = div.getBoundingClientRect()
        const progress = Math.max(0, Math.min(1, (window.innerHeight * 0.72 - rect.top) / (window.innerHeight * 0.44)))
        lightPetals(i, Math.round(progress * 5))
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

    const clamp = (v, min = 0, max = 1) => Math.max(min, Math.min(max, v))
    const sign = (v) => Math.abs(v) < 1e-6 ? 0 : Math.sign(v)
    const easeOutQuart = (v) => 1 - (1 - v) ** 4
    const easeOutCubic = (v) => 1 - (1 - v) ** 3
    const blur = (v) => v > 0.05 ? `blur(${v.toFixed(2)}px)` : 'none'
    const flightProgress = (tile, n) =>
      clamp(((tile.extra ? n : clamp(n)) - W.tileStart - tile.rank * W.stagger) / FLIGHT_SPAN)
    const closeProgress = (n) =>
      easeOutCubic(clamp((clamp(n) - W.pushEnd) / (W.landAt + 0.08 - W.pushEnd)))
    const driftProgress = (p, total) => {
      const start = clamp(W.tileStart * W.scrollLength / total, 0, 0.9)
      const r = clamp((p - start) / (1 - start))
      return (r < 0.2 ? r * r / 0.4 : r - 0.1) / 0.9
    }
    const zoom = (drift) => 1 + (W.zoom - 1) * drift

    let geometry = null
    let focusDisabled = false
    let inView = false
    let layoutFrame = 0
    let motionFrame = 0
    let lastFrame = 0
    let current = 0
    let headingCurrent = 0

    const canAnimate = () =>
      !focusDisabled &&
      !root.querySelector(':focus-visible') &&
      !isMotionDisabled() &&
      window.innerWidth > 1000 &&
      cards.length >= 6 &&
      !!intro.querySelector('h2') &&
      !!grid.querySelector('img')

    // Intersect the offsets that let each interactive tile fit between the
    // header and the bottom gutter at some point during the scroll.
    const placeComposition = (tiles, { height, total, open, preferred, travel }) => {
      const top = HEADER_OFFSET + BOTTOM_PAD - height / 2
      const bottom = height / 2 - BOTTOM_PAD
      const bounds = (distance) => {
        let lower = -Infinity
        let upper = Infinity
        for (const tile of tiles) {
          let min = Infinity
          let max = -Infinity
          for (let i = 0; i <= 200; i++) {
            const p = i / 200
            const n = p * total / W.scrollLength
            if (flightProgress(tile, n) < POINTER_THRESHOLD) continue
            const drift = driftProgress(p, total)
            const scale = zoom(drift)
            const gap = tile.extra ? 0 : (tile.row ? open : -open) * (1 - closeProgress(n))
            min = Math.min(min, (distance * drift + top) / scale - tile.top - gap)
            max = Math.max(max, (distance * drift + bottom) / scale - tile.top - tile.height - gap)
          }
          lower = Math.max(lower, min)
          upper = Math.min(upper, max)
        }
        return lower <= upper ? { lower, upper } : null
      }

      let range = bounds(travel)
      if (!range) {
        let low = travel
        let high = travel * MAX_TRAVEL_MULT
        if (!bounds(high)) return null
        while (high - low > 1) {
          const mid = (low + high) / 2
          if (bounds(mid)) high = mid
          else low = mid
        }
        travel = high
        range = bounds(travel)
      }
      return { travel, offset: clamp(preferred, range.lower, range.upper) }
    }

    const flightPath = (tile, offset, open, { height, total, travel }, stageWidth) => {
      const { card, column, row, extra, rank } = tile
      const x = column ? tile.x : 0
      const closedY = offset + tile.top + tile.height / 2
      const y = extra ? closedY : closedY + (row ? open : -open)
      const landing = clamp((W.tileStart + rank * W.stagger + FLIGHT_SPAN) * W.scrollLength / total)
      const landingY = extra ? y - travel * driftProgress(landing, total) : y

      // Side cards enter diagonally from the nearest edge. Bow the arc
      // perpendicular to its direction, accounting for the extra row's drift.
      const dx = column * Math.SQRT1_2
      const dy = (row ? 1 : -1) * (column ? Math.SQRT1_2 : 1)
      const toSide = column ? (stageWidth / 2 + tile.width * 0.62 - column * x) / Math.abs(dx) : Infinity
      const toEdge = (height / 2 + tile.height * 0.62 - sign(dy) * landingY) / Math.abs(dy)
      const distance = Math.min(toSide, toEdge) * W.startDistance +
        (column ? height * W.sideExtra : 0) + (row ? height * W.bottomExtra : 0)
      const sx = x + dx * distance + x * (W.spread - 1)
      const sy = y + dy * distance
      const bend = sign(dx * landingY - dy * x) * W.curve * Math.hypot(sx - x, sy - y)
      return {
        card, column, extra, rank, height: tile.height, x, y, closedY,
        sx, sy, dy, bx: -dy * bend, by: dx * bend,
      }
    }

    const pose = (path, p) => {
      const n = p * geometry.total / W.scrollLength
      const linear = flightProgress(path, n)
      const y = path.extra ? path.y : path.y + (path.closedY - path.y) * closeProgress(n)
      const eased = easeOutQuart(linear)
      const bow = 4 * eased * (1 - eased)
      return {
        linear, eased,
        x: path.sx + (path.x - path.sx) * eased + path.bx * bow,
        y: path.sy + (y - path.sy) * eased + path.by * bow,
      }
    }

    // Check the actual curved paths as well as the grid bounds. Very short
    // viewports can have a feasible offset but never expose an entire card.
    const isShown = (path) => {
      const { height, total, travel } = geometry
      for (let i = 0; i <= 200; i++) {
        const p = i / 200
        const { linear, y } = pose(path, p)
        if (linear < POINTER_THRESHOLD) continue
        const drift = driftProgress(p, total)
        const scale = zoom(drift)
        if (scale * (y - path.height / 2) - travel * drift >= HEADER_OFFSET - height / 2 - 0.5 &&
            scale * (y + path.height / 2) - travel * drift <= height / 2 + 0.5) return true
      }
      return false
    }

    const renderMotion = (p, t = p) => {
      const { total, travel, paths, ctaGap } = geometry
      const drift = driftProgress(p, total)
      const compScale = zoom(drift)
      comp.style.transform = `translate3d(0, ${(-travel * drift).toFixed(2)}px, 0) scale(${compScale.toFixed(4)})`

      // A large scroll jump can bring the CTA onscreen before the smoothed
      // composition catches up. Reveal it as the last row clears its gutter.
      const clearance = ctaGap - travel * (1 - drift)
      const reveal = clamp(clearance / (ctaGap / 2))
      cta.style.opacity = reveal.toFixed(3)
      cta.style.pointerEvents = reveal < 1 ? 'none' : ''

      const headingDrift = driftProgress(t, total)
      const c = clamp((clamp(t * total / W.scrollLength) - W.pushEnd) / (W.textOutEnd - W.pushEnd))
      const recede = easeOutCubic(c)
      const opacity = 1 - Math.sin(c * Math.PI / 2)
      const scale = (1 + (W.recede - 1) * recede) * zoom(headingDrift)
      heading.style.opacity = opacity.toFixed(3)
      heading.style.pointerEvents = opacity < 0.3 ? 'none' : ''
      heading.style.filter = blur(W.textBlur * recede)
      heading.style.transform = `translateY(${(-travel * headingDrift).toFixed(2)}px) scale(${scale.toFixed(4)})`

      let settled = true
      for (const path of paths) {
        const { x, y, linear, eased } = pose(path, p)
        // Mask the part of the title behind the translucent leading card.
        // Project its lower edge into title coordinates without a layout read.
        if (path.rank === 0 && opacity > 0) {
          const edge = (compScale * (y + path.height / 2) - travel * (drift - headingDrift)) / scale
          heading.style.maskImage = `linear-gradient(transparent calc(50% + ${edge.toFixed(2)}px), black calc(50% + ${(edge + 12).toFixed(2)}px))`
        }
        const tx = x - path.x
        const ty = y - path.closedY
        const remaining = 1 - eased
        const style = path.card.style
        const landed = linear >= 1 && Math.abs(tx) < 0.01 && Math.abs(ty) < 0.01
        if (!landed) settled = false
        style.transform = landed ? 'none' :
          `translate3d(${tx.toFixed(2)}px, ${ty.toFixed(2)}px, ${(W.depth * remaining).toFixed(1)}px) ` +
          `rotateX(${(W.tilt * remaining * sign(path.dy)).toFixed(2)}deg) ` +
          `rotateY(${(-W.swing * remaining * path.column).toFixed(2)}deg) ` +
          `rotateZ(${(W.bank * remaining * path.column * sign(path.dy)).toFixed(2)}deg) ` +
          `scale(${(W.startScale + (1 - W.startScale) * eased).toFixed(4)})`
        style.opacity = path.extra && linear <= 0 ? '0' :
          (W.startOpacity + (1 - W.startOpacity) * clamp(linear * 1.8)).toFixed(3)
        style.filter = blur(W.blur * (1 - clamp(linear * 1.4)))
        style.pointerEvents = linear >= POINTER_THRESHOLD ? 'auto' : 'none'
      }
      stage.classList.toggle('is-settled', settled)
    }

    const scrollProgress = () => {
      const { height, total, start } = geometry
      return clamp(start - track.getBoundingClientRect().top / (total * height), start, 1)
    }

    const stopMotion = () => {
      cancelAnimationFrame(motionFrame)
      motionFrame = 0
      lastFrame = 0
    }

    const snap = () => {
      stopMotion()
      current = headingCurrent = scrollProgress()
      renderMotion(current)
    }

    const step = (now) => {
      motionFrame = 0
      const dt = lastFrame ? clamp((now - lastFrame) * 0.06, 0, 4) : 1
      lastFrame = now
      const target = scrollProgress()
      const blend = 1 - W.smoothing ** dt
      current = target <= geometry.start ? target : current + (target - current) * blend
      headingCurrent += (target - headingCurrent) * blend
      if (Math.abs(target - current) < 1e-5) current = target
      if (Math.abs(target - headingCurrent) < 1e-5) headingCurrent = target
      renderMotion(current, headingCurrent)
      if (current !== target || headingCurrent !== target) motionFrame = requestAnimationFrame(step)
      else lastFrame = 0
    }

    const resetPresentation = () => {
      stopMotion()
      geometry = null
      root.classList.remove('is-animating')
      stage.classList.remove('is-settled')
      heading.style.removeProperty('mask-image')
      for (const name of ['height', 'viewport', 'intro-top', 'grid-top', 'cta-gap']) {
        root.style.removeProperty('--models-' + name)
      }
      for (const el of [comp, heading, cta, ...cards]) {
        for (const property of ['transform', 'filter', 'opacity', 'pointer-events']) {
          el.style.removeProperty(property)
        }
      }
    }

    const startPresentation = () => {
      const rect = grid.getBoundingClientRect()
      const tiles = cards.map((card, i) => {
        const box = card.getBoundingClientRect()
        return {
          card, row: Math.floor(i / 3), top: box.top - rect.top,
          width: box.width, height: box.height,
          x: box.left + box.width / 2 - rect.left - rect.width / 2,
        }
      })
      const rowTop = (row) => tiles[row * 3].top
      const rowBottom = (row) => Math.max(...tiles.filter(t => t.row === row).map(t => t.top + t.height))
      if (tiles.some(t => Math.abs(t.top - rowTop(t.row)) > 1)) return
      const rows = tiles.at(-1).row + 1
      const height = window.innerHeight
      const total = W.scrollLength + W.extraLength * (rows - 2)
      const maxAbsX = Math.max(...tiles.slice(0, 6).map(t => Math.abs(t.x))) || 1
      for (const tile of tiles) {
        const { row, x } = tile
        const extra = row > 1
        const column = Math.abs(x) / maxAbsX > 0.01 ? sign(x) : 0
        tile.extra = extra
        tile.column = column
        tile.rank = extra ? 4 + (row - 2) * 2 + Math.abs(column) : (column ? 2 : 0) + row
      }

      const ctaGap = parseFloat(getComputedStyle(cta).marginTop)
      const start = W.tileStart * W.scrollLength / total
      root.style.setProperty('--models-viewport', height + 'px')
      root.style.setProperty('--models-height', height + (1 - start) * total * height + 'px')
      root.classList.add('is-animating')
      const stageWidth = stage.clientWidth
      const headingHeight = heading.offsetHeight
      root.style.setProperty('--models-intro-top', (height - headingHeight) / 2 + 'px')
      const open = (Math.max(W.textBand * height, headingHeight) + rowTop(1) - rowBottom(0)) / 2
      const placement = placeComposition(tiles, {
        height, total, open,
        preferred: W.landLower * height - (rowTop(0) + rowBottom(1)) / 2,
        travel: W.drift + rowTop(rows - 2) - rowTop(0),
      })
      if (!placement) return resetPresentation()

      const { travel, offset } = placement
      const gridHeight = Math.max(...tiles.map(t => t.top + t.height))
      root.style.setProperty('--models-grid-top', height / 2 + offset + 'px')
      root.style.setProperty('--models-cta-gap', ctaGap - (height / 2 + travel - W.zoom * (offset + gridHeight)) + 'px')
      geometry = { height, total, travel, start, ctaGap }
      geometry.paths = tiles.map(tile => flightPath(tile, offset, open, geometry, stageWidth))
      if (!geometry.paths.every(isShown)) return resetPresentation()
      snap()
    }

    const measureLayout = () => {
      const scroll = window.scrollY
      const before = root.getBoundingClientRect()
      const anchor = geometry && cards.find((card) => {
        const box = card.getBoundingClientRect()
        return Number(card.style.opacity || 1) > 0.9 && box.top >= HEADER_OFFSET && box.bottom <= window.innerHeight
      })
      const anchorTop = anchor?.getBoundingClientRect().top

      // Keep the document tall enough to avoid clamping scrollY while the
      // untransformed grid is measured, especially near the footer.
      root.style.minHeight = before.height + 'px'
      resetPresentation()
      if (canAnimate()) startPresentation()
      root.style.removeProperty('min-height')
      if (before.bottom < 0) {
        const delta = root.getBoundingClientRect().height - before.height
        if (Math.abs(delta) > 0.5) window.scrollTo({ top: scroll + delta, behavior: 'instant' })
      } else if (!geometry && anchor && before.top < HEADER_OFFSET) {
        window.scrollBy({ top: anchor.getBoundingClientRect().top - anchorTop, behavior: 'instant' })
      }
    }

    const scheduleLayout = () => {
      if (layoutFrame) return
      layoutFrame = requestAnimationFrame(() => {
        layoutFrame = 0
        measureLayout()
      })
    }

    const artworkObserver = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return
      artworkObserver.disconnect()
      grid.querySelectorAll('img[loading="lazy"]').forEach((img) => {
        img.loading = 'eager'
        img.decode().catch(() => {})
      })
    }, { rootMargin: '100% 0px' })
    artworkObserver.observe(root)

    const visibilityObserver = new IntersectionObserver(([entry]) => {
      inView = entry.isIntersecting
      if (inView && geometry) snap()
      else stopMotion()
    }, { rootMargin: '100px 0px' })
    visibilityObserver.observe(root)

    const resizeObserver = new ResizeObserver(scheduleLayout)
    resizeObserver.observe(intro)
    resizeObserver.observe(grid)

    root.addEventListener('focusin', ({ target }) => {
      if (!target.matches(':focus-visible')) return
      const wasAnimating = !!geometry
      if (wasAnimating) {
        focusDisabled = true
        measureLayout()
      }
      const box = target.getBoundingClientRect()
      // Cancel any native smooth scroll to the link's old, airborne position.
      if (wasAnimating || box.top < HEADER_OFFSET || box.bottom > window.innerHeight - 24) {
        target.scrollIntoView({
          block: box.height > window.innerHeight - HEADER_OFFSET - 48 ? 'start' : 'center',
          behavior: 'instant',
        })
      }
    })

    document.addEventListener('cielon-motion', scheduleLayout)
    reducedMotion.addEventListener('change', scheduleLayout)
    document.fonts?.addEventListener('loadingdone', scheduleLayout)
    window.addEventListener('resize', scheduleLayout, { passive: true })
    window.addEventListener('scroll', () => {
      if (geometry && inView && !motionFrame) motionFrame = requestAnimationFrame(step)
    }, { passive: true })
    measureLayout()
  }

  initOrchid()
  initModelsShowcase()
})()
