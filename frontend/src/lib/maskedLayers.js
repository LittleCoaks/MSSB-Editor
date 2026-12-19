import * as THREE from 'three'

/**
 * C3 modes A,C sample a coverage mask at UV0 and a repeating picture at UV1.
 * The glTF base map combines them for readers with one set of coordinates.
 * @param {import('three/examples/jsm/loaders/GLTFLoader.js').GLTF} gltf
 */
export async function restoreMaskedLayers(gltf) {
  /** @type {Map<number, Promise<THREE.Texture>>} */
  const textures = new Map()
  /** @param {number} index @param {boolean} color */
  function layer(index, color) {
    const key = index * 2 + Number(color)
    let pending = textures.get(key)
    if (!pending) {
      pending = gltf.parser.getDependency('texture', index).then((/** @type {THREE.Texture} */ original) => {
        const t = original.clone()
        t.channel = color ? 1 : 0
        t.colorSpace = color ? THREE.SRGBColorSpace : THREE.NoColorSpace
        if (!color) {
          t.generateMipmaps = false
          t.minFilter = THREE.LinearFilter
        }
        t.needsUpdate = true
        return t
      })
      textures.set(key, pending)
    }
    return pending
  }
  /** @type {Set<THREE.MeshStandardMaterial>} */
  const materials = new Set()
  // Some trim stands slightly proud of the ground and has no coplanar
  // decal number. Draw it over the flat shading under its edges.
  let lastDecal = 0
  gltf.scene.traverse(o => {
    if (o instanceof THREE.Mesh) lastDecal = Math.max(lastDecal, o.material.userData?.decal ?? 0)
  })
  gltf.scene.traverse(o => {
    if (o instanceof THREE.Mesh && o.geometry.hasAttribute('uv1') && o.material.userData?.maskedLayer) {
      materials.add(o.material)
      if (!o.material.userData.decal) o.renderOrder = lastDecal + 1
      const attr = o.geometry.getAttribute('color')
      if (attr) {
        // GX modulates the picture by the display-space vertex colour.
        const c = new THREE.Color()
        for (let i = 0; i < attr.count; i++) {
          c.fromBufferAttribute(attr, i).convertSRGBToLinear()
          attr.setXYZ(i, c.r, c.g, c.b)
        }
      }
    }
  })
  await Promise.all([...materials].map(async material => {
    const {mask, color} = material.userData.maskedLayer
    const [alphaMap, map] = await Promise.all([layer(mask, false), layer(color, true)])
    material.map = map
    material.alphaMap = alphaMap
    material.transparent = true
    material.depthWrite = false
  }))
}
