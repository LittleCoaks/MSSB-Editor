//! Port of zzzzdat/c3.py's `to_obj` and `to_glb` (with `_rig`): the OBJ text and
//! the binary glTF 2.0 writer, with materials, samplers per wrap mode, textures,
//! skins and animations.
//!
//! The JSON chunk is built with serde_json (`preserve_order`), with keys in the
//! order the Python dict literals list them. The BIN chunk is byte-identical to
//! the Python output: views and accessors are created in the same order.

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Map, Value};

use crate::anim::{bone_order, is_static, unique_names, Bank, FRAME_RATE};
use crate::anim_curve::Mode;
use crate::c3::{
    decal_levels, invert, mtx_column_major, skinned_mesh_index, unit, Bone, Draw, Key, Layer, Mat4,
    Mesh, Model, Overlay, Picture, TexBlend,
};
use crate::skin::SkinWeights;

const IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// One animation bank for a rigged glTF: its label, the bank, and the bank's
/// key (the optional third item of c3.py's tuples), written to each animation's
/// `extras.bank` when present.
#[derive(Debug, Clone)]
pub struct RigBank<'a> {
    pub label: String,
    pub bank: &'a Bank,
    pub key: Option<Value>,
}

/// A frame's time, never below what it should be. Blender leaves out an animation's last frame
/// when its time is the least bit too low.
fn seconds(frame: f64) -> f32 {
    let time = (frame / FRAME_RATE) as f32;
    if f64::from(time) * FRAME_RATE < frame {
        time.next_up()
    } else {
        time
    }
}

/// Python's `repr()` of a float: the shortest text that reads back as the same
/// double, in fixed notation for exponents -4..16 and `1e-05` style otherwise.
pub fn py_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0" } else { "0.0" }.to_string();
    }
    // Rust's shortest form can round a tie in the last digit up where Python
    // rounds half to even. When the correctly rounded text of the same length
    // reads back as x, it is the one Python prints.
    let shortest = format!("{x:e}");
    let shortest_mant = shortest
        .split_once('e')
        .map_or(shortest.as_str(), |(m, _)| m);
    let ndigits = shortest_mant.chars().filter(|c| c.is_ascii_digit()).count();
    let rounded = format!("{x:.*e}", ndigits - 1);
    let sci = if ndigits > 0 && rounded.parse::<f64>() == Ok(x) {
        rounded
    } else {
        shortest
    };
    let (mant, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (sign, mant) = match mant.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mant),
    };
    let digits: String = mant.chars().filter(|&c| c != '.').collect();
    if (-4..16).contains(&exp) {
        let body = if exp >= 0 {
            let point = exp as usize + 1;
            if digits.len() <= point {
                format!("{digits}{}.0", "0".repeat(point - digits.len()))
            } else {
                format!("{}.{}", &digits[..point], &digits[point..])
            }
        } else {
            format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        };
        format!("{sign}{body}")
    } else {
        let (first, rest) = digits.split_at(1);
        let mant = if rest.is_empty() {
            first.to_string()
        } else {
            format!("{first}.{rest}")
        };
        format!(
            "{sign}{mant}e{}{:02}",
            if exp < 0 { '-' } else { '+' },
            exp.unsigned_abs()
        )
    }
}

/// The OBJ text of a model. Vertices carry the colour index too; OBJ has no
/// place for it, so it is dropped.
pub fn to_obj(model: &Model, mtl_name: Option<&str>) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(name) = mtl_name.filter(|s| !s.is_empty()) {
        lines.push(format!("mtllib {name}"));
    }
    let (mut vbase, mut nbase, mut tbase) = (0usize, 0usize, 0usize);
    for m in &model.meshes {
        lines.push(format!("o {}", m.name));
        for [x, y, z] in &m.positions {
            lines.push(format!("v {} {} {}", py_repr(*x), py_repr(*y), py_repr(*z)));
        }
        for [x, y, z] in &m.normals {
            lines.push(format!(
                "vn {} {} {}",
                py_repr(*x),
                py_repr(*y),
                py_repr(*z)
            ));
        }
        for [u, v] in &m.uvs {
            lines.push(format!("vt {} {}", py_repr(*u), py_repr(1.0 - v)));
        }
        for (k, d) in m.draws.iter().enumerate() {
            lines.push(format!("g {}_{k}", m.name));
            if let Some(t) = d.texture {
                lines.push(format!("usemtl tex{t}"));
            }
            for tri in d.outward() {
                let mut parts: Vec<String> = Vec::new();
                for (p, n, t, _col) in tri {
                    // an index past the end would make the whole file unreadable
                    let Some(p) = p.filter(|&p| p < m.positions.len()) else {
                        break;
                    };
                    let n = n.filter(|&n| n < m.normals.len());
                    let t = t.filter(|&t| t < m.uvs.len());
                    let mut s = (p + 1 + vbase).to_string();
                    if t.is_some() || n.is_some() {
                        s.push('/');
                        if let Some(t) = t {
                            s.push_str(&(t + 1 + tbase).to_string());
                        }
                    }
                    if let Some(n) = n {
                        s.push('/');
                        s.push_str(&(n + 1 + nbase).to_string());
                    }
                    parts.push(s);
                }
                if parts.len() == 3 {
                    lines.push(format!("f {}", parts.join(" ")));
                }
            }
        }
        vbase += m.positions.len();
        nbase += m.normals.len();
        tbase += m.uvs.len();
    }
    lines.join("\n") + "\n"
}

/// The arguments of `Writer::material`.
type MaterialKey = (
    Option<usize>,
    usize,
    bool,
    bool,
    u32,
    Option<(usize, usize)>,
    Option<OverlayKey>,
    (u32, usize),
);

/// The glTF buffer, views, accessors, images, textures, materials and samplers
/// being built, with the lookup tables that share them (c3.py's closures).
struct Writer<'a> {
    bufs: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    images: Vec<Value>,
    gtextures: Vec<Value>,
    samplers: Vec<Value>,
    materials: Vec<Value>,
    mat_for: HashMap<MaterialKey, usize>,
    /// how many materials have the same first part of their name
    names: HashMap<String, usize>,
    tex_index: HashMap<(usize, u32), usize>,
    image_index: HashMap<usize, usize>,
    sampler_index: HashMap<u32, usize>,
    textures: &'a HashMap<usize, Vec<u8>>,
    tex_modes: &'a HashMap<usize, String>,
}

const TARGET_ARRAY_BUFFER: u32 = 34962;
const TARGET_ELEMENT_ARRAY_BUFFER: u32 = 34963;
const FLOAT: u32 = 5126;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;

impl<'a> Writer<'a> {
    fn new(textures: &'a HashMap<usize, Vec<u8>>, tex_modes: &'a HashMap<usize, String>) -> Self {
        Writer {
            bufs: Vec::new(),
            views: Vec::new(),
            accessors: Vec::new(),
            images: Vec::new(),
            gtextures: Vec::new(),
            samplers: Vec::new(),
            materials: Vec::new(),
            mat_for: HashMap::new(),
            names: HashMap::new(),
            tex_index: HashMap::new(),
            image_index: HashMap::new(),
            sampler_index: HashMap::new(),
            textures,
            tex_modes,
        }
    }

