import * as T from 'three'
import { icons, reveal } from './models.js'

const sizes = { viewer: 1.92, history: 1.84, notes: 1.834, review: 1.8, driver: 1.8, approval: 1.85 }
const clamp = (t) => T.MathUtils.clamp(t, 0, 1)
const pad = 1.67
const duration = 1250

function modelFor(name) {
  const scene = new T.Scene()
  const pose = new T.Group()
  const model = new T.Group()
  scene.add(pose)
  pose.add(model)
  const act = icons[name](model)
  const box = new T.Box3().setFromObject(model, true)
  const size = box.getSize(new T.Vector3())
  const k = sizes[name] / Math.max(size.x, size.y)
  model.scale.setScalar(k)
  box.getCenter(model.position).multiplyScalar(-k)
  return { scene, pose, act }
}

// A single transparent surface with a viewport around each icon. The renderer
// is completely idle between gestures, even while the pointer rests on a tile.
// Preparation runs incrementally during idle slices so initial scrolling never stalls.
export function createSceneLoader(stage, tiles, onLost) {
  let canvas,
    gl,
    camera,
    scene = null,
    failed = false,
    step = 0
  const items = []

  function finalize() {
    let frame,
      lastTime = 0,
      active = false
    function queue() {
      if (!frame && active) frame = requestAnimationFrame(draw)
    }

    function draw(now) {
      frame = 0
      const dt = now - lastTime
      const smoothing = 1 - Math.exp(-(dt > 120 ? 16 : Math.max(0, dt)) / 94)
      lastTime = now
      gl.clear()
      let moving = false
      function damp(at, to) {
        if (Math.abs(at - to) < 0.001) return to
        moving = true
        return T.MathUtils.lerp(at, to, smoothing)
      }
      for (const m of items) {
        const elapsed = now - m.start
        const enter = m.entrance ? (1 - clamp(elapsed / 684)) ** 3 : 0
        const t = clamp((elapsed - (m.entrance ? 196 : 0)) / duration)
        if (t < 1) moving = true
        if (elapsed < 0 && m.entrance) continue
        m.x = damp(m.x, m.tx)
        m.y = damp(m.y, m.ty)
        m.hover = damp(m.hover, m.target)
        const lift = Math.sin(t * Math.PI) ** 2
        const { pose } = m
        pose.position.set(0, -0.29 * enter + 0.045 * m.hover + 0.052 * lift, 0)
        pose.scale.setScalar(1 - 0.38 * enter + 0.045 * m.hover + 0.04 * lift)
        pose.rotation.set(
          0.36 * enter - 0.19 * m.y - 0.061 * lift,
          -0.68 * enter + 0.285 * m.x + 0.095 * m.hover + 0.194 * lift,
          -0.082 * enter - 0.053 * m.x,
        )
        m.act(t, m.x, m.y, pose)
        reveal.value = m.entrance ? 1 - (1 - clamp(elapsed / 440)) ** 2 : 1
        gl.setViewport(m.left, m.bottom, m.width, m.width)
        gl.render(m.scene, camera)
      }
      if (moving) queue()
    }

    function resize() {
      const rect = stage.getBoundingClientRect()
      if (!rect.width || !rect.height) return
      gl.setPixelRatio(Math.min(2, Math.sqrt(3200000 / (rect.width * rect.height))))
      gl.setSize(rect.width, rect.height, false)
      for (const m of items) {
        const box = m.image.getBoundingClientRect()
        m.width = (box.width - 2 * parseFloat(getComputedStyle(m.image).paddingLeft)) * pad
        m.left = box.x - rect.x + (box.width - m.width) / 2
        m.bottom = rect.bottom - box.bottom + (box.height - m.width) / 2
      }
      queue()
    }
    resize()
    // Compile and paint before ever hiding the fallback art.
    draw(performance.now())
    stage.append(canvas)
    stage.classList.add('is-3d')
    const sizing = new ResizeObserver(resize)
    sizing.observe(stage)
    sizing.observe(items[0].image)
    canvas.addEventListener(
      'webglcontextlost',
      () => {
        sizing.disconnect()
        cancelAnimationFrame(frame)
        stage.classList.remove('is-3d')
        canvas.remove()
        onLost()
      },
      { once: true },
    )

    scene = {
      setActive(next) {
        active = next
        if (next) {
          resize()
          return
        }
        cancelAnimationFrame(frame)
        frame = 0
        for (const m of items) {
          m.start = -Infinity
          m.x = m.y = m.tx = m.ty = m.hover = m.target = 0
        }
      },
      gesture(i, start, entrance, replay) {
        const m = items[i]
        if (!replay && start - m.start < duration + (m.entrance ? 196 : 0)) return
        m.entrance = entrance
        m.start = start
        queue()
      },
      track(i, x = 0, y = 0, hover = 0) {
        const m = items[i]
        m.tx = x
        m.ty = y
        m.target = hover
        queue()
      },
    }
  }

  function advance() {
    if (scene || failed) return true
    try {
      if (step < tiles.length) {
        const tile = tiles[step++]
        items.push({
          ...modelFor(tile.name),
          image: tile.image,
          start: -Infinity,
          entrance: false,
          x: 0,
          y: 0,
          tx: 0,
          ty: 0,
          hover: 0,
          target: 0,
        })
        return false
      }
      if (step === tiles.length) {
        step++
        canvas = document.createElement('canvas')
        const context = canvas.getContext('webgl2', {
          alpha: true,
          antialias: true,
          powerPreference: 'low-power',
        })
        if (!context) {
          failed = true
          return true
        }
        gl = new T.WebGLRenderer({ canvas, context, alpha: true, antialias: true })
        gl.autoClear = false
        gl.setClearColor(0, 0)
        canvas.setAttribute('aria-hidden', 'true')
        camera = new T.OrthographicCamera(-pad, pad, pad, -pad, 0.1, 40)
        camera.position.z = 8
        return false
      }
      step++
      finalize()
      return true
    } catch {
      // Static art remains in the document if hardware acceleration is unavailable.
      failed = true
      scene = null
      return true
    }
  }

  return {
    advance,
    flush() {
      while (!advance()) {}
      return scene
    },
    get scene() {
      return scene
    },
    get done() {
      return Boolean(scene || failed)
    },
    get finalizing() {
      return step > tiles.length && !scene && !failed
    },
  }
}
