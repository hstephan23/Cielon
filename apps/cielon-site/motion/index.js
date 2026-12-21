import { createSceneLoader } from './scene.js'

const area = document.querySelector('#sharing')
if (area && window.IntersectionObserver && window.ResizeObserver && Element.prototype.animate)
  startMotion()

function startMotion() {
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')
  const disabled = () => reduced.matches || document.documentElement.classList.contains('paused')
  const stage = area.querySelector('.motion-stage')
  const title = area.querySelector('h2')
  const replay = area.querySelector('.motion-replay')
  const tiles = [...area.querySelectorAll('[data-model]')].map((el) => ({
    el,
    image: el.querySelector('img'),
    name: el.dataset.model,
    label: el.querySelector('span'),
  }))
  let scene,
    loader,
    idleId = 0,
    idleIsTimer = false,
    lastScroll = 0,
    listeningScroll = false,
    visible = false,
    first = !disabled()
  let headingPending = first
  const enabled = () => !disabled() && !document.hidden && visible

  function noteScroll() {
    lastScroll = performance.now()
  }

  function setScrollWatch(on) {
    if (on === listeningScroll) return
    listeningScroll = on
    if (on) window.addEventListener('scroll', noteScroll, { passive: true })
    else window.removeEventListener('scroll', noteScroll)
  }

  function clearIdle() {
    if (!idleId) return
    if (!idleIsTimer && window.cancelIdleCallback) cancelIdleCallback(idleId)
    else clearTimeout(idleId)
    idleId = 0
    idleIsTimer = false
  }

  function ensureLoader() {
    if (!loader) {
      loader = createSceneLoader(stage, tiles, () => {
        scene = null
      })
    }
    return loader
  }

  function scheduleIdleStep() {
    if (idleId || disabled() || document.hidden || loader?.done) return
    setScrollWatch(true)
    const waitScroll = loader?.finalizing
    const sinceScroll = performance.now() - lastScroll
    if (waitScroll && sinceScroll < 140) {
      idleIsTimer = true
      idleId = setTimeout(() => {
        idleId = 0
        idleIsTimer = false
        scheduleIdleStep()
      }, 140 - sinceScroll)
      return
    }
    const run = (deadline) => {
      idleId = 0
      idleIsTimer = false
      if (disabled() || document.hidden || !loader || loader.done) {
        if (loader?.done) setScrollWatch(false)
        return
      }
      if (
        (loader.finalizing && performance.now() - lastScroll < 140) ||
        (deadline && !deadline.didTimeout && deadline.timeRemaining() < 6)
      ) {
        scheduleIdleStep()
        return
      }
      loader.advance()
      if (loader.done) {
        setScrollWatch(false)
        scene = loader.scene
        if (enabled()) scene?.setActive(true)
      } else {
        scheduleIdleStep()
      }
    }
    if (window.requestIdleCallback) {
      idleIsTimer = false
      idleId = requestIdleCallback(run)
    } else {
      idleIsTimer = true
      idleId = setTimeout(run, 90)
    }
  }

  function prepare(immediate = false) {
    if (disabled() || document.hidden) return
    const current = ensureLoader()
    if (current.done) {
      setScrollWatch(false)
      scene = current.scene
      return
    }
    if (immediate) {
      clearIdle()
      setScrollWatch(false)
      scene = current.flush()
      return
    }
    lastScroll = performance.now()
    scheduleIdleStep()
  }

  function rise(el, delay, distance = 16) {
    el.animate(
      [
        { opacity: 0, transform: 'translateY(' + distance + 'px)' },
        { opacity: 1, transform: 'translateY(0)' },
      ],
      { duration: 690, delay, easing: 'cubic-bezier(.2,.8,.24,1)', fill: 'backwards' },
    )
  }

  function gesture(i, delay = 0, entrance = false, time = performance.now(), replay = false) {
    if (!enabled()) return
    if (scene) {
      scene.gesture(i, time + delay, entrance, replay)
      return
    }
    const img = tiles[i].image
    if (replay) img.getAnimations().forEach((a) => a.cancel())
    else if (img.getAnimations().length) return
    img.animate(
      [
        { transform: entrance ? 'translateY(12px) scale(.88)' : 'none', opacity: entrance ? 0 : 1 },
        {
          transform: 'translateY(-5px) scale(1.04)',
          opacity: 1,
          filter: 'brightness(1.3)',
          offset: 0.44,
        },
        { transform: 'none', opacity: 1 },
      ],
      { duration: 970, delay, easing: 'ease-in-out', fill: 'backwards' },
    )
  }

  function showHeading() {
    if (!headingPending || document.hidden || disabled()) return
    headingPending = false
    title.classList.remove('awaiting-motion')
    title.querySelectorAll('span').forEach((line, i) => rise(line, 70 + i * 95, 18))
  }

  function sequence(entrance) {
    const time = performance.now()
    if (entrance) {
      showHeading()
      rise(stage, 175, 0)
      rise(area.querySelector('.sharing-note'), 680, 6)
    }
    const columns = getComputedStyle(area.querySelector('.permissions')).gridTemplateColumns.split(
      ' ',
    ).length
    tiles.forEach((tile, i) => {
      const row = Math.floor(i / columns)
      const delay = (entrance ? 258 : 0) + row * 245 + (i % columns) * 129
      if (entrance) rise(tile.label, delay + 80, 10)
      gesture(i, delay, entrance, time, true)
    })
    if (!entrance)
      replay
        .querySelector('svg')
        .animate([{ transform: 'rotate(0)' }, { transform: 'rotate(-360deg)' }], {
          duration: 730,
          easing: 'cubic-bezier(.33,.85,.4,1)',
        })
  }

  function update() {
    replay.hidden = disabled()
    if (disabled()) first = headingPending = false
    if (enabled()) {
      prepare(true)
      scene?.setActive(true)
      if (first) {
        first = false
        sequence(true)
      }
    } else {
      if (disabled() || document.hidden) {
        clearIdle()
        setScrollWatch(false)
      } else if (loader && !loader.done) {
        scheduleIdleStep()
      }
      scene?.setActive(false)
      for (const tile of tiles) tile.el.classList.remove('engaged')
      for (const animation of area.getAnimations({ subtree: true })) animation.cancel()
    }
    title.classList.toggle('awaiting-motion', headingPending)
    stage.classList.toggle('awaiting-motion', first)
  }
  replay.addEventListener('click', () => sequence(false))
  tiles.forEach(({ el }, i) => {
    function move(event) {
      if (!enabled() || event.pointerType === 'touch' || !scene) return
      const r = el.getBoundingClientRect()
      scene.track(
        i,
        ((event.clientX - r.left) * 2) / r.width - 1,
        1 - ((event.clientY - r.top) * 2) / r.height,
        1,
      )
    }
    el.addEventListener('pointerenter', (event) => {
      if (!enabled() || event.pointerType === 'touch') return
      move(event)
      el.classList.add('engaged')
      gesture(i)
    })
    el.addEventListener('pointermove', move)
    el.addEventListener('pointerleave', () => {
      el.classList.remove('engaged')
      scene?.track(i)
    })
    // Click fires after a tap, so scrolling across the grid doesn't trigger gestures.
    el.addEventListener('click', () => gesture(i))
  })
  document.addEventListener('cielon-motion', update)
  document.addEventListener('visibilitychange', update)
  const nearby = new IntersectionObserver(
    ([entry]) => {
      if (!entry.isIntersecting) return
      prepare()
      nearby.disconnect()
    },
    { rootMargin: '400px 0px' },
  )
  nearby.observe(area)
  // A reader can pause at the headline. Keep the icons waiting for the grid.
  const headingArea = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return
    showHeading()
    if (!headingPending) headingArea.disconnect()
  })
  headingArea.observe(title)
  const visibleArea = new IntersectionObserver(
    ([entry]) => {
      visible = entry.isIntersecting
      update()
    },
    { rootMargin: '-64px 0px 0px' },
  )
  visibleArea.observe(stage)
  update()
}
