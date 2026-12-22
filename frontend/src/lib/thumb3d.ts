// Pictures of models. A texture sheet says little about a model, so the galleries show the
// model itself: drawn once with one shared renderer, then kept in the browser's database.
import * as THREE from 'three'
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js'
import { app } from './state.svelte'
import { api, urls, type RosterEntry, type StadiumEntry } from './api'

export interface Shot { entry: number; parts?: string; park?: boolean; portrait?: boolean }

const SIZE = 192
const LOOK = 2   // raise when the pictures should be drawn again
let renderer: THREE.WebGLRenderer | null = null
let queue: Promise<unknown> = Promise.resolve()
const kept = new Map<string, Promise<string>>()   // drawn or asked for since the app opened

const db = new Promise<IDBDatabase | null>(done => {
  try {
    const r = indexedDB.open('mssb-thumbs', 1)
    r.onupgradeneeded = () => r.result.createObjectStore('t')
    r.onsuccess = () => done(r.result)
    r.onerror = () => done(null)
  } catch { done(null) }
})
async function stored(key: string): Promise<string | undefined> {
  const d = await db
  return d ? new Promise(ok => { const r = d.transaction('t').objectStore('t').get(key); r.onsuccess = () => ok(r.result); r.onerror = () => ok(undefined) }) : undefined
}
async function store(key: string, v: string) { (await db)?.transaction('t', 'readwrite').objectStore('t').put(v, key) }

function free(root: THREE.Object3D) {
  root.traverse(o => {
    const m = o as THREE.Mesh
    if (!m.isMesh) return
    m.geometry.dispose()
    for (const x of [m.material].flat() as THREE.MeshLambertMaterial[]) { x.map?.dispose(); x.dispose() }
  })
}

async function draw(s: Shot): Promise<string> {
  // hands are added to one model at a time, so that needs the body's section
  const url = s.parts ? urls.glb(s.entry, (await api.entry(s.entry)).models[0].section, undefined, s.parts) : urls.scene(s.entry)
  const root = (await new GLTFLoader().loadAsync(url)).scene
  try {
    const box = new THREE.Box3(), one = new THREE.Box3()
    root.updateMatrixWorld(true)
    root.traverse(o => {
      const m = o as THREE.Mesh
      if (!m.isMesh) return
      const std = m.material as THREE.MeshStandardMaterial
      const names = m.name + ' ' + (m.parent?.name ?? '')
      // the sky dome and the sun's glare would hide the park
      if (/sky|cloud|enkei|glare/i.test(names)) { m.visible = false; return }
      const add = std.userData?.blend === 'add'
      const decal = (std.userData?.decal ?? 0) as number
      m.material = new THREE.MeshLambertMaterial({ map: std.map, color: std.color, vertexColors: std.vertexColors, transparent: std.transparent || add,
        opacity: std.opacity, alphaTest: std.alphaTest, side: THREE.DoubleSide, depthWrite: !add, blending: add ? THREE.AdditiveBlending : THREE.NormalBlending,
        polygonOffset: decal > 0, polygonOffsetFactor: -1, polygonOffsetUnits: -decal })
      m.renderOrder = decal
      m.frustumCulled = false
      box.union(one.setFromObject(m, true))
    })
    if (box.isEmpty()) throw new Error('nothing to draw')
    const scene = new THREE.Scene()
    scene.add(root, new THREE.AmbientLight(0xffffff, 2.4))
    const sun = new THREE.DirectionalLight(0xffffff, 2.2)
    const mid = box.getCenter(new THREE.Vector3())
    const dir = (s.park ? new THREE.Vector3(0.35, 0.75, 1) : new THREE.Vector3(0.45, 0.2, 1)).normalize()
    // fit the box as this camera sees it
    const cam = new THREE.OrthographicCamera()
    const far = box.getSize(new THREE.Vector3()).length()
    cam.position.copy(mid).addScaledVector(dir, far)
    cam.lookAt(mid); cam.updateMatrixWorld()
    const seen = box.clone().applyMatrix4(cam.matrixWorldInverse)
    const tall = seen.max.y - seen.min.y
    // a character stands with its arms out, so its portrait is cut at the chest
    const half = s.portrait ? tall * 0.33 : Math.max(seen.max.x - seen.min.x, tall) / 2 * (s.park ? 0.8 : 1.02)
    const cx = (seen.max.x + seen.min.x) / 2, cy = s.portrait ? seen.max.y - half * 0.97 : (seen.max.y + seen.min.y) / 2
    Object.assign(cam, { left: cx - half, right: cx + half, top: cy + half, bottom: cy - half, near: 0, far: far * 2 })
    cam.updateProjectionMatrix()
    sun.position.copy(cam.position).add(new THREE.Vector3(far * 0.3, far * 0.6, 0)); sun.target = root
    scene.add(sun)
    if (!renderer) { renderer = new THREE.WebGLRenderer({ alpha: true, antialias: true, preserveDrawingBuffer: true }); renderer.setSize(SIZE, SIZE, false) }
    renderer.setClearColor(0, 0)
    renderer.render(scene, cam)
    return renderer.domElement.toDataURL('image/webp', 0.9)
  } finally { free(root) }
}

export const characterShot = (c: RosterEntry): Shot | undefined => c.model_entry === null ? undefined : { entry: c.model_entry, parts: 'L_hand,R_hand', portrait: true }
export const stadiumShot = (s: StadiumEntry): Shot | undefined => s.files.length ? { entry: s.files[0].entry, park: true } : undefined

/** A picture of the model, as a data URL. Drawn one at a time, so a gallery stays responsive. */
export function shot(s: Shot): Promise<string> {
  const changed = app.modified.includes(s.entry)
  const key = [LOOK, app.game?.version, app.game?.setting, s.entry, s.parts ?? '', changed ? 'v' + app.version : ''].join('|')
  let p = kept.get(key)
  if (!p) {
    p = (async () => {
      const have = changed ? undefined : await stored(key)
      if (have) return have
      const next = queue.then(() => draw(s))
      queue = next.catch(() => {})
      const out = await next
      if (!changed) store(key, out)
      return out
    })()
    kept.set(key, p)
    p.catch(() => {})
  }
  return p
}