    /// Append `blob` to the buffer (4-byte aligned) as a new buffer view.
    fn add_view(&mut self, blob: &[u8], target: Option<u32>) -> usize {
        while !self.bufs.len().is_multiple_of(4) {
            self.bufs.push(0);
        }
        let mut view =
            json!({"buffer": 0, "byteOffset": self.bufs.len(), "byteLength": blob.len()});
        if let Some(t) = target {
            view["target"] = json!(t);
        }
        self.bufs.extend_from_slice(blob);
        self.views.push(view);
        self.views.len() - 1
    }

    fn add_accessor(
        &mut self,
        view: usize,
        count: usize,
        ctype: u32,
        atype: &str,
        min_max: Option<(Vec<f64>, Vec<f64>)>,
    ) -> usize {
        let mut acc =
            json!({"bufferView": view, "componentType": ctype, "count": count, "type": atype});
        if let Some((mn, mx)) = min_max {
            acc["min"] = json!(mn);
            acc["max"] = json!(mx);
        }
        self.accessors.push(acc);
        self.accessors.len() - 1
    }

    /// One image per texture, one glTF texture per (texture, wrap modes): a
    /// logo drawn clamped must not tile, which a shared repeating sampler did.
    fn gltf_texture(&mut self, tex: usize, wrap: u32) -> usize {
        let textures = self.textures;
        if !self.image_index.contains_key(&tex) {
            if let Some(blob) = textures.get(&tex) {
                let view = self.add_view(blob, None);
                self.images
                    .push(json!({"bufferView": view, "mimeType": "image/png"}));
                self.image_index.insert(tex, self.images.len() - 1);
            }
        }
        if !self.sampler_index.contains_key(&wrap) {
            let mode = |m: u32| match m {
                0 => 33071,
                2 => 33648,
                _ => 10497,
            };
            self.samplers.push(json!({
                "magFilter": 9729,
                "minFilter": 9987,
                "wrapS": mode(wrap & 0xF),
                "wrapT": mode(wrap >> 4),
            }));
            self.sampler_index.insert(wrap, self.samplers.len() - 1);
        }
        if !self.tex_index.contains_key(&(tex, wrap)) {
            let source = self.image_index.get(&tex).copied().unwrap_or(0);
            let sampler = self.sampler_index.get(&wrap).copied().unwrap_or(0);
            self.gtextures
                .push(json!({"source": source, "sampler": sampler}));
            self.tex_index.insert((tex, wrap), self.gtextures.len() - 1);
        }
        self.tex_index.get(&(tex, wrap)).copied().unwrap_or(0)
    }

    /// The material for a draw. `see_through` when the draw's own vertex colours
    /// carry alpha below 1: the game fades those polygons (the mown stripes on a
    /// field are painted at a third of full strength), which an OPAQUE material
    /// would throw away. `masked` is the mask and the picture of a draw whose `tex` is the two
    /// in one, each as a glTF texture: a viewer that knows them can draw the picture at its
    /// own size. `over` is the same for what the draw lays over that (`extras.overlay`).
    /// Draws with another `look` (`Draw::look` and their pass, see `passes`) get a material of
    /// their own, and every material has a name of its own. The code of the look is in the name,
    /// so an import finds the console's settings by it, whichever export the name is from.
    #[allow(clippy::too_many_arguments)]
    fn material(
        &mut self,
        tex: Option<usize>,
        decal: usize,
        see_through: bool,
        glow: bool,
        wrap: u32,
        masked: Option<(usize, usize)>,
        over: Option<OverlayKey>,
        look: (u32, usize),
    ) -> usize {
        let key = (tex, decal, see_through, glow, wrap, masked, over, look);
        if let Some(&i) = self.mat_for.get(&key) {
            return i;
        }
        let tex_modes = self.tex_modes;
        let kind: &str = match tex {
            Some(t) => tex_modes.get(&t).map_or("opaque", String::as_str),
            None => "opaque",
        };
        let mut name = match tex {
            Some(t) => format!("tex{t}"),
            None => "untextured".to_string(),
        };
        if look.0 != 0 {
            name.push_str(&format!("_{:06x}", look.0));
        }
        if decal != 0 {
            name.push_str(&format!("_decal{decal}"));
        }
        if see_through {
            name.push_str("_fade");
        }
        let same = self.names.entry(name.clone()).or_insert(0);
        *same += 1;
        if *same > 1 {
            name.push_str(&format!("_{same}"));
        }
        let mut mat = json!({
            "name": name,
            "doubleSided": true,
            "pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 1.0},
        });
        if see_through {
            mat["alphaMode"] = json!("BLEND");
        }
        if let Some(t) = tex {
            if self.textures.contains_key(&t) {
                let index = self.gltf_texture(t, wrap);
                mat["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index": index});
                // a gradient in the alpha only means "see through me" on a layer laid
                // over another surface. On a surface of its own it is part of how the
                // console shaded the texture, and blending it turns solid scenery
                // translucent - Wario Palace's statues are a greyscale atlas whose
                // palette is two thirds part-alpha.
                if kind == "alpha" || (matches!(kind, "blend" | "add") && decal != 0) {
                    mat["alphaMode"] = json!("BLEND");
                } else if kind == "mask" || (kind == "blend" && !see_through) {
                    mat["alphaMode"] = json!("MASK");
                    mat["alphaCutoff"] = json!(0.5);
                }
            }
        }
        let mut extras = Map::new();
        if decal != 0 {
            extras.insert("decal".into(), json!(decal));
        }
        if (kind == "add" && decal != 0) || glow {
            extras.insert("blend".into(), json!("add"));
        } else if tex.is_none() && see_through {
            // no texture, only a white-to-clear vertex fade: a shaft of light (DK Jungle's
            // sun rays). How strong the game draws it is set in code; a third is a guess.
            extras.insert("blend".into(), json!("add"));
            extras.insert("dim".into(), json!(0.35));
        }
        if let Some((mask, picture)) = masked {
            extras.insert(
                "maskedLayer".into(),
                json!({"mask": mask, "picture": picture}),
            );
        }
        if let Some(OverlayKey {
            blend,
            picture,
            mask,
        }) = over
        {
            let layer = |(texture, set, grey): (usize, usize, bool)| json!({"texture": texture, "texCoord": set, "alphaFromBrightness": grey});
            let mut o = json!({"blend": blend.name(), "picture": layer(picture)});
            if let Some(m) = mask {
                o["mask"] = layer(m);
            }
            extras.insert("overlay".into(), o);
        }
        if !extras.is_empty() {
            mat["extras"] = Value::Object(extras);
        }
        self.materials.push(mat);
        let index = self.materials.len() - 1;
        self.mat_for.insert(key, index);
        index
    }
}

