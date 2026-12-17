// The session is a scripted, local product walkthrough. It never contacts an agent.
const menu = document.querySelector('#menu')
const navigation = document.querySelector('#navigation')
const mobile = matchMedia('(max-width: 800px)')

function setMenu(open) {
  menu.setAttribute('aria-expanded', String(open))
}

menu.addEventListener('click', () => setMenu(menu.getAttribute('aria-expanded') !== 'true'))
mobile.addEventListener('change', () => setMenu(false))
document.addEventListener('click', event => {
  if (!menu.contains(event.target)) setMenu(false)
})
document.addEventListener('focusin', event => {
  if (!navigation.contains(event.target) && event.target !== menu) setMenu(false)
})
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && menu.getAttribute('aria-expanded') === 'true') {
    setMenu(false)
    menu.focus()
  }
})

const steps = [...document.querySelectorAll('[data-step]')]
const scenes = [...document.querySelectorAll('[data-scene]')]
const playback = document.querySelector('#playback')
const progress = document.querySelector('.progress > div')
const positionLabel = document.querySelector('#position')
const last = scenes.length - 1
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)')
const scale = index => `scaleX(${index / last})`
let current = 0
let timeline

function setPlaying(playing) {
  if (playing) {
    if (current === last) showStep(0)
    if (!timeline) {
      // A single clock drives both the progress bar and the next scene.
      timeline = progress.animate(
        [{ transform: scale(current) }, { transform: scale(current + 1) }],
        { duration: 4800, easing: reducedMotion.matches ? 'steps(1, end)' : 'linear' }
      )
      timeline.onfinish = () => showStep(current + 1, true)
    }
    timeline.play()
  } else {
    timeline?.pause()
  }
  const action = playing ? 'Pause' : current === last ? 'Replay' : 'Play'
  playback.setAttribute('aria-label', action + ' demo')
  playback.querySelector('use').setAttribute('href', '#' + action.toLowerCase())
}

function showStep(index, play = false) {
  timeline?.cancel()
  timeline = undefined
  current = index
  for (const [i, scene] of scenes.entries()) {
    scene.inert = i !== current
    scene.setAttribute('aria-hidden', String(i !== current))
    steps[i].setAttribute('aria-pressed', String(i === current))
  }
  positionLabel.textContent = `Step ${current + 1} of ${scenes.length}`
  progress.style.transform = scale(current)
  setPlaying(play && current < last)
}

for (const step of steps) {
  step.addEventListener('click', () => showStep(Number(step.dataset.step)))
}

for (const button of document.querySelectorAll('[data-next]')) {
  button.addEventListener('click', () => {
    showStep(Number(button.dataset.next))
    scenes[current].focus({ preventScroll: true })
  })
}

document.querySelector('#watch').addEventListener('click', event => {
  if (!event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) showStep(0, true)
})

playback.addEventListener('click', () => {
  setPlaying(timeline?.playState !== 'running')
})

// Keep the current action available if the reader tabs into the preview.
document.querySelector('.window').addEventListener('focusin', () => {
  setPlaying(false)
})
document.addEventListener('visibilitychange', () => {
  if (document.hidden) setPlaying(false)
})

showStep(0)
document.documentElement.classList.add('interactive')
