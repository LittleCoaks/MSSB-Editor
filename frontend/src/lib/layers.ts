import * as THREE from 'three'
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js'

/** A material's two textures when one is a mask for the other (`extras.maskedLayer`). */
interface Masked { mask: number; picture: number }

/** A texture that lies over a material's own one (`extras.overlay`). */
interface Layer { texture: number; texCoord: number; alphaFromBrightness: boolean; map?: THREE.Texture }
interface Overlay { blend: 'mix' | 'add' | 'subtract'; picture: Layer; mask?: Layer }

/**
 * Some surfaces show a picture through a mask, each on coordinates of its own: the emblem in
 * Yoshi Park's outfield is a mask with grass that repeats in it. The material's own texture is
 * the two in one, for programs that know nothing of this. This puts the two back.
 */
async function restoreLayers(gltf: GLTF) {
  const found = new Set<THREE.MeshStandardMaterial>(), over = new Set<Layer>()
  gltf.scene.traverse(o => {
    if (!(o instanceof THREE.Mesh) || !o.geometry.hasAttribute('uv1')) return
    if (o.material.userData?.maskedLayer) found.add(o.material)
    const { picture, mask } = (o.material.userData?.overlay ?? {}) as Partial<Overlay>
    for (const [l, name] of [[picture, 'overUv'], [mask, 'overMaskUv']] as const) {
      if (!l) continue
      over.add(l)
      o.geometry.setAttribute(name, o.geometry.getAttribute('uv' + l.texCoord))
    }
  })
  const load = async (index: number, channel: number, colorSpace: THREE.ColorSpace) => {
    const t = ((await gltf.parser.getDependency('texture', index)) as THREE.Texture).clone()
    t.channel = channel
    t.colorSpace = colorSpace
    t.needsUpdate = true
    return t
  }
  await Promise.all([...found].map(async m => {
    const { mask, picture } = m.userData.maskedLayer as Masked
    ;[m.alphaMap, m.map] = await Promise.all([load(mask, 0, THREE.NoColorSpace), load(picture, 1, THREE.SRGBColorSpace)])
    m.transparent = true
  }))
  // left as they are stored: the console blends the stored values, see layOver
  await Promise.all([...over].map(async l => { l.map = await load(l.texture, 0, THREE.NoColorSpace) }))
}

const VERTEX = `
attribute vec2 overUv;
varying vec2 vOverUv;
#ifdef OVER_MASK
attribute vec2 overMaskUv;
varying vec2 vOverMaskUv;
#endif
`
const FRAGMENT = `
uniform sampler2D overMap;
varying vec2 vOverUv;
#ifdef OVER_MASK
uniform sampler2D overMask;
varying vec2 vOverMaskUv;
#endif
vec3 overStored(vec3 c) { return mix(1.055 * pow(max(c, 0.0), vec3(1.0 / 2.4)) - 0.055, c * 12.92, vec3(lessThanEqual(c, vec3(0.0031308)))); }
vec3 overLinear(vec3 c) { return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, vec3(lessThanEqual(c, vec3(0.04045)))); }
`
const BLEND = `
vec4 over = texture2D(overMap, vOverUv);
float overAlpha = over.OVER_ALPHA;
#ifdef OVER_MASK
overAlpha *= texture2D(overMask, vOverMaskUv).OVER_MASK;
#endif
vec3 under = overStored(diffuseColor.rgb);
diffuseColor.rgb = overLinear(clamp(OVER_BLEND, 0.0, 1.0));
`
const HOW = { mix: 'mix(under, over.rgb, overAlpha)', add: 'under + over.rgb * overAlpha', subtract: 'under - over.rgb * overAlpha' }

/** Makes a material draw its overlay: dirt and shade on Mario Stadium's walls, for one. */
export function layOver(mat: THREE.Material) {
  const o = mat.userData.overlay as Overlay | undefined
  if (!o?.picture.map || (o.mask && !o.mask.map)) return
  const alpha = (l: Layer) => l.alphaFromBrightness ? 'r' : 'a'
  // the defines are part of what three.js tells its programs apart by
  mat.defines = { ...mat.defines, OVER_ALPHA: alpha(o.picture), OVER_BLEND: HOW[o.blend], ...(o.mask && { OVER_MASK: alpha(o.mask) }) }
  mat.onBeforeCompile = shader => {
    shader.uniforms.overMap = { value: o.picture.map }
    if (o.mask) shader.uniforms.overMask = { value: o.mask.map }
    shader.vertexShader = VERTEX + shader.vertexShader.replace('#include <uv_vertex>',
      '#include <uv_vertex>\nvOverUv = overUv;\n#ifdef OVER_MASK\nvOverMaskUv = overMaskUv;\n#endif')
    shader.fragmentShader = FRAGMENT + shader.fragmentShader.replace('#include <map_fragment>', '#include <map_fragment>' + BLEND)
  }
}

/** Frees a material and all its textures. */
export function freeMaterial(mat: THREE.Material) {
  const { map, alphaMap } = mat as THREE.MeshBasicMaterial
  const { picture, mask } = (mat.userData.overlay ?? {}) as Partial<Overlay>
  for (const t of [map, alphaMap, picture?.map, mask?.map]) t?.dispose()
  mat.dispose()
}

/**
 * Draws what lies on or shows through other surfaces the way the console does: in the order of
 * the file. Markings, shadows and lettering are painted into the surface below them, and equal
 * depths cannot be told apart, so each layer (`extras.decal`) is also moved a hair forward. The
 * shift is the same at any angle: one that grows with the slope lifts the flat ground through
 * the raised trim around it. Solid scenery is left alone and drawn first.
 */
export function inFileOrder(m: THREE.Mesh, mats: THREE.Material[], order: number) {
  const { decal = 0, maskedLayer } = mats[0].userData as { decal?: number; maskedLayer?: Masked }
  for (const mat of mats) {
    if (!decal && !maskedLayer && !mat.transparent) continue
    m.renderOrder = order
    mat.forceSinglePass = true
    if (decal) {
      mat.polygonOffset = true
      mat.polygonOffsetUnits = -2 - decal
    }
    if (!mat.transparent) {
      // three.js draws solid materials before all others, so this joins the others, still solid
      mat.transparent = true
      mat.defines = { ...mat.defines, OPAQUE: '' }
    } else if (decal || maskedLayer) {
      mat.depthWrite = false   // only paint: what is painted next can lie a little lower
    } else if (!mat.alphaTest) {
      mat.alphaTest = 0.003    // the clear part of a surface hides nothing
    }
  }
}

/** A loader for the models the editor makes. */
export function modelLoader() {
  return new GLTFLoader().register(() => ({ name: 'layers', afterRoot: restoreLayers }))
}