/// Add `child` to the `children` list of `nodes[parent]`, if both exist.
fn add_child(nodes: &mut [Value], parent: usize, child: usize) {
    if let Some(arr) = nodes
        .get_mut(parent)
        .and_then(|n| n.get_mut("children"))
        .and_then(Value::as_array_mut)
    {
        arr.push(json!(child));
    }
}

/// Node index of the bone at `offset` (0 when the bone is not in the tree).
fn node_index(node_of: &HashMap<u32, usize>, offset: u32) -> usize {
    node_of.get(&offset).copied().unwrap_or(0)
}

/// The names of a skeleton's bones. A few objects have several with the same number.
pub fn bone_names(order: &[&Bone]) -> Vec<String> {
    let mut seen: HashMap<u16, usize> = HashMap::new();
    let name = |b: &&Bone| {
        let n = seen.entry(b.id).or_default();
        *n += 1;
        match *n {
            1 => format!("bone{}", b.id),
            n => format!("bone{}_{n}", b.id),
        }
    };
    order.iter().map(name).collect()
}

/// Bone nodes, the actor root, and the animation and skin records of a rig.
/// Returns (scene root nodes, skins, animations).
fn rig(
    w: &mut Writer,
    nodes: &mut Vec<Value>,
    bones: &[Bone],
    mesh_node_of: &BTreeMap<usize, usize>,
    skinned_mesh: Option<usize>,
    banks: &[RigBank],
    model_meshes: &[Mesh],
) -> (Vec<usize>, Vec<Value>, Vec<Value>) {
    // Bone node order is the pre-order traversal, so skin joint indices need no remapping.
    let order = bone_order(bones);
    let mut node_of: HashMap<u32, usize> = HashMap::new();
    for (b, name) in order.iter().zip(bone_names(&order)) {
        node_of.insert(b.offset, nodes.len());
        nodes.push(json!({
            "name": name,
            "translation": b.trans,
            "rotation": b.quat,
            "scale": b.scale,
            "children": [],
        }));
    }
    let parent_node = |b: &Bone| {
        if b.parent != 0 {
            node_of.get(&b.parent).copied()
        } else {
            None
        }
    };
    for b in &order {
        if let (Some(pb), true) = (parent_node(b), b.inherit) {
            add_child(nodes, pb, node_index(&node_of, b.offset));
        }
    }
    let flip = nodes.len();
    nodes.push(json!({"name": "actor", "rotation": [1.0, 0.0, 0.0, 0.0], "children": []})); // 180 deg about X
    for b in &order {
        if parent_node(b).is_none() || !b.inherit {
            add_child(nodes, flip, node_index(&node_of, b.offset));
        }
    }
    let by_id: HashMap<u16, &Bone> = bones.iter().map(|b| (b.id, b)).collect();
    for (&mi, &ni) in mesh_node_of {
        let owner = order
            .iter()
            .find(|b| b.geo.is_some_and(|g| usize::from(g) == mi));
        let att = model_meshes.get(mi).and_then(|m| m.attach);
        if let Some(ab) = att.and_then(|a| by_id.get(&a)) {
            add_child(nodes, node_index(&node_of, ab.offset), ni);
        } else if let (Some(ow), true) = (owner, Some(mi) != skinned_mesh) {
            add_child(nodes, node_index(&node_of, ow.offset), ni);
        } else {
            add_child(nodes, flip, ni);
        }
    }
    for n in nodes.iter_mut() {
        if let Some(obj) = n.as_object_mut() {
            if obj
                .get("children")
                .and_then(Value::as_array)
                .is_some_and(|c| c.is_empty())
            {
                obj.remove("children");
            }
        }
    }

    let mut skins = Vec::new();
    if let Some(sk) = skinned_mesh.filter(|s| mesh_node_of.contains_key(s)) {
        let mut ibm = Vec::with_capacity(order.len() * 64);
        for b in &order {
            let world = b.world.unwrap_or(IDENTITY);
            ibm.extend(mtx_column_major(&invert(&world)));
        }
        let joints: Vec<usize> = order
            .iter()
            .map(|b| node_index(&node_of, b.offset))
            .collect();
        let view = w.add_view(&ibm, None);
        let accessor = w.add_accessor(view, order.len(), FLOAT, "MAT4", None);
        skins.push(json!({"joints": joints, "skeleton": flip, "inverseBindMatrices": accessor}));
        if let Some(node) = mesh_node_of.get(&sk).and_then(|&n| nodes.get_mut(n)) {
            node["skin"] = json!(0);
        }
    }

    let mut animations = Vec::new();
    for rb in banks {
        let names = unique_names(&rb.bank.sequences);
        for (seq, name) in rb.bank.sequences.iter().zip(names) {
            if is_static(seq) {
                continue; // a placeholder that holds the rest pose: nothing to play
            }
            let mut samplers: Vec<Value> = Vec::new();
            let mut channels: Vec<Value> = Vec::new();
            for (tr, b) in seq.moves(&order) {
                let keys = tr.baked();
                let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
                    continue;
                };
                let node = node_index(&node_of, b.offset);
                let n = keys.len();
                let times: Vec<u8> = keys
                    .iter()
                    .flat_map(|k| seconds(k.time).to_le_bytes())
                    .collect();
                let view = w.add_view(&times, None);
                let tacc = w.add_accessor(
                    view,
                    n,
                    FLOAT,
                    "SCALAR",
                    Some((
                        vec![f64::from(seconds(first.time))],
                        vec![f64::from(seconds(last.time))],
                    )),
                );
                let step = |m: Mode| if m == Mode::Hold { "STEP" } else { "LINEAR" };
                if first.quat.is_some() {
                    let blob: Vec<u8> = keys
                        .iter()
                        .flat_map(|k| k.quat.unwrap_or([0.0, 0.0, 0.0, 1.0]))
                        .flat_map(|c| (c as f32).to_le_bytes())
                        .collect();
                    let view = w.add_view(&blob, None);
                    let out = w.add_accessor(view, n, FLOAT, "VEC4", None);
                    samplers.push(
                        json!({"input": tacc, "output": out, "interpolation": step(tr.quat_mode)}),
                    );
                    channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": node, "path": "rotation"}}));
                }
                if first.trans.is_some() {
                    let blob: Vec<u8> = keys
                        .iter()
                        .flat_map(|k| k.trans.unwrap_or([0.0, 0.0, 0.0]))
                        .flat_map(|c| (c as f32).to_le_bytes())
                        .collect();
                    let view = w.add_view(&blob, None);
                    let out = w.add_accessor(view, n, FLOAT, "VEC3", None);
                    samplers.push(
                        json!({"input": tacc, "output": out, "interpolation": step(tr.trans_mode)}),
                    );
                    channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": node, "path": "translation"}}));
                }
                if first.scale.is_some() {
                    let blob: Vec<u8> = keys
                        .iter()
                        .flat_map(|k| k.scale.unwrap_or([1.0, 1.0, 1.0]))
                        .flat_map(|c| (c as f32).to_le_bytes())
                        .collect();
                    let view = w.add_view(&blob, None);
                    let out = w.add_accessor(view, n, FLOAT, "VEC3", None);
                    samplers.push(
                        json!({"input": tacc, "output": out, "interpolation": step(tr.scale_mode)}),
                    );
                    channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": node, "path": "scale"}}));
                }
            }
            if !channels.is_empty() {
                let name = if rb.label.is_empty() {
                    name
                } else {
                    format!("{} / {name}", rb.label)
                };
                let mut anim = json!({"name": name, "samplers": samplers, "channels": channels});
                if let Some(key) = &rb.key {
                    anim["extras"] = json!({"bank": key});
                }
                animations.push(anim);
            }
        }
    }
    (vec![flip], skins, animations)
}

