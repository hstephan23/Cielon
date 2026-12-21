import * as T from 'three'

export const reveal = { value: 1 }
function metal(value, hue, arc, gloss, tone) {
  return new T.ShaderMaterial({
    uniforms: {
      reveal,
      strength: { value },
      hue: { value: hue },
      arc: { value: arc },
      gloss: { value: gloss },
      tone: { value: tone },
    },
    vertexShader: `
  varying vec3 n;
  varying vec3 p;
  void main(){ n=normalMatrix*normal;vec4 q=modelViewMatrix*vec4(position,1.);p=q.xyz;gl_Position=projectionMatrix*q;}`,
    fragmentShader: `
  varying vec3 n; varying vec3 p;
  uniform float reveal; uniform float strength; uniform float hue; uniform float arc; uniform float gloss; uniform float tone;
  // Filter thin highlights over their screen footprint when a bevel turns.
  float beam(float t, float s){
    float w = length(vec2(s, min(.26, .32*fwidth(t))));
    return exp(-t*t/(w*w)) * (s/w);
  }
  void main(){
    vec3 norm=normalize(n);
    norm=normalize(norm+arc*vec3(p.xy,0.)*abs(norm.z));
    vec3 r=reflect(vec3(0,0,-1),norm);
    float f=1.-max(norm.z,0.);
    float x=r.x+0.32*r.y+0.075*p.x, y=r.y;
    float t=0.36+p.x*0.3+p.y*0.22;
    vec3 c=vec3(.027,.033,.05)+t*.012;
    vec3 sky=vec3(.77,.84,1.);
    vec3 warm=vec3(1.,.895,.815);
    vec3 dusk=vec3(.65,.53,1.);
    c+=sky*(.18*beam(x+.71,.32)+.36*beam(x+.81,.09))*smoothstep(-1.15,-.12,y);
    c+=vec3(.90,.95,1.)*beam(x+.66,.024*gloss)*.59;
    c+=vec3(1.)*beam(x+.58,.014*gloss)*.20;
    c+=vec3(1.,.99,.96)*beam(x+.99,.034*gloss)*.69;
    c+=warm*beam(x-.9,.18)*.26;
    c+=sky*beam(x-.65,.034*gloss)*.9;
    c+=dusk*beam(x-.4,.19)*.27;
    c+=sky*beam(x-.34,.016*gloss)*.22;
    c+=vec3(.95,.98,1.)*beam(y-.84+.08*r.z,.15)*.72;
    c+=vec3(1.)*beam(y-.69-.07*x,.025*gloss)*.7;
    c+=warm*beam(y+.73-.14*x,.038*gloss)*.68;
    c+=dusk*beam(y+.95,.13)*.33;
    c+=vec3(.005,.01,.043)*smoothstep(.15,.85,r.z);
    c+=vec3(.83,.88,1.)*beam(x+.22,.16)*.065*max(.0,r.z);
    c+=vec3(.37,.39,.45)*pow(f,4.);
    c+=sky*pow(f,2.)*beam(y-.2,.28)*.26;
    c=mix(vec3(dot(c,vec3(.27,.63,.10))),c,hue)*mix(strength,1.,pow(f,1.5));
    c+=vec3(tone,tone*1.08,tone*1.22);
    c*=.85+.13*smoothstep(-.7,.75,p.y);
    gl_FragColor=vec4(mix(vec3(.04314,.04314,.05882),c,reveal),1.);
  }`,
  })
}
const black = metal(0.73, 0.63, 0.12, 0.95, 0.002)
const graphite = metal(0.87, 0.74, 0.125, 1, 0.014)
const bright = metal(1.2, 0.54, 0.055, 1.2, 0.033)
const satin = metal(0.84, 0.8, 0.32, 1.06, 0.012)
const ice = metal(1.15, 1.5, 0.05, 1.2, 0.04)
const pale = metal(1.23, 0.54, 0.26, 1.25, 0.275)
const dark = metal(0.21, 0.65, 0.08, 1, 0.002)
function add(o, parent, x = 0, y = 0, z = 0) {
  o.position.set(x, y, z)
  parent.add(o)
  return o
}
function group(parent, ...pos) {
  return add(new T.Group(), parent, ...pos)
}
function mesh(g, geo, m, ...pos) {
  return add(new T.Mesh(geo, m), g, ...pos)
}
function rr(w, h, r) {
  const s = new T.Shape(),
    a = w / 2,
    b = h / 2
  s.moveTo(a - r, -b)
  s.quadraticCurveTo(a, -b, a, -b + r)
  s.lineTo(a, b - r)
  s.quadraticCurveTo(a, b, a - r, b)
  s.lineTo(-a + r, b)
  s.quadraticCurveTo(-a, b, -a, b - r)
  s.lineTo(-a, -b + r)
  s.quadraticCurveTo(-a, -b, -a + r, -b)
  s.closePath()
  return s
}
function extrude(g, shape, d, b, m, x = 0, y = 0, z = 0, curveSegments = 10, bevelSegments = 3) {
  const geo = new T.ExtrudeGeometry(shape, {
    steps: 1,
    depth: d,
    curveSegments,
    bevelEnabled: true,
    bevelSegments,
    bevelSize: b,
    bevelThickness: b,
  })
  geo.translate(0, 0, -d / 2)
  return mesh(g, geo, m, x, y, z)
}
function plate(g, w, h, r, d, b, m, ...p) {
  return extrude(g, rr(w, h, r), d, b, m, ...p)
}
function pipe(g, pts, rad, m) {
  const path = new T.CatmullRomCurve3(pts.map((x) => new T.Vector3(...x)))
  return mesh(g, new T.TubeGeometry(path, 36, rad, 16, false), m)
}
function orb(g, r, m, ...p) {
  return mesh(g, new T.SphereGeometry(r, 28, 20), m, ...p)
}
function ring(g, r, b, m, ...p) {
  return mesh(g, new T.TorusGeometry(r, b, 16, 40), m, ...p)
}
function inlay(g, a, b, c, d, r, m) {
  const k = extrude(
    g,
    rr(Math.hypot(c - a, d - b), r, r / 2),
    0.009,
    r * 0.22,
    m,
    (a + c) / 2,
    (b + d) / 2,
    0.0,
    4,
    2,
  )
  k.rotation.z = Math.atan2(d - b, c - a)
  return k
}
function almond(w, h) {
  const a = new T.Shape()
  a.moveTo(-w, 0)
  a.bezierCurveTo(-w * 0.5, h * 1.33, w * 0.5, h * 1.33, w, 0)
  a.bezierCurveTo(w * 0.5, -h * 1.33, -w * 0.5, -h * 1.33, -w, 0)
  a.closePath()
  return a
}
// A model returns a function for its local action. Time is normalized to [0, 1].
// Each pose is absolute, so skipped frames and resizing never accumulate drift.
function ramp(t, a, b) {
  const u = T.MathUtils.clamp((t - a) / (b - a), 0, 1)
  return u * u * (3 - 2 * u)
}
function pulse(t, a, b, c, d) {
  return ramp(t, a, b) - ramp(t, c, d)
}

