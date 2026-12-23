import * as THREE from 'three'
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js'

/** A material's two textures when one is a mask for the other (`extras.maskedLayer`). */
interface Masked { mask: number; picture: number }

/**
 * Some surfaces show a picture through a mask, each on coordinates of its own: the emblem in
 * Yoshi Park's outfield is a mask with grass that repeats in it. The material's own texture is
 * the two in one, for programs that know nothing of this. This puts the two back.
 */
async function restoreMaskedLayers(gltf: GLTF) {
  const found = new Set<THREE.MeshStandardMaterial>()
  gltf.scene.traverse(o => {
    if (!(o instanceof THREE.Mesh) || !o.geometry.hasAttribute('uv1')) return
    if (o.material.userData?.maskedLayer) found.add(o.material)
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
  return new GLTFLoader().register(() => ({ name: 'maskedLayers', afterRoot: restoreMaskedLayers }))
}