/// The picture of a masked draw, with its mask and itself as glTF textures. None for any other
/// draw, and when a corner has no place in the picture.
fn masked<'a>(w: &mut Writer, m: &Mesh, d: &'a Draw) -> Option<(&'a Picture, (usize, usize))> {
    let p = d.picture.as_ref()?;
    let mask = p.mask?;
    let has = |t| w.textures.contains_key(&t);
    let placed = |v: &Option<usize>| v.is_some_and(|i| i < m.uvs1.len());
    let all = p.uvs.len() == d.tris.len() && p.uvs.iter().flatten().all(placed);
    if !all || !has(mask) || !has(p.texture) {
        return None;
    }
    let mask = w.gltf_texture(mask, d.wrap);
    Some((p, (mask, w.gltf_texture(p.texture, p.wrap))))
}

/// A draw's overlay as a material names it: glTF texture, set of coordinates and whether its
/// alpha is in its brightness.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct OverlayKey {
    blend: TexBlend,
    picture: (usize, usize, bool),
    mask: Option<(usize, usize, bool)>,
}

/// What a draw lays over its texture. None when a texture or a corner's place in it is missing.
fn overlay<'a>(w: &mut Writer, m: &Mesh, d: &'a Draw) -> Option<(&'a Overlay, OverlayKey)> {
    let o = d.overlay.as_ref()?;
    let whole = |l: &Layer| {
        let count = if l.set == 1 { &m.uvs1 } else { &m.uvs2 }.len();
        let placed = |v: &Option<usize>| v.is_some_and(|i| i < count);
        l.uvs.len() == d.tris.len() && l.uvs.iter().flatten().all(placed)
    };
    let all = std::iter::once(&o.picture).chain(&o.mask);
    if !all
        .into_iter()
        .all(|l| w.textures.contains_key(&l.texture) && whole(l))
    {
        return None;
    }
    let mut layer = |l: &Layer| (w.gltf_texture(l.texture, l.wrap), l.set, l.grey);
    let key = OverlayKey {
        blend: o.blend,
        picture: layer(&o.picture),
        mask: o.mask.as_ref().map(layer),
    };
    Some((o, key))
}

/// Which pass each draw of a mesh belongs to, among those that look the same.
///
/// A 3D program puts all that has one material together, and the console draws in order: what
/// lies in a surface, or lets it shine through, has to come after it. So a draw can only join
/// an earlier one with its look when nothing that touches it comes in between. Otherwise it
/// starts a new pass, which gets a material of its own.
fn passes(m: &Mesh, levels: &[usize], clear: &[bool]) -> Vec<usize> {
    let boxes: Vec<[[f64; 2]; 3]> = m
        .draws
        .iter()
        .map(|d| {
            let points = || {
                d.tris
                    .iter()
                    .flatten()
                    .filter_map(|k| m.positions.get(k.0?))
            };
            [0, 1, 2].map(|axis| {
                let on = || points().map(|p| p[axis]);
                [on().fold(f64::MAX, f64::min), on().fold(f64::MIN, f64::max)]
            })
        })
        .collect();
    let touch = |a: usize, b: usize| {
        let near = |a: &[f64; 2], b: &[f64; 2]| a[0] <= b[1] + 0.01 && b[0] <= a[1] + 0.01;
        let ordered = |i: usize| clear[i] || levels[i] > 0;
        (ordered(a) || ordered(b)) && boxes[a].iter().zip(&boxes[b]).all(|(a, b)| near(a, b))
    };
    // the draws of each pass, in the order the passes begin
    let mut all: Vec<(u32, usize, Vec<usize>)> = Vec::new();
    let mut out = Vec::with_capacity(m.draws.len());
    for (i, d) in m.draws.iter().enumerate() {
        let after = all.iter().rposition(|p| p.2.iter().any(|&j| touch(i, j)));
        // a pass that begins no earlier than the last one this draw touches
        let from = after.unwrap_or(0);
        let known = all[from..].iter_mut().find(|p| p.0 == d.look);
        match known {
            Some(p) => {
                p.2.push(i);
                out.push(p.1);
            }
            None => {
                let pass = all.iter().filter(|p| p.0 == d.look).count();
                all.push((d.look, pass, vec![i]));
                out.push(pass);
            }
        }
    }
    out
}