export const icons = {
  viewer(g) {
    const shape = almond(0.98, 0.608)
    shape.holes.push(almond(0.89, 0.522))
    extrude(g, shape, 0.102, 0.024, graphite)
    const pupil = group(g, 0, 0, 0.012)
    ring(pupil, 0.383, 0.052, bright)
    ring(pupil, 0.316, 0.018, black, 0, 0, -0.018)
    orb(pupil, 0.298, ice, 0, 0, 0).scale.z = 0.79
    g.rotation.set(-0.1, -0.27, -0.05)
    return (t, x, y) => {
      const scan = -0.176 * pulse(t, 0, 0.22, 0.31, 0.58) + 0.19 * pulse(t, 0.31, 0.58, 0.69, 0.985)
      pupil.position.x = scan + 0.1 * x
      pupil.position.y = 0.054 * y + 0.02 * Math.sin(2 * Math.PI * t)
      pupil.rotation.y = scan * 0.95 + x * 0.16
      pupil.rotation.x = -y * 0.14
    }
  },
  history(g) {
    const sheets = []
    for (let i = 0; i < 3; i++) {
      const d = group(g, 0, 0.345 * (i - 1), 0)
      sheets.push(d)
      d.rotation.set(-1.1, 0.055, 0.743)
      plate(d, 1.46, 1.46, 0.22, 0.083, 0.044, i === 2 ? metal(0.55, 0.7, 0.18, 1, 0.012) : black)
      plate(d, 1.46, 1.46, 0.221, 0.012, 0.044, bright, 0, 0, -0.025)
      if (i === 2) {
        const lines = group(d, 0, 0, 0.09)
        for (let k = 0; k < 3; k++)
          inlay(lines, -0.45, 0.277 - k * 0.28, k == 2 ? 0.083 : 0.45, 0.277 - k * 0.28, 0.04, pale)
      }
    }
    g.rotation.z = -0.025
    return (t) =>
      sheets.forEach((sheet, i) => {
        const f = pulse(t - i * 0.065, 0, 0.36, 0.43, 0.87)
        sheet.position.y = (0.345 + f * 0.225) * (i - 1)
        sheet.position.x = f * 0.112 * (i - 1)
        sheet.rotation.z = 0.743 + f * (i - 1) * 0.31
      })
  },
  notes(g) {
    const speech = () => {
      const s = new T.Shape()
      s.moveTo(-0.51, -0.513)
      s.lineTo(-0.53, -0.318)
      s.bezierCurveTo(-1, 0.13, -0.573, 0.612, 0, 0.612)
      s.bezierCurveTo(0.408, 0.612, 0.75, 0.36, 0.75, 0.047)
      s.bezierCurveTo(0.75, -0.285, 0.402, -0.53, -0.074, -0.499)
      s.lineTo(-0.26, -0.462)
      s.lineTo(-0.56, -0.573)
      s.closePath()
      return s
    }
    const back = group(g, 0.166, 0.125, -0.19)
    back.rotation.y = 0.22
    back.scale.x = -1
    extrude(back, speech(), 0.138, 0.045, bright)
    const front = group(g, -0.13, -0.13, 0.205)
    extrude(front, speech(), 0.15, 0.055, graphite)
    const dots = [-0.31, 0, 0.31].map((x) => orb(front, 0.089, pale, x, 0.05, 0.132))
    g.rotation.set(-0.13, -0.34, -0.048)
    return (t) => {
      const f = pulse(t, 0, 0.32, 0.55, 1)
      back.position.set(0.166 + 0.115 * f, 0.125 + 0.13 * f, -0.19)
      front.position.set(-0.13 - 0.074 * f, -0.13 - 0.068 * f, 0.205)
      dots.forEach((dot, i) => {
        const beat = pulse(t - 0.126 * i, 0.099, 0.29, 0.29, 0.54)
        dot.position.y = 0.05 + beat * 0.155
        dot.scale.set(1 + beat * 0.17, 1 + beat * 0.17, 0.64)
      })
    }
  },
  review(g) {
    const paper = group(g, -0.08, 0, -0.1)
    plate(paper, 1.16, 1.5, 0.125, 0.117, 0.051, graphite)
    const lines = group(paper, 0.0, 0, 0.115)
    for (let j = 0; j < 3; j++)
      inlay(lines, -0.39, 0.434 - j * 0.226, [0.36, 0.262, 0.038][j], 0.434 - j * 0.226, 0.042, pale)
    const pen = group(g, 0.398, -0.15, 0.212)
    pen.rotation.z = -0.72
    mesh(pen, new T.CylinderGeometry(0.111, 0.111, 1, 10), bright)
    mesh(pen, new T.CylinderGeometry(0.11, 0.015, 0.3, 10), ice, 0, -0.65, 0)
    mesh(pen, new T.CylinderGeometry(0.115, 0.115, 0.056, 10), black, 0, 0.51, 0)
    mesh(pen, new T.CylinderGeometry(0.105, 0.11, 0.148, 10), satin, 0, 0.617, 0)
    g.rotation.set(-0.125, -0.28, 0.06)
    // Anchor the motion at the graphite tip and lay down a two-stroke check.
    const ink = new T.MeshBasicMaterial({ color: 0xdfeaff, transparent: true })
    function stroke(x, y, dx, dy) {
      const trail = group(g, x, y, 0.029)
      trail.rotation.z = Math.atan2(dy, dx)
      const length = Math.hypot(dx, dy)
      plate(trail, length, 0.029, 0.014, 0.003, 0.004, ink, length / 2, 0, 0)
      return trail
    }
    const a = stroke(-0.421, -0.354, 0.129, -0.12)
    const b = stroke(-0.292, -0.474, 0.3, 0.311)
    const home = pen.position.clone()
    const writing = new T.Vector3()
    return (t) => {
      const down = ramp(t, 0.287, 0.422),
        up = ramp(t, 0.422, 0.637)
      const contact = pulse(t, 0.01, 0.287, 0.65, 0.995)
      const z = (pen.rotation.z = -0.72 + contact * 0.16 - 0.1 * down * (1 - up))
      const x = -0.421 + 0.129 * down + 0.3 * up,
        y = -0.354 - 0.12 * down + 0.311 * up
      writing.set(x - 0.8 * Math.sin(z), y + 0.8 * Math.cos(z), 0.052)
      pen.position.lerpVectors(home, writing, contact)
      a.scale.x = Math.max(0.001, down)
      b.scale.x = Math.max(0.001, up)
      a.visible = down > 0 && t < 0.988
      b.visible = up > 0 && t < 0.988
      ink.opacity = 1 - ramp(t, 0.76, 0.988)
    }
  },
  driver(g) {
    const s = new T.Shape()
    s.moveTo(-0.466, 0.909)
    s.lineTo(0.779, 0.05)
    s.lineTo(0.235, -0.064)
    s.lineTo(0.563, -0.65)
    s.lineTo(0.24, -0.828)
    s.lineTo(-0.081, -0.244)
    s.lineTo(-0.464, 0.147 - 0.79)
    s.closePath()
    extrude(g, s, 0.11, 0.043, graphite)
    const s2 = s.clone()
    const k = extrude(g, s2, 0.005, 0.016, black, -0.014, 0.018, 0.098)
    k.scale.set(0.926, 0.926, 1)
    g.rotation.set(-0.132, 0.34, -0.018)
    // The ring sits behind the pointer, centered on the click.
    const halo = mesh(
      g,
      new T.RingGeometry(0.33, 0.362, 36),
      new T.MeshBasicMaterial({ color: 0xc7d9ff, transparent: true }),
      -0.466,
      0.909,
      -0.08,
    )
    // Keep the temporary effect out of the rest-pose bounding box.
    halo.scale.setScalar(0)
    return (t, x, y, pose) => {
      const reach = pulse(t, 0, 0.34, 0.567, 0.99)
      const press = pulse(t, 0.322, 0.401, 0.401, 0.545)
      pose.position.x -= 0.135 * reach + 0.05 * press
      pose.position.y += 0.114 * reach + 0.106 * press
      pose.scale.multiplyScalar(1 - 0.122 * press)
      const wave = ramp(t, 0.39, 0.764)
      halo.visible = wave > 0 && wave < 1
      halo.scale.setScalar(0.22 + wave)
      halo.material.opacity = 0.98 * (1 - wave)
    }
  },
  approval(g) {
    const points = [
      [-0.4, -0.046, 0],
      [-0.4, 0.27, 0],
    ]
    for (let i = 0; i <= 16; i++) {
      const a = Math.PI * (1 - i / 16)
      points.push([0.4 * Math.cos(a), 0.42 + 0.4 * Math.sin(a), 0])
    }
    points.push([0.4, 0.27, 0], [0.4, -0.38, 0])
    const shackle = pipe(g, points, 0.088, bright)
    plate(g, 1.165, 0.894, 0.107, 0.344, 0.054, graphite, 0, -0.342, 0)
    const key = group(g, 0.0, -0.29, 0.232)
    plate(key, 0.075, 0.212, 0.02, 0.018, 0.011, dark, 0, -0.128, 0)
    orb(key, 0.124, black, 0, 0.033, 0.0).scale.z = 0.22
    ring(key, 0.125, 0.008, bright, 0, 0.033, 0.012)
    g.rotation.set(-0.105, -0.53, -0.012)
    return (t, x, y, pose) => {
      const lift = pulse(t, 0.04, 0.308, 0.502, 0.66)
      shackle.position.y = 0.286 * lift
      // Rotate around the captive leg, keeping it inside the lock.
      const turn = 0.485 * pulse(t, 0.205, 0.39, 0.436, 0.586)
      shackle.rotation.y = turn
      shackle.position.x = 0.4 * (1 - Math.cos(turn))
      shackle.position.z = 0.4 * Math.sin(turn)
      const snap =
        -0.063 * pulse(t, 0.615, 0.684, 0.684, 0.8) + 0.027 * pulse(t, 0.7, 0.815, 0.815, 0.99)
      pose.position.y += snap
    }
  },
}