/// The primitives of one mesh, in c3.py's order: per draw, its vertex
/// accessors, then the index accessor, then the material.
fn mesh_primitives(
    w: &mut Writer,
    m: &Mesh,
    mi: usize,
    skinned: Option<usize>,
    moves: &Moves,
) -> Vec<Value> {
    let mut prims = Vec::new();
    let levels = decal_levels(m);
    let tex_modes = w.tex_modes;
    let mode = |t: Option<usize>| t.and_then(|t| tex_modes.get(&t)).map(String::as_str);
    let pale = |k: Option<&str>| matches!(k, Some("white") | Some("beam"));
    let level = |i: usize| levels.get(i).copied().unwrap_or(0);
    // light effects, which the console added to the scene: a flare (a
    // light-on-black texture that is not a decal on some surface) and a beam -
    // a white or pale-gradient texture on a draw whose vertex colours fade to
    // black, in a mesh with flares or one that is nothing but beams (solid
    // white trim shaded to black is common: Peach's castle). Mario Stadium's light
    // towers, Toy Field's spotlights. Drawn solid they are black blobs and grey cones.
    let colour_of = |d: &Draw| -> Vec<[f64; 4]> {
        d.tris
            .iter()
            .flatten()
            .filter_map(|v| v.3)
            .filter(|&c| c < m.colors.len())
            .map(|c| m.colors[c])
            .collect()
    };
    let fades = |d: &Draw| {
        colour_of(d)
            .iter()
            .any(|k| 0.299 * k[0] + 0.587 * k[1] + 0.114 * k[2] < 0.02)
    };
    // no vertex alpha: a white layer that fades out by alpha is a shadow laid on the field, not a beam
    let solid = |d: &Draw| colour_of(d).iter().all(|k| k[3] > 0.99);
    let flares: Vec<bool> = m
        .draws
        .iter()
        .enumerate()
        .map(|(i, d)| mode(d.texture) == Some("add") && level(i) == 0)
        .collect();
    let only_light = m.draws.iter().all(|d| pale(mode(d.texture)));
    let glows: Vec<bool> = m
        .draws
        .iter()
        .enumerate()
        .map(|(i, d)| {
            (flares[i] && m.colors.len() > 1)
                || (pale(mode(d.texture))
                    && level(i) == 0
                    && solid(d)
                    && fades(d)
                    && (flares.iter().any(|&f| f)
                        || (only_light && mode(d.texture) == Some("beam"))))
        })
        .collect();

    let clear: Vec<bool> = m
        .draws
        .iter()
        .map(|d| mode(d.texture).is_some_and(|k| k != "opaque") || !solid(d))
        .collect();
    let passes = passes(m, &levels, &clear);
    for (di, d) in m.draws.iter().enumerate() {
        let layer = masked(w, m, d);
        let over = overlay(w, m, d);
        // each corner's place in the second and third sets of coordinates, for what uses them
        let on_top = |set: usize| {
            let o = over?.0;
            let mut layers = std::iter::once(&o.picture).chain(&o.mask);
            layers.find(|l| l.set == set).map(|l| &l.uvs)
        };
        let set1 = layer.map(|(p, _)| &p.uvs).or_else(|| on_top(1));
        let set2 = on_top(2);
        let mut vmap: HashMap<(Key, usize, usize), usize> = HashMap::new();
        let mut pos: Vec<[f64; 3]> = Vec::new();
        let mut nrm: Vec<[f64; 3]> = Vec::new();
        let mut uv: Vec<[f64; 2]> = Vec::new();
        let mut uv1: Vec<[f64; 2]> = Vec::new();
        let mut uv2: Vec<[f64; 2]> = Vec::new();
        let mut col: Vec<[f64; 4]> = Vec::new();
        let mut idx: Vec<usize> = Vec::new();
        let mut joints: Vec<[u16; 4]> = Vec::new();
        let mut weights: Vec<[f64; 4]> = Vec::new();
        let mut from: Vec<usize> = Vec::new();
        let any_key = |f: fn(&Key) -> bool| d.tris.iter().flatten().any(f);
        // vertex colours carry the baked lighting; a single colour for the whole mesh is left out
        let has_n = !m.normals.is_empty() && any_key(|v| v.1.is_some());
        let has_t = !m.uvs.is_empty() && any_key(|v| v.2.is_some());
        let has_c = m.colors.len() > 1 && any_key(|v| v.3.is_some());
        for (n, key) in d.outward().flatten().enumerate() {
            let key = &key;
            // the same corner can have another place in the picture; `outward` swaps two
            let place = |set: Option<&Vec<[Option<usize>; 3]>>| {
                set.map_or(0, |s| s[n / 3][[0, 2, 1][n % 3]].unwrap_or(0))
            };
            let (second, third) = (place(set1), place(set2));
            let Some(p) = key.0.filter(|&p| p < m.positions.len()) else {
                idx.push(0);
                continue;
            };
            let slot = match vmap.get(&(*key, second, third)) {
                Some(&s) => s,
                None => {
                    let s = pos.len();
                    vmap.insert((*key, second, third), s);
                    pos.push(m.positions[p]);
                    from.push(p);
                    if Some(mi) == skinned {
                        let mut ws4 = [(0u16, 0.0f64); 4];
                        let ws: Vec<(u16, f64)> = moves
                            .skin
                            .get(&p)
                            .filter(|w| !w.is_empty())
                            .cloned()
                            .unwrap_or_else(|| vec![(0, 1.0)]);
                        for (slot4, &x) in ws4.iter_mut().zip(ws.iter()) {
                            *slot4 = x;
                        }
                        joints.push([ws4[0].0, ws4[1].0, ws4[2].0, ws4[3].0]);
                        weights.push([ws4[0].1, ws4[1].1, ws4[2].1, ws4[3].1]);
                    }
                    if has_n {
                        nrm.push(
                            key.1
                                .filter(|&i| i < m.normals.len())
                                .map_or([0.0, 1.0, 0.0], |i| m.normals[i]),
                        );
                    }
                    if has_t {
                        uv.push(
                            key.2
                                .filter(|&i| i < m.uvs.len())
                                .map_or([0.0, 0.0], |i| m.uvs[i]),
                        );
                    }
                    if set1.is_some() || set2.is_some() {
                        uv1.push(m.uvs1.get(second).copied().unwrap_or_default());
                    }
                    if set2.is_some() {
                        uv2.push(m.uvs2[third]);
                    }
                    if has_c {
                        col.push(
                            key.3
                                .filter(|&i| i < m.colors.len())
                                .map_or([1.0, 1.0, 1.0, 1.0], |i| m.colors[i]),
                        );
                    }
                    s
                }
            };
            idx.push(slot);
        }
        if pos.is_empty() {
            continue;
        }
        let pblob: Vec<u8> = pos
            .iter()
            .flatten()
            .flat_map(|c| (*c as f32).to_le_bytes())
            .collect();
        let mn: Vec<f64> = (0..3)
            .map(|i| pos.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min))
            .collect();
        let mx: Vec<f64> = (0..3)
            .map(|i| pos.iter().map(|p| p[i]).fold(f64::NEG_INFINITY, f64::max))
            .collect();
        let mut attrs = Map::new();
        let view = w.add_view(&pblob, Some(TARGET_ARRAY_BUFFER));
        attrs.insert(
            "POSITION".into(),
            json!(w.add_accessor(view, pos.len(), FLOAT, "VEC3", Some((mn, mx)))),
        );
        if has_n {
            let blob: Vec<u8> = nrm
                .iter()
                .flat_map(|&n| unit(n))
                .flat_map(|c| (c as f32).to_le_bytes())
                .collect();
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            attrs.insert(
                "NORMAL".into(),
                json!(w.add_accessor(view, nrm.len(), FLOAT, "VEC3", None)),
            );
        }
        if has_t {
            let blob: Vec<u8> = uv
                .iter()
                .flatten()
                .flat_map(|c| (*c as f32).to_le_bytes())
                .collect();
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            attrs.insert(
                "TEXCOORD_0".into(),
                json!(w.add_accessor(view, uv.len(), FLOAT, "VEC2", None)),
            );
        }
        // glTF wants no gap in the numbers: a third set always comes with a second
        let sets = [
            (set1.is_some() || set2.is_some(), &uv1, "TEXCOORD_1"),
            (set2.is_some(), &uv2, "TEXCOORD_2"),
        ];
        for (used, set, name) in sets {
            if !used {
                continue;
            }
            let coords = set.iter().flatten();
            let blob: Vec<u8> = coords.flat_map(|c| (*c as f32).to_le_bytes()).collect();
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            attrs.insert(
                name.into(),
                json!(w.add_accessor(view, set.len(), FLOAT, "VEC2", None)),
            );
        }
        if has_c {
            let blob: Vec<u8> = col
                .iter()
                .flatten()
                .flat_map(|c| (*c as f32).to_le_bytes())
                .collect();
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            attrs.insert(
                "COLOR_0".into(),
                json!(w.add_accessor(view, col.len(), FLOAT, "VEC4", None)),
            );
        }
        if Some(mi) == skinned {
            let blob: Vec<u8> = joints
                .iter()
                .flatten()
                .flat_map(|j| j.to_le_bytes())
                .collect();
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            attrs.insert(
                "JOINTS_0".into(),
                json!(w.add_accessor(view, joints.len(), UNSIGNED_SHORT, "VEC4", None)),
            );
            let blob: Vec<u8> = weights
                .iter()
                .flatten()
                .flat_map(|c| (*c as f32).to_le_bytes())
                .collect();
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            attrs.insert(
                "WEIGHTS_0".into(),
                json!(w.add_accessor(view, weights.len(), FLOAT, "VEC4", None)),
            );
        }
        let targets = moves.shapes.get(&mi).map(|s| targets(w, s, &from));
        let iblob: Vec<u8> = idx.iter().flat_map(|&i| (i as u32).to_le_bytes()).collect();
        let view = w.add_view(&iblob, Some(TARGET_ELEMENT_ARRAY_BUFFER));
        let indices = w.add_accessor(view, idx.len(), UNSIGNED_INT, "SCALAR", None);
        let faded = has_c && col.iter().any(|c| c[3] < 0.99);
        let material = w.material(
            d.texture,
            level(di),
            faded,
            glows[di],
            d.wrap,
            layer.map(|l| l.1),
            over.map(|o| o.1),
            (d.look, passes[di]),
        );
        let mut prim = json!({
            "attributes": Value::Object(attrs),
            "indices": indices,
            "material": material,
            "mode": 4,
        });
        if let Some(t) = targets {
            prim["targets"] = t;
        }
        prims.push(prim);
    }
    prims
}

/// The shapes of a primitive with the mesh's points `from`.
fn targets(w: &mut Writer, shapes: &Shapes, from: &[usize]) -> Value {
    let mut out = Vec::new();
    for shape in 0..shapes.numbers.len() {
        let mut target = Map::new();
        let kinds = [("POSITION", true), ("NORMAL", shapes.normals)];
        for (part, (name, used)) in kinds.into_iter().enumerate() {
            if !used {
                continue;
            }
            let at = |p: &usize| shapes.points.get(p).map_or([0.0; 3], |s| s[shape][part]);
            let all: Vec<[f64; 3]> = from.iter().map(at).collect();
            let blob: Vec<u8> = all
                .iter()
                .flatten()
                .flat_map(|c| (*c as f32).to_le_bytes())
                .collect();
            let end = |f: fn(f64, f64) -> f64, from: f64| {
                (0..3)
                    .map(|i| all.iter().map(|p| p[i]).fold(from, f))
                    .collect()
            };
            let ends = (part == 0).then(|| (end(f64::min, f64::MAX), end(f64::max, f64::MIN)));
            let view = w.add_view(&blob, Some(TARGET_ARRAY_BUFFER));
            let accessor = w.add_accessor(view, all.len(), FLOAT, "VEC3", ends);
            target.insert(name.into(), json!(accessor));
        }
        out.push(Value::Object(target));
    }
    json!(out)
}

/// The other shapes of a mesh, by point: what each shape adds to the point and to its normal.
#[derive(Debug, Clone, Default)]
pub struct Shapes {
    /// the shapes' numbers in the game
    pub numbers: Vec<usize>,
    pub normals: bool,
    pub points: HashMap<usize, Vec<[[f64; 3]; 2]>>,
}

/// The name of a shape in a glTF file.
pub fn shape_name(number: usize) -> String {
    format!("shape {number}")
}

/// How a model's own points move.
#[derive(Debug, Clone, Default)]
pub struct Moves {
    /// the bones of the body
    pub skin: SkinWeights,
    /// by mesh
    pub shapes: HashMap<usize, Shapes>,
}

/// Binary glTF 2.0 of a model: one primitive per draw with its textures
/// embedded as PNG. With `bones` the file carries the skeleton (see `rig`), and
/// the skin of `moves` goes to the body mesh; each bank in `banks` becomes a set
/// of animations. `tex_modes` gives each texture's composite kind, which becomes
/// the material's alphaMode.
pub fn to_glb(
    model: &Model,
    textures: &HashMap<usize, Vec<u8>>,
    bones: &[Bone],
    moves: &Moves,
    banks: &[RigBank],
    tex_modes: &HashMap<usize, String>,
) -> Vec<u8> {
    let mut w = Writer::new(textures, tex_modes);
    let skinned = if !bones.is_empty() && !moves.skin.is_empty() {
        skinned_mesh_index(model, bones)
    } else {
        None
    };
    let mut nodes: Vec<Value> = Vec::new();
    let mut meshes: Vec<Value> = Vec::new();
    let mut mesh_node_of: BTreeMap<usize, usize> = BTreeMap::new();
    let mut names: HashMap<&str, usize> = HashMap::new();
    for (mi, m) in model.meshes.iter().enumerate() {
        let prims = mesh_primitives(&mut w, m, mi, skinned, moves);
        if !prims.is_empty() {
            // two parts of a model can have the same name; an import tells them apart by it
            let same = names.entry(&m.name).or_insert(0);
            *same += 1;
            let name = match *same {
                1 => m.name.clone(),
                n => format!("{}_{n}", m.name),
            };
            let mut mesh = json!({"name": name, "primitives": prims});
            if let Some(s) = moves.shapes.get(&mi) {
                let names: Vec<String> = s.numbers.iter().map(|&n| shape_name(n)).collect();
                mesh["weights"] = json!(vec![0.0; names.len()]);
                mesh["extras"] = json!({"targetNames": names});
            }
            meshes.push(mesh);
            nodes.push(json!({"mesh": meshes.len() - 1, "name": name}));
            mesh_node_of.insert(mi, nodes.len() - 1);
        }
    }

    let mut scene_nodes: Vec<usize> = (0..nodes.len()).collect();
    let mut skins: Vec<Value> = Vec::new();
    let mut animations: Vec<Value> = Vec::new();
    if !bones.is_empty() {
        let (roots, s, a) = rig(
            &mut w,
            &mut nodes,
            bones,
            &mesh_node_of,
            skinned,
            banks,
            &model.meshes,
        );
        scene_nodes = roots;
        skins = s;
        animations = a;
    }
    // the buffer length is taken before the final padding, as c3.py does
    let buffer_len = w.bufs.len();
    let samplers = if w.samplers.is_empty() {
        vec![json!({"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497})]
    } else {
        std::mem::take(&mut w.samplers)
    };
    let mut doc = json!({
        "asset": {"version": "2.0", "generator": "zzzzdat"},
        "scene": 0,
        "scenes": [{"nodes": scene_nodes}],
        "nodes": nodes,
        "meshes": meshes,
        "materials": w.materials,
        "accessors": w.accessors,
        "bufferViews": w.views,
        "buffers": [{"byteLength": buffer_len}],
        "samplers": samplers,
    });
    if !skins.is_empty() {
        doc["skins"] = json!(skins);
    }
    if !animations.is_empty() {
        doc["animations"] = json!(animations);
    }
    if !w.images.is_empty() {
        doc["images"] = json!(w.images);
        doc["textures"] = json!(w.gtextures);
    }
    let mut js = serde_json::to_vec(&doc).unwrap_or_default();
    while !js.len().is_multiple_of(4) {
        js.push(b' ');
    }
    while !w.bufs.len().is_multiple_of(4) {
        w.bufs.push(0);
    }
    let total = 12 + 8 + js.len() + 8 + w.bufs.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(js.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&js);
    out.extend_from_slice(&(w.bufs.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&w.bufs);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::parse_bank;
    use crate::c3::{parse_actor, tests as c3_fixtures};

    fn glb_json(glb: &[u8]) -> Value {
        let n = u32::from_le_bytes(glb[12..16].try_into().expect("4 bytes")) as usize;
        serde_json::from_slice(&glb[20..20 + n]).expect("json chunk")
    }

    fn tri_draw(tex: Option<usize>, keys: [(usize, Option<usize>, Option<usize>); 3]) -> Draw {
        let k = |(p, n, t): (usize, Option<usize>, Option<usize>)| (Some(p), n, t, None);
        Draw::new(tex, vec![[k(keys[0]), k(keys[1]), k(keys[2])]])
    }

    #[test]
    fn py_repr_matches_python() {
        assert_eq!(py_repr(1.0), "1.0");
        // an exact tie in the 16th digit: Python rounds half to even
        assert_eq!(
            py_repr(f64::from_bits(0xc0533e6680000000)),
            "-76.97500610351562"
        );
        assert_eq!(py_repr(0.1), "0.1");
        assert_eq!(py_repr(-0.0), "-0.0");
        assert_eq!(py_repr(1e-5), "1e-05");
        assert_eq!(py_repr(0.0001), "0.0001");
        assert_eq!(py_repr(1.5e16), "1.5e+16");
        assert_eq!(py_repr(123456.5), "123456.5");
        assert_eq!(py_repr(f64::INFINITY), "inf");
    }

    #[test]
    fn obj_text_for_a_triangle() {
        let m = Model {
            meshes: vec![Mesh::new(
                "tri",
                vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                vec![],
                vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                vec![tri_draw(
                    None,
                    [(0, None, Some(0)), (1, None, Some(1)), (2, None, Some(2))],
                )],
            )],
        };
        let obj = to_obj(&m, None);
        assert_eq!(obj.matches("\nv ").count(), 3);
        assert!(obj.contains("f 1/1 3/3 2/2"), "{obj}");
        assert!(obj.contains("vt 0.0 1.0"), "{obj}");
        assert!(to_obj(&m, Some("m.mtl")).starts_with("mtllib m.mtl\n"));
    }

    #[test]
    fn glb_is_a_valid_container() {
        let m = Model {
            meshes: vec![Mesh::new(
                "tri",
                vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                vec![],
                vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                vec![tri_draw(
                    None,
                    [(0, None, Some(0)), (1, None, Some(1)), (2, None, Some(2))],
                )],
            )],
        };
        let glb = to_glb(
            &m,
            &HashMap::new(),
            &[],
            &Moves::default(),
            &[],
            &HashMap::new(),
        );
        assert_eq!(&glb[..4], b"glTF");
        assert_eq!(
            u32::from_le_bytes(glb[8..12].try_into().expect("4 bytes")) as usize,
            glb.len()
        );
        let text = String::from_utf8_lossy(&glb);
        assert!(text.contains("\"POSITION\"") && text.contains("\"TEXCOORD_0\""));
    }

    fn flat_mesh(heights: &[f64]) -> Mesh {
        let mut positions = Vec::new();
        let mut draws = Vec::new();
        for (tex, &y) in heights.iter().enumerate() {
            let b = positions.len();
            positions.extend([
                [0.0, y, 0.0],
                [10.0, y, 0.0],
                [10.0, y, 10.0],
                [0.0, y, 10.0],
            ]);
            let k = |i: usize| (Some(b + i), None, None, None);
            draws.push(Draw::new(
                Some(tex),
                vec![[k(0), k(1), k(2)], [k(0), k(2), k(3)]],
            ));
        }
        Mesh::new("m", positions, vec![], vec![], draws)
    }

    #[test]
    fn a_draw_stays_behind_what_it_lies_on() {
        // grass, an edge of grass on dirt that is drawn before and after it, and far away the
        // same edge again
        let mut m = flat_mesh(&[0.0, 0.0, 0.0, 50.0]);
        for (d, look) in m.draws.iter_mut().zip([1, 0, 1, 1]) {
            d.look = look;
        }
        assert_eq!(
            passes(&m, &[0, 1, 2, 0], &[true, false, true, true]),
            [0, 0, 1, 0]
        );
        // nothing to keep in order where nothing is laid over another or seen through
        assert_eq!(passes(&m, &[0; 4], &[false; 4]), [0, 0, 0, 0]);
    }

    #[test]
    fn glb_materials_carry_the_composite_mode() {
        let m = flat_mesh(&[0.0, 0.0]);
        let png = b"\x89PNG\r\n\x1a\n".to_vec(); // the writer only embeds the bytes
        let textures = HashMap::from([(0, png.clone()), (1, png)]);
        let modes = HashMap::from([(0, "opaque".to_string()), (1, "add".to_string())]);
        let glb = to_glb(
            &Model { meshes: vec![m] },
            &textures,
            &[],
            &Moves::default(),
            &[],
            &modes,
        );
        let doc = glb_json(&glb);
        let mats = doc["materials"].as_array().expect("materials");
        assert!(mats[0].get("extras").is_none());
        assert!(mats[0].get("alphaMode").is_none());
        assert_eq!(mats[1]["extras"], json!({"decal": 1, "blend": "add"}));
        assert_eq!(mats[1]["alphaMode"], json!("BLEND"));
        assert_eq!(doc["images"].as_array().map(Vec::len), Some(2)); // one per texture, not one per material
    }

    #[test]
    fn a_masked_draw_exports_both_textures_and_coordinates() {
        // the two triangles share their first corner, except for its place in the picture
        let k = |i: usize| (Some(i), None, Some(i), None);
        let mut draw = Draw::new(Some(2), vec![[k(0), k(1), k(2)], [k(0), k(2), k(1)]]);
        draw.picture = Some(Picture {
            texture: 1,
            wrap: 0x11,
            mask: Some(0),
            uvs: vec![[Some(0), Some(1), Some(2)], [Some(3), Some(2), Some(1)]],
        });
        let mut mesh = Mesh::new(
            "m",
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            vec![],
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            vec![draw],
        );
        mesh.uvs1 = vec![[0.0, 0.0], [2.0, 0.0], [0.0, 2.0], [4.0, -1.0]];
        let png = b"\x89PNG\r\n\x1a\n".to_vec();
        let textures = HashMap::from([(0, png.clone()), (1, png.clone()), (2, png)]);
        let modes = HashMap::from([(2, "alpha".to_string())]);
        let model = Model { meshes: vec![mesh] };
        let glb = to_glb(&model, &textures, &[], &Moves::default(), &[], &modes);
        let doc = glb_json(&glb);
        let prim = &doc["meshes"][0]["primitives"][0];
        let accessor =
            &doc["accessors"][prim["attributes"]["TEXCOORD_1"].as_u64().unwrap() as usize];
        assert_eq!(accessor["count"], json!(4));
        let view = &doc["bufferViews"][accessor["bufferView"].as_u64().unwrap() as usize];
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let start = 20 + json_len + 8 + view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let got: Vec<f32> = glb[start..start + 32]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        // corners 0, 2, 1 as an export turns the triangle around, then the first one again
        assert_eq!(got, [0.0, 0.0, 0.0, 2.0, 2.0, 0.0, 4.0, -1.0]);
        let mat = &doc["materials"][prim["material"].as_u64().unwrap() as usize];
        let layer = &mat["extras"]["maskedLayer"];
        let image = |t: &Value| doc["textures"][t.as_u64().unwrap() as usize]["source"].clone();
        let base = &mat["pbrMetallicRoughness"]["baseColorTexture"]["index"];
        let images = [image(&layer["mask"]), image(&layer["picture"]), image(base)];
        assert!(images[0] != images[1] && images[1] != images[2] && images[0] != images[2]);
    }

    #[test]
    fn an_overlay_exports_its_textures_and_coordinates() {
        let k = |i: usize| (Some(i), None, Some(i), None);
        let layer = |texture: usize, set: usize| Layer {
            texture,
            wrap: 0x11,
            grey: set == 1,
            set,
            uvs: vec![[Some(0), Some(1), Some(0)]],
        };
        let mut draw = Draw::new(Some(0), vec![[k(0), k(1), k(2)]]);
        draw.overlay = Some(Overlay {
            blend: TexBlend::Subtract,
            picture: layer(1, 2),
            mask: Some(layer(2, 1)),
        });
        let mut plain = draw.clone();
        plain.overlay.as_mut().unwrap().picture.texture = 9; // no such texture
        let mut mesh = Mesh::new(
            "m",
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            vec![],
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            vec![draw, plain],
        );
        mesh.uvs1 = vec![[0.0, 0.0], [2.0, 0.0]];
        mesh.uvs2 = vec![[0.0, 0.0], [0.0, 3.0]];
        let png = b"\x89PNG\r\n\x1a\n".to_vec();
        let textures = HashMap::from([(0, png.clone()), (1, png.clone()), (2, png)]);
        let model = Model { meshes: vec![mesh] };
        let glb = to_glb(
            &model,
            &textures,
            &[],
            &Moves::default(),
            &[],
            &HashMap::new(),
        );
        let doc = glb_json(&glb);
        let prims = &doc["meshes"][0]["primitives"];
        let mat = |p: &Value| doc["materials"][p["material"].as_u64().unwrap() as usize].clone();
        let over = &mat(&prims[0])["extras"]["overlay"];
        assert_eq!(over["blend"], json!("subtract"));
        assert_eq!(over["picture"]["texCoord"], json!(2));
        assert_eq!(over["mask"]["texCoord"], json!(1));
        assert_eq!(over["mask"]["alphaFromBrightness"], json!(true));
        assert_ne!(over["picture"]["texture"], over["mask"]["texture"]);
        for set in ["TEXCOORD_1", "TEXCOORD_2"] {
            assert!(prims[0]["attributes"].get(set).is_some());
            assert!(prims[1]["attributes"].get(set).is_none());
        }
        assert!(mat(&prims[1])["extras"].get("overlay").is_none());
    }

    #[test]
    fn rig_export_has_skin_and_animation() {
        let data = c3_fixtures::actor();
        let bones = parse_actor(&data, 0).expect("actor");
        let mesh = Mesh::new(
            "body",
            vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 2.0, 0.0]],
            vec![],
            vec![],
            vec![tri_draw(
                None,
                [(0, None, None), (1, None, None), (2, None, None)],
            )],
        );
        let mut weights = SkinWeights::new();
        weights.insert(0, vec![(0, 1.0)]);
        weights.insert(1, vec![(1, 1.0)]);
        weights.insert(2, vec![(2, 1.0)]);
        let moves = Moves {
            skin: weights,
            ..Moves::default()
        };
        let bank = parse_bank(&c3_fixtures::bank(), 0).expect("bank");
        let banks = [RigBank {
            label: "test".into(),
            bank: &bank,
            key: None,
        }];
        let glb = to_glb(
            &Model { meshes: vec![mesh] },
            &HashMap::new(),
            &bones,
            &moves,
            &banks,
            &HashMap::new(),
        );
        let doc = glb_json(&glb);
        let skins = doc["skins"].as_array().expect("skins");
        assert_eq!(skins.len(), 1);
        assert_eq!(skins[0]["joints"], json!([1, 2, 3]));
        assert_eq!(doc["nodes"][0]["skin"], json!(0));
        assert_eq!(doc["nodes"][4]["name"], json!("actor"));
        assert_eq!(doc["nodes"][2]["translation"], json!([0.0, 1.0, 0.0]));
        let a = &doc["animations"][0];
        assert_eq!(a["name"], json!("test / sequence 1"));
        let mut paths: Vec<(u64, String)> = a["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .map(|c| {
                (
                    c["target"]["node"].as_u64().unwrap_or(u64::MAX),
                    c["target"]["path"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                (1, "rotation".to_string()),
                (1, "translation".to_string()),
                (2, "rotation".to_string())
            ]
        );
        let input = a["samplers"][0]["input"].as_u64().unwrap_or(0) as usize;
        assert_eq!(
            doc["accessors"][input]["max"],
            json!([f64::from(seconds(10.0))])
        );
    }

    #[test]
    fn an_empty_mesh_writes_no_primitive() {
        let m = Model {
            meshes: vec![Mesh::new("e", vec![], vec![], vec![], vec![])],
        };
        let glb = to_glb(
            &m,
            &HashMap::new(),
            &[],
            &Moves::default(),
            &[],
            &HashMap::new(),
        );
        let doc = glb_json(&glb);
        assert_eq!(doc["meshes"], json!([]));
        assert_eq!(doc["scenes"][0]["nodes"], json!([]));
    }
}
