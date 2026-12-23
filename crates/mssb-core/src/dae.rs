//! Port of zzzzdat/dae.py: COLLADA 1.4.1 (.dae) export of C3 models.
//!
//! The same content `c3::to_glb` writes, in the interchange format the older
//! modelling pipelines read: geometry (positions, normals, UVs, vertex colours),
//! one material per texture and, when an actor is passed, the skeleton as
//! `<node type="JOINT">`, the body mesh as a `<skin>` controller, and each
//! animation sequence as an `<animation_clip>` over per-bone matrix channels.
//!
//! COLLADA indexes every semantic separately, so the C3 (position, normal, UV,
//! colour) index tuples go in as they are, without the vertex de-duplication
//! glTF needs. Textures are referenced by file name (`<init_from>`), so the
//! PNGs live beside the .dae; `Store.extract_models` writes them there.
//!
//! Matrices are serialised row-major, which is what COLLADA's column-vector
//! convention wants, and UVs are flipped (COLLADA's origin is bottom-left,
//! the GX arrays' is top-left).
//!
//! The joints go out rigid: see `scale_free` for why a bone's scale cannot ride
//! on the `<node type="JOINT">` it belongs to.
//!
//! Floats are written as Python's `format(v, ".9g")`, so the text matches the
//! Python output byte for byte.

use std::collections::{HashMap, HashSet};

use crate::anim::{bone_order, is_static, FRAME_RATE};
use crate::anim_curve::Mode;
use crate::c3::{invert, mul, skinned_mesh_index, Bone, Draw, Mat4, Mesh, Model};
use crate::gltf::RigBank;
use crate::skin::SkinWeights;

const FLIP: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, -1.0, 0.0, 0.0],
    [0.0, 0.0, -1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];
const IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];
const UNIT: [f64; 3] = [1.0, 1.0, 1.0];

/// Python's `format(v, ".9g")`, the text every float in the document takes.
pub fn fmt_g9(v: f64) -> String {
    if v.is_nan() {
        return "nan".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    const P: i32 = 9;
    // the exponent comes from the value rounded to P digits, as Python's %g does
    let sci = format!("{:.*e}", (P - 1) as usize, v);
    let Some((mant, exp)) = sci.split_once('e') else {
        return sci;
    };
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..P).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{}{:02}", trim_zeros(mant), sign, exp.abs())
    } else {
        let decimals = (P - 1 - exp) as usize;
        trim_zeros(&format!("{:.*}", decimals, v))
    }
}

/// `%g` drops the zeros after the point, and the point when nothing is left.
fn trim_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// Floats separated by single spaces, each as `fmt_g9`.
fn floats_text(vals: &[f64]) -> String {
    vals.iter()
        .map(|&v| fmt_g9(v))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whole numbers separated by single spaces.
fn ints_text<T: ToString>(vals: &[T]) -> String {
    vals.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

/// A matrix as 16 row-major floats.
fn mtx(m: &Mat4) -> String {
    floats_text(&m.iter().flatten().copied().collect::<Vec<_>>())
}

/// Python's `xml.sax.saxutils.escape` for element text.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Python's `xml.sax.saxutils.quoteattr`: a quoted attribute value.
fn quoteattr(s: &str) -> String {
    let e = escape(s)
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;");
    if e.contains('"') {
        if e.contains('\'') {
            format!("\"{}\"", e.replace('"', "&quot;"))
        } else {
            format!("'{e}'")
        }
    } else {
        format!("\"{e}\"")
    }
}

/// The joint transform of a bone with its scale removed: the rotation and the
/// translation, the translation already measured in the parent's scale.
fn compose(scale: [f64; 3], quat: [f64; 4], trans: [f64; 3]) -> Mat4 {
    let [x, y, z, w] = quat;
    let [sx, sy, sz] = scale;
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let mut m = [[0.0; 4]; 4];
    for (i, row) in r.iter().enumerate() {
        m[i] = [row[0] * sx, row[1] * sy, row[2] * sz, trans[i]];
    }
    m[3] = [0.0, 0.0, 0.0, 1.0];
    m
}

/// Joint transforms with the scale taken out of them.
///
/// A C3 bone carries a scale - Mario's head bone is 0.1426, and the head
/// geometry is authored about 7x oversized to match - but a Blender armature
/// bone is head/tail/roll and has nowhere to keep one, so an importer drops it
/// and the mesh inflates and flies off the skeleton. The scale therefore goes
/// where a bone does not have to hold it: accumulated down the chain into the
/// child translations, and onto a plain `<node>` wrapped around whatever
/// geometry hangs off the bone.
///
/// Fills the scale, local and world maps of `Rig`, keyed by bone offset, with
/// the matrices scale-free. `order` is the pre-order from `anim::bone_order`,
/// so a parent is always resolved before its children.
///
/// Exact while the scale is uniform, which is what the actors nearly always
/// use; a non-uniform scale with a rotation under it does not survive being
/// pushed down a chain, whoever does it.
fn scale_free<'a>(order: &[&'a Bone]) -> Rig<'a> {
    let mut rig = Rig {
        order: order.to_vec(),
        joint_of: HashMap::new(),
        sacc: HashMap::new(),
        local: HashMap::new(),
        world: HashMap::new(),
    };
    for b in order {
        let ps = if b.inherit && b.parent != 0 {
            rig.sacc.get(&b.parent).copied().unwrap_or(UNIT)
        } else {
            UNIT
        };
        rig.sacc.insert(
            b.offset,
            [ps[0] * b.scale[0], ps[1] * b.scale[1], ps[2] * b.scale[2]],
        );
        let local = compose(
            UNIT,
            b.quat,
            [ps[0] * b.trans[0], ps[1] * b.trans[1], ps[2] * b.trans[2]],
        );
        rig.local.insert(b.offset, local);
        let pw = if b.inherit && b.parent != 0 {
            rig.world.get(&b.parent).copied()
        } else {
            None
        };
        let world = match pw {
            Some(pw) => mul(&pw, &local),
            None => local,
        };
        rig.world.insert(b.offset, world);
    }
    rig
}

/// {bone offset: the accumulated scale its parent imposes}, which is what a
/// local translation - a rest one or an animated one - has to be measured in.
fn parent_scale(order: &[&Bone], sacc: &HashMap<u32, [f64; 3]>) -> HashMap<u32, [f64; 3]> {
    order
        .iter()
        .map(|b| {
            let ps = if b.inherit && b.parent != 0 {
                sacc.get(&b.parent).copied().unwrap_or(UNIT)
            } else {
                UNIT
            };
            (b.offset, ps)
        })
        .collect()
}

/// The material name for a texture slot: `tex<n>`, or `untextured`.
fn mat(tex: Option<usize>) -> String {
    match tex {
        Some(t) => format!("tex{t}"),
        None => "untextured".to_string(),
    }
}

/// A vertex index, or 0 when it is absent or past the end of its array.
fn clamp(i: Option<usize>, n: usize) -> usize {
    match i {
        Some(i) if i < n => i,
        _ => 0,
    }
}

/// Whether a texture slot has a PNG name to reference.
fn named(t: Option<usize>, texture_names: &HashMap<usize, String>) -> bool {
    t.is_some_and(|t| texture_names.contains_key(&t))
}

/// The skeleton of one export: bone order, joint ids and per-bone scale-free
/// transforms, keyed by bone offset.
struct Rig<'a> {
    order: Vec<&'a Bone>,
    joint_of: HashMap<u32, String>,
    sacc: HashMap<u32, [f64; 3]>,
    local: HashMap<u32, Mat4>,
    world: HashMap<u32, Mat4>,
}

impl Rig<'_> {
    fn joint(&self, off: u32) -> String {
        self.joint_of.get(&off).cloned().unwrap_or_default()
    }

    fn scale(&self, off: u32) -> [f64; 3] {
        self.sacc.get(&off).copied().unwrap_or(UNIT)
    }

    fn local(&self, off: u32) -> Mat4 {
        self.local.get(&off).copied().unwrap_or(IDENTITY)
    }

    fn world(&self, off: u32) -> Mat4 {
        self.world.get(&off).copied().unwrap_or(IDENTITY)
    }
}

/// Which bones have children and which meshes hang off them, for the tree
/// walk in the scene.
struct Tree<'a> {
    children: HashMap<u32, Vec<&'a Bone>>,
    hang: HashMap<u32, Vec<usize>>,
}

/// The XML under construction: one entry per line, joined with newlines.
#[derive(Default)]
struct Doc {
    out: Vec<String>,
}

impl Doc {
    fn add(&mut self, s: impl Into<String>) {
        self.out.push(s.into());
    }

    fn float_source<const N: usize>(&mut self, sid: &str, rows: &[[f64; N]], params: [&str; N]) {
        let flat: Vec<f64> = rows.iter().flat_map(|r| r.iter().copied()).collect();
        self.add(format!("<source id=\"{sid}\">"));
        self.add(format!(
            "<float_array id=\"{sid}-array\" count=\"{}\">{}</float_array>",
            flat.len(),
            floats_text(&flat)
        ));
        self.add(format!(
            "<technique_common><accessor source=\"#{sid}-array\" count=\"{}\" stride=\"{N}\">",
            rows.len()
        ));
        for p in params {
            self.add(format!("<param name=\"{p}\" type=\"float\"/>"));
        }
        self.add("</accessor></technique_common></source>");
    }

    fn matrix_source(&mut self, sid: &str, mats: &[Mat4]) {
        let body: Vec<String> = mats.iter().map(mtx).collect();
        self.add(format!(
            "<source id=\"{sid}\"><float_array id=\"{sid}-array\" count=\"{}\">{}</float_array>\
             <technique_common><accessor source=\"#{sid}-array\" count=\"{}\" stride=\"16\">\
             <param name=\"TRANSFORM\" type=\"float4x4\"/></accessor></technique_common></source>",
            mats.len() * 16,
            body.join(" "),
            mats.len()
        ));
    }

    fn name_source(&mut self, sid: &str, names: &[String], param: &str) {
        self.add(format!("<source id=\"{sid}\">"));
        self.add(format!(
            "<Name_array id=\"{sid}-array\" count=\"{}\">{}</Name_array>",
            names.len(),
            names.join(" ")
        ));
        self.add(format!(
            "<technique_common><accessor source=\"#{sid}-array\" count=\"{}\" stride=\"1\">\
             <param name=\"{param}\" type=\"name\"/></accessor></technique_common></source>",
            names.len()
        ));
    }
}

/// Which optional semantics a draw writes: normals, UVs, colours.
fn draw_uses(d: &Draw, m: &Mesh) -> (bool, bool, bool) {
    let verts = || d.tris.iter().flatten();
    let has_n = !m.normals.is_empty() && verts().any(|v| v.1.is_some());
    let has_t = !m.uvs.is_empty() && verts().any(|v| v.2.is_some());
    // a single colour for the whole mesh carries no information; skip it, as the glTF writer does
    let has_c = m.colors.len() > 1 && verts().any(|v| v.3.is_some());
    (has_n, has_t, has_c)
}

/// The model as a COLLADA document. `texture_names` maps texture index to
/// the PNG file name to reference; `bones`, `skin_weights` and `banks` are
/// what `c3::to_glb` takes.
pub fn to_dae(
    model: &Model,
    texture_names: &HashMap<usize, String>,
    bones: &[Bone],
    skin_weights: Option<&SkinWeights>,
    banks: &[RigBank],
) -> String {
    let mut d = Doc::default();
    let drawn: Vec<(usize, &Mesh)> = model
        .meshes
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.positions.is_empty() && m.draws.iter().any(|dr| !dr.tris.is_empty()))
        .collect();
    let mut used: Vec<usize> = drawn
        .iter()
        .flat_map(|(_, m)| m.draws.iter().filter_map(|dr| dr.texture))
        .collect();
    used.sort_unstable();
    used.dedup();
    let untextured = drawn
        .iter()
        .any(|(_, m)| m.draws.iter().any(|dr| dr.texture.is_none()));
    let mut slots: Vec<Option<usize>> = used.iter().map(|&t| Some(t)).collect();
    if untextured {
        slots.push(None);
    }

    d.add("<?xml version=\"1.0\" encoding=\"utf-8\"?>");
    d.add("<COLLADA xmlns=\"http://www.collada.org/2005/11/COLLADASchema\" version=\"1.4.1\">");
    d.add(
        "<asset><contributor><authoring_tool>zzzzdat</authoring_tool></contributor>\
         <unit meter=\"1\" name=\"meter\"/><up_axis>Y_UP</up_axis></asset>",
    );

    let named_images: Vec<(usize, &String)> = used
        .iter()
        .filter_map(|&t| texture_names.get(&t).map(|n| (t, n)))
        .collect();
    if !named_images.is_empty() {
        d.add("<library_images>");
        for (t, name) in named_images {
            d.add(format!(
                "<image id=\"img{t}\" name=\"tex{t}\"><init_from>{}</init_from></image>",
                escape(name)
            ));
        }
        d.add("</library_images>");
    }
    if slots.is_empty() {
        // an empty document still has to parse: the schema wants every library
        // it does carry to hold at least one element
        d.add("<library_visual_scenes><visual_scene id=\"scene\" name=\"scene\"/></library_visual_scenes>");
        d.add("<scene><instance_visual_scene url=\"#scene\"/></scene></COLLADA>");
        return finish(&d);
    }
    d.add("<library_effects>");
    for &t in &slots {
        let m = mat(t);
        d.add(format!("<effect id=\"fx{m}\"><profile_COMMON>"));
        if let Some(tt) = t.filter(|t| texture_names.contains_key(t)) {
            d.add(format!(
                "<newparam sid=\"surf{tt}\"><surface type=\"2D\"><init_from>img{tt}</init_from></surface></newparam>"
            ));
            d.add(format!(
                "<newparam sid=\"samp{tt}\"><sampler2D><source>surf{tt}</source></sampler2D></newparam>"
            ));
            d.add(format!(
                "<technique sid=\"common\"><lambert><diffuse><texture texture=\"samp{tt}\" texcoord=\"UVSET0\"/>\
                 </diffuse></lambert></technique>"
            ));
        } else {
            d.add(
                "<technique sid=\"common\"><lambert><diffuse><color>0.8 0.8 0.8 1</color></diffuse>\
                 </lambert></technique>",
            );
        }
        d.add("</profile_COMMON></effect>");
    }
    d.add("</library_effects>");
    d.add("<library_materials>");
    for &t in &slots {
        let m = mat(t);
        d.add(format!(
            "<material id=\"mat{m}\" name=\"{m}\"><instance_effect url=\"#fx{m}\"/></material>"
        ));
    }
    d.add("</library_materials>");

    d.add("<library_geometries>");
    for &(mi, m) in &drawn {
        geometry(&mut d, mi, m);
    }
    d.add("</library_geometries>");

    let mut skinned = None;
    let rig = if bones.is_empty() {
        Rig {
            order: Vec::new(),
            joint_of: HashMap::new(),
            sacc: HashMap::new(),
            local: HashMap::new(),
            world: HashMap::new(),
        }
    } else {
        let order = bone_order(bones);
        let joint_of: HashMap<u32, String> = order
            .iter()
            .enumerate()
            .map(|(i, b)| (b.offset, format!("j{i}")))
            .collect();
        let mut rig = scale_free(&order);
        rig.joint_of = joint_of;
        if skin_weights.is_some_and(|s| !s.is_empty()) {
            skinned = skinned_mesh_index(model, bones);
        }
        rig
    };
    if let (Some(si), Some(sw)) = (skinned, skin_weights) {
        if let Some(m) = model.meshes.get(si) {
            controller(&mut d, m, si, &rig, sw);
        }
    }

    let clips = if !bones.is_empty() && !banks.is_empty() {
        animations(&mut d, &rig, banks)
    } else {
        Vec::new()
    };
    scene(&mut d, model, &drawn, bones, &rig, skinned, texture_names);
    if !clips.is_empty() {
        d.add("<library_animation_clips>");
        for (cid, name, dur) in &clips {
            d.add(format!(
                "<animation_clip id=\"{cid}\" name={} start=\"0\" end=\"{}\">\
                 <instance_animation url=\"#{cid}-a\"/></animation_clip>",
                quoteattr(name),
                fmt_g9(*dur)
            ));
        }
        d.add("</library_animation_clips>");
    }
    d.add("<scene><instance_visual_scene url=\"#scene\"/></scene>");
    d.add("</COLLADA>");
    finish(&d)
}

fn finish(d: &Doc) -> String {
    let mut s = d.out.join("\n");
    s.push('\n');
    s
}

fn geometry(d: &mut Doc, mi: usize, m: &Mesh) {
    let g = format!("geo{mi}");
    d.add(format!(
        "<geometry id=\"{g}\" name={}><mesh>",
        quoteattr(&m.name)
    ));
    d.float_source(&format!("{g}-pos"), &m.positions, ["X", "Y", "Z"]);
    if !m.normals.is_empty() {
        d.float_source(&format!("{g}-nrm"), &m.normals, ["X", "Y", "Z"]);
    }
    if !m.uvs.is_empty() {
        let uvs: Vec<[f64; 2]> = m.uvs.iter().map(|&[u, v]| [u, 1.0 - v]).collect();
        d.float_source(&format!("{g}-uv"), &uvs, ["S", "T"]);
    }
    if m.colors.len() > 1 {
        d.float_source(&format!("{g}-col"), &m.colors, ["R", "G", "B", "A"]);
    }
    d.add(format!(
        "<vertices id=\"{g}-vtx\"><input semantic=\"POSITION\" source=\"#{g}-pos\"/></vertices>"
    ));
    for dr in &m.draws {
        if dr.tris.is_empty() {
            continue;
        }
        let (has_n, has_t, has_c) = draw_uses(dr, m);
        d.add(format!(
            "<triangles count=\"{}\" material=\"{}\">",
            dr.tris.len(),
            mat(dr.texture)
        ));
        let mut off = 0;
        d.add(format!(
            "<input semantic=\"VERTEX\" source=\"#{g}-vtx\" offset=\"{off}\"/>"
        ));
        if has_n {
            off += 1;
            d.add(format!(
                "<input semantic=\"NORMAL\" source=\"#{g}-nrm\" offset=\"{off}\"/>"
            ));
        }
        if has_t {
            off += 1;
            d.add(format!(
                "<input semantic=\"TEXCOORD\" source=\"#{g}-uv\" offset=\"{off}\" set=\"0\"/>"
            ));
        }
        if has_c {
            off += 1;
            d.add(format!(
                "<input semantic=\"COLOR\" source=\"#{g}-col\" offset=\"{off}\" set=\"0\"/>"
            ));
        }
        let mut p: Vec<String> = Vec::new();
        for tri in dr.outward() {
            for v in tri {
                p.push(clamp(v.0, m.positions.len()).to_string());
                if has_n {
                    p.push(clamp(v.1, m.normals.len()).to_string());
                }
                if has_t {
                    p.push(clamp(v.2, m.uvs.len()).to_string());
                }
                if has_c {
                    p.push(clamp(v.3, m.colors.len()).to_string());
                }
            }
        }
        d.add(format!("<p>{}</p></triangles>", p.join(" ")));
    }
    d.add("</mesh></geometry>");
}

/// A <skin> over the body mesh's position array: skin weights are keyed by
/// position index, which is exactly what COLLADA's <vertex_weights> wants.
fn controller(d: &mut Doc, m: &Mesh, mi: usize, rig: &Rig, sw: &SkinWeights) {
    d.add(format!(
        "<library_controllers><controller id=\"ctrl{mi}\" name=\"skin\"><skin source=\"#geo{mi}\">"
    ));
    d.add(format!(
        "<bind_shape_matrix>{}</bind_shape_matrix>",
        mtx(&IDENTITY)
    ));
    let joints: Vec<String> = rig.order.iter().map(|b| rig.joint(b.offset)).collect();
    d.name_source(&format!("ctrl{mi}-joints"), &joints, "JOINT");
    // the bind pose has to be the skeleton as written, not as the game holds it:
    // scale-free joints want scale-free inverse binds or the mesh comes apart
    let binds: Vec<Mat4> = rig
        .order
        .iter()
        .map(|b| invert(&rig.world(b.offset)))
        .collect();
    d.matrix_source(&format!("ctrl{mi}-bind"), &binds);

    let mut weights: Vec<f64> = Vec::new();
    let mut windex: HashMap<u64, usize> = HashMap::new();
    let mut vcount: Vec<usize> = Vec::new();
    let mut v: Vec<usize> = Vec::new();
    for i in 0..m.positions.len() {
        let base: Vec<(u16, f64)> = sw
            .get(&i)
            .filter(|l| !l.is_empty())
            .cloned()
            .unwrap_or_else(|| vec![(0, 1.0)]);
        let mut ws: Vec<(u16, f64)> = base
            .into_iter()
            .take(4)
            .filter(|&(b, _)| usize::from(b) < rig.order.len())
            .collect();
        if ws.is_empty() {
            ws.push((0, 1.0));
        }
        vcount.push(ws.len());
        for (b, w) in ws {
            // weights are shared by value, as the Python dict keys them; a NaN
            // never matches an earlier one, and -0.0 is the same key as 0.0
            let key = if w == 0.0 { 0 } else { w.to_bits() };
            let found = if w.is_nan() {
                None
            } else {
                windex.get(&key).copied()
            };
            let k = match found {
                Some(k) => k,
                None => {
                    let k = weights.len();
                    weights.push(w);
                    if !w.is_nan() {
                        windex.insert(key, k);
                    }
                    k
                }
            };
            v.push(usize::from(b));
            v.push(k);
        }
    }
    let weight_rows: Vec<[f64; 1]> = weights.iter().map(|&w| [w]).collect();
    d.float_source(&format!("ctrl{mi}-weights"), &weight_rows, ["WEIGHT"]);
    d.add(format!(
        "<joints><input semantic=\"JOINT\" source=\"#ctrl{mi}-joints\"/>\
         <input semantic=\"INV_BIND_MATRIX\" source=\"#ctrl{mi}-bind\"/></joints>"
    ));
    d.add(format!(
        "<vertex_weights count=\"{}\"><input semantic=\"JOINT\" source=\"#ctrl{mi}-joints\" offset=\"0\"/>\
         <input semantic=\"WEIGHT\" source=\"#ctrl{mi}-weights\" offset=\"1\"/>\
         <vcount>{}</vcount><v>{}</v></vertex_weights>",
        vcount.len(),
        ints_text(&vcount),
        ints_text(&v)
    ));
    d.add("</skin></controller></library_controllers>");
}

/// The <bind_material> of a mesh: one instance per texture slot it draws.
fn bind_material(m: &Mesh, texture_names: &HashMap<usize, String>) -> String {
    let mut slots: Vec<Option<usize>> = m
        .draws
        .iter()
        .filter(|dr| !dr.tris.is_empty())
        .map(|dr| dr.texture)
        .collect();
    // None sorts last, the textures in index order
    slots.sort_by_key(|t| (t.is_none(), *t));
    slots.dedup();
    if slots.is_empty() {
        return String::new();
    }
    let mut out = String::from("<bind_material><technique_common>");
    for t in slots {
        let mt = mat(t);
        out.push_str(&format!(
            "<instance_material symbol=\"{mt}\" target=\"#mat{mt}\">"
        ));
        if named(t, texture_names) {
            out.push_str(
                "<bind_vertex_input semantic=\"UVSET0\" input_semantic=\"TEXCOORD\" input_set=\"0\"/>",
            );
        }
        out.push_str("</instance_material>");
    }
    out.push_str("</technique_common></bind_material>");
    out
}

/// A plain NODE around one mesh. `scale` is the accumulated scale of the
/// bone it hangs off, which the joint itself cannot carry (see `scale_free`);
/// an ordinary node can, so it goes here.
fn geo_node(
    m: &Mesh,
    mi: usize,
    texture_names: &HashMap<usize, String>,
    scale: Option<[f64; 3]>,
) -> String {
    let mtx_el = match scale {
        Some(s) if s.iter().any(|v| (v - 1.0).abs() > 1e-6) => format!(
            "<matrix sid=\"transform\">{}</matrix>",
            mtx(&compose(s, [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0]))
        ),
        _ => String::new(),
    };
    format!(
        "<node id=\"node{mi}\" name={} type=\"NODE\">{mtx_el}<instance_geometry url=\"#geo{mi}\">{}</instance_geometry></node>",
        quoteattr(&m.name),
        bind_material(m, texture_names)
    )
}

/// The <visual_scene>: the meshes, nested under their bones when there is a
/// skeleton. Without one, each mesh is a loose node.
fn scene(
    d: &mut Doc,
    model: &Model,
    drawn: &[(usize, &Mesh)],
    bones: &[Bone],
    rig: &Rig,
    skinned: Option<usize>,
    texture_names: &HashMap<usize, String>,
) {
    d.add("<library_visual_scenes><visual_scene id=\"scene\" name=\"scene\">");
    if bones.is_empty() {
        for &(mi, m) in drawn {
            d.add(geo_node(m, mi, texture_names, None));
        }
        d.add("</visual_scene></library_visual_scenes>");
        return;
    }
    // actor space stands the character along -Y; the root turns it upright, as the glTF writer does
    d.add("<node id=\"actor\" name=\"actor\" type=\"NODE\">");
    d.add(format!("<matrix sid=\"transform\">{}</matrix>", mtx(&FLIP)));
    let by_id: HashMap<u16, &Bone> = bones.iter().map(|b| (b.id, b)).collect();
    let mut tree = Tree {
        children: rig
            .order
            .iter()
            .map(|b| (b.offset, Vec::<&Bone>::new()))
            .collect(),
        hang: HashMap::new(),
    };
    let mut roots: Vec<&Bone> = Vec::new();
    for &b in &rig.order {
        match tree.children.get_mut(&b.parent) {
            Some(list) if b.inherit => list.push(b),
            _ => roots.push(b),
        }
    }
    let mut loose: Vec<usize> = Vec::new();
    for &(mi, _) in drawn {
        if Some(mi) == skinned {
            continue;
        }
        let Some(m) = model.meshes.get(mi) else {
            continue;
        };
        let owner: Option<&Bone> = match m.attach {
            Some(a) => by_id.get(&a).copied(),
            None => rig
                .order
                .iter()
                .copied()
                .find(|b| b.geo.is_some_and(|g| usize::from(g) == mi)),
        };
        match owner {
            Some(o) if tree.children.contains_key(&o.offset) => {
                tree.hang.entry(o.offset).or_default().push(mi);
            }
            _ => loose.push(mi),
        }
    }

    let mut emitted: HashSet<u32> = HashSet::new();
    for &b in &roots {
        emit_bone(d, b, rig, &tree, model, texture_names, &mut emitted);
    }
    for mi in loose {
        if let Some(m) = model.meshes.get(mi) {
            d.add(geo_node(m, mi, texture_names, None));
        }
    }
    d.add("</node>");
    if let Some((si, m)) = skinned.and_then(|si| model.meshes.get(si).map(|m| (si, m))) {
        // the skin is already in actor space and the joints carry the flip, so
        // the controller's own node stays at identity
        let skeleton: String = roots
            .iter()
            .map(|b| format!("<skeleton>#{}</skeleton>", rig.joint(b.offset)))
            .collect();
        d.add(format!(
            "<node id=\"node{si}\" name={} type=\"NODE\"><instance_controller url=\"#ctrl{si}\">{skeleton}{}</instance_controller></node>",
            quoteattr(&m.name),
            bind_material(m, texture_names)
        ));
    }
    d.add("</visual_scene></library_visual_scenes>");
}

/// One JOINT node, its child joints, then the geometry hung from it.
fn emit_bone(
    d: &mut Doc,
    b: &Bone,
    rig: &Rig,
    tree: &Tree,
    model: &Model,
    texture_names: &HashMap<usize, String>,
    emitted: &mut HashSet<u32>,
) {
    // a bone reached twice can only come from a file whose bones loop back on
    // themselves; Python recursed until it failed, here each bone is written once
    if !emitted.insert(b.offset) {
        return;
    }
    let jid = rig.joint(b.offset);
    d.add(format!(
        "<node id=\"{jid}\" sid=\"{jid}\" name=\"bone{}\" type=\"JOINT\">",
        b.id
    ));
    d.add(format!(
        "<matrix sid=\"transform\">{}</matrix>",
        mtx(&rig.local(b.offset))
    ));
    if let Some(kids) = tree.children.get(&b.offset) {
        for &c in kids {
            emit_bone(d, c, rig, tree, model, texture_names, emitted);
        }
    }
    if let Some(list) = tree.hang.get(&b.offset) {
        for &mi in list {
            if let Some(m) = model.meshes.get(mi) {
                d.add(geo_node(m, mi, texture_names, Some(rig.scale(b.offset))));
            }
        }
    }
    d.add("</node>");
}

/// One <animation> per sequence holding a matrix channel per animated bone;
/// each becomes an <animation_clip> so the sequences stay apart.
/// Returns (clip id, name, duration in seconds) per clip written.
fn animations(d: &mut Doc, rig: &Rig, banks: &[RigBank]) -> Vec<(String, String, f64)> {
    let by_id: HashMap<u16, &Bone> = rig.order.iter().map(|b| (b.id, *b)).collect();
    // a key's translation is a local one, so it is measured in the parent's
    // accumulated scale exactly as the rest translation is
    let pscale = parent_scale(&rig.order, &rig.sacc);
    let mut clips: Vec<(String, String, f64)> = Vec::new();
    d.add("<library_animations>");
    for rb in banks {
        for seq in &rb.bank.sequences {
            if is_static(seq) {
                continue; // a placeholder that holds the rest pose: nothing to play
            }
            let cid = format!("clip{}", clips.len());
            let mut body = Doc::default();
            for tr in &seq.tracks {
                let Some(b) = by_id.get(&tr.bone).copied() else {
                    continue;
                };
                let keys = tr.baked();
                if keys.is_empty() {
                    continue;
                }
                let sid = format!("{cid}-{}", rig.joint(b.offset));
                body.add(format!("<animation id=\"{sid}\">"));
                let times: Vec<[f64; 1]> = keys.iter().map(|k| [k.time / FRAME_RATE]).collect();
                body.float_source(&format!("{sid}-in"), &times, ["TIME"]);
                let ps = pscale.get(&b.offset).copied().unwrap_or(UNIT);
                let outs: Vec<Mat4> = keys
                    .iter()
                    .map(|k| {
                        let q = k.quat.unwrap_or(b.quat);
                        let t = k.trans.unwrap_or(b.trans);
                        compose(UNIT, q, [ps[0] * t[0], ps[1] * t[1], ps[2] * t[2]])
                    })
                    .collect();
                body.matrix_source(&format!("{sid}-out"), &outs);
                let held = (keys[0].quat.is_none() || tr.quat_mode == Mode::Hold)
                    && (keys[0].trans.is_none() || tr.trans_mode == Mode::Hold);
                let interp = vec![if held { "STEP" } else { "LINEAR" }.to_string(); keys.len()];
                body.name_source(&format!("{sid}-interp"), &interp, "INTERPOLATION");
                body.add(format!(
                    "<sampler id=\"{sid}-samp\"><input semantic=\"INPUT\" source=\"#{sid}-in\"/>\
                     <input semantic=\"OUTPUT\" source=\"#{sid}-out\"/>\
                     <input semantic=\"INTERPOLATION\" source=\"#{sid}-interp\"/></sampler>"
                ));
                body.add(format!(
                    "<channel source=\"#{sid}-samp\" target=\"{}/transform\"/>",
                    rig.joint(b.offset)
                ));
                body.add("</animation>");
            }
            if body.out.is_empty() {
                continue;
            }
            let name = if rb.label.is_empty() {
                seq.name.clone()
            } else {
                format!("{} / {}", rb.label, seq.name)
            };
            d.add(format!(
                "<animation id=\"{cid}-a\" name={}>",
                quoteattr(&name)
            ));
            d.out.append(&mut body.out);
            d.add("</animation>");
            clips.push((cid, name, seq.duration() / FRAME_RATE));
        }
    }
    d.add("</library_animations>");
    clips
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{py_sum, Bank, Key as AnimKey, Sequence, Track};
    use crate::c3::{compute_world, Draw, Key};

    fn tri_mesh() -> Mesh {
        let mut m = Mesh::new(
            "tri",
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![[0.0, 0.0, 1.0]; 3],
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 0.25]],
            vec![Draw::new(
                Some(0),
                vec![[
                    (Some(0), Some(0), Some(0), Some(0)),
                    (Some(1), Some(1), Some(1), Some(1)),
                    (Some(2), Some(2), Some(2), Some(2)),
                ]],
            )],
        );
        m.colors = vec![
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
        ];
        m
    }

    fn plain_key(v: usize) -> Key {
        (Some(v), None, None, None)
    }

    fn single_tri(a: usize, b: usize, c: usize) -> Draw {
        Draw::new(None, vec![[plain_key(a), plain_key(b), plain_key(c)]])
    }

    fn bone(
        offset: u32,
        id: u16,
        parent: u32,
        geo: Option<u16>,
        scale: [f64; 3],
        quat: [f64; 4],
        trans: [f64; 3],
    ) -> Bone {
        Bone {
            offset,
            id,
            parent,
            geo,
            inherit: true,
            scale,
            quat,
            trans,
            world: None,
            children: 0,
            shadows: false,
            next: 0,
        }
    }

    fn rig_bones() -> Vec<Bone> {
        let s = 0.5f64.sqrt();
        let mut bones = vec![
            bone(0x20, 0, 0, None, [1.0; 3], [s, 0.0, 0.0, s], [0.0; 3]),
            bone(
                0x3C,
                1,
                0x20,
                Some(1),
                [1.0; 3],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
            ),
        ];
        compute_world(&mut bones);
        bones
    }

    fn scaled_rig() -> Vec<Bone> {
        let mut bones = vec![
            bone(0x20, 0, 0, None, [1.0; 3], [0.0, 0.0, 0.0, 1.0], [0.0; 3]),
            bone(
                0x3C,
                1,
                0x20,
                Some(1),
                [0.25; 3],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 4.0, 0.0],
            ),
            bone(
                0x58,
                2,
                0x3C,
                None,
                [1.0; 3],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 8.0, 0.0],
            ),
        ];
        compute_world(&mut bones);
        bones
    }

    fn seq(name: &str, tracks: Vec<Track>) -> Sequence {
        Sequence {
            name: name.to_string(),
            tracks,
        }
    }

    fn track(bone: u16, keys: Vec<AnimKey>, duration: f64) -> Track {
        Track {
            bone,
            keys,
            duration,
            ..Track::default()
        }
    }

    fn akey(time: f64, quat: Option<[f64; 4]>, trans: Option<[f64; 3]>) -> AnimKey {
        AnimKey {
            time,
            quat,
            trans,
            scale: None,
        }
    }

    fn rig_banks<'a>(label: &str, bank: &'a Bank) -> Vec<RigBank<'a>> {
        vec![RigBank {
            label: label.to_string(),
            bank,
            key: None,
        }]
    }

    fn names(pairs: &[(usize, &str)]) -> HashMap<usize, String> {
        pairs.iter().map(|&(i, n)| (i, n.to_string())).collect()
    }

    fn skin(pairs: Vec<(usize, Vec<(u16, f64)>)>) -> SkinWeights {
        pairs.into_iter().collect()
    }

    /// The numbers of the float array with this source id.
    fn floats_of(xml: &str, sid: &str) -> Vec<f64> {
        let open = format!("<float_array id=\"{sid}-array\"");
        let start = xml
            .find(&open)
            .unwrap_or_else(|| panic!("no float array {sid}"));
        let body = &xml[start..];
        let body_start = body.find('>').expect("tag end") + 1;
        let body = &body[body_start..];
        let end = body.find("</float_array>").expect("array end");
        body[..end]
            .split_whitespace()
            .map(|s| s.parse::<f64>().expect("float"))
            .collect()
    }

    /// The attribute `attr` of every `<tag ...>` element, in document order.
    fn tag_attrs(xml: &str, tag: &str, attr: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = xml;
        let open = format!("<{tag} ");
        while let Some(at) = rest.find(&open) {
            let tail = &rest[at..];
            let end = tail.find('>').unwrap_or(tail.len());
            if let Some(v) = attr_of(&tail[..end], attr) {
                out.push(v);
            }
            rest = &tail[end..];
        }
        out
    }

    fn attr_of(tag: &str, attr: &str) -> Option<String> {
        let key = format!(" {attr}=\"");
        let at = tag.find(&key)?;
        let tail = &tag[at + key.len()..];
        Some(tail[..tail.find('"')?].to_string())
    }

    /// The ids of the `<node>` elements open at the position of `needle`,
    /// outermost first.
    fn enclosing_nodes(xml: &str, needle: &str) -> Vec<String> {
        let pos = xml.find(needle).expect("needle in document");
        let mut stack: Vec<String> = Vec::new();
        let mut rest = &xml[..pos];
        loop {
            let open = rest.find("<node ");
            let close = rest.find("</node>");
            match (open, close) {
                (None, None) => break,
                (Some(o), c) if c.is_none_or(|c| o < c) => {
                    let tail = &rest[o..];
                    let end = tail.find('>').unwrap_or(tail.len());
                    stack.push(attr_of(&tail[..end], "id").unwrap_or_default());
                    rest = &tail[end..];
                }
                (_, Some(c)) => {
                    stack.pop();
                    rest = &rest[c + "</node>".len()..];
                }
                _ => break,
            }
        }
        stack
    }

    /// The matrix of the node whose opening tag contains `needle`.
    fn node_matrix(xml: &str, needle: &str) -> Vec<f64> {
        let at = xml.find(needle).expect("node in document");
        let tail = &xml[at..];
        let m = tail.find("<matrix sid=\"transform\">").expect("matrix");
        let body = &tail[m + "<matrix sid=\"transform\">".len()..];
        let end = body.find("</matrix>").expect("matrix end");
        body[..end]
            .split_whitespace()
            .map(|s| s.parse::<f64>().expect("float"))
            .collect()
    }

    /// The matrix of the `<node id="node…">` that holds `instance_geometry url`.
    fn geo_node_matrix(xml: &str, url: &str) -> Vec<f64> {
        let pos = xml.find(url).expect("geometry in document");
        let open = xml[..pos].rfind("<node id=\"node").expect("geometry node");
        node_matrix(&xml[open..], "<node id=\"node")
    }

    fn joint_ids(xml: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = xml;
        while let Some(at) = rest.find("<node ") {
            let tail = &rest[at..];
            let end = tail.find('>').unwrap_or(tail.len());
            let tag = &tail[..end];
            if tag.contains("type=\"JOINT\"") {
                out.push(attr_of(tag, "id").unwrap_or_default());
            }
            rest = &tail[end..];
        }
        out
    }

    fn col(m: &[f64], c: usize) -> Vec<f64> {
        m.iter().skip(c).step_by(4).copied().collect()
    }

    fn scale_of(m: &[f64]) -> [f64; 3] {
        std::array::from_fn(|c| py_sum((0..3).map(|r| m[r * 4 + c] * m[r * 4 + c])).sqrt())
    }

    #[test]
    fn plain_model() {
        let model = Model {
            meshes: vec![tri_mesh()],
        };
        let x = to_dae(&model, &names(&[(0, "tri_tex0.png")]), &[], None, &[]);
        assert!(x.contains("version=\"1.4.1\""));
        assert_eq!(x.matches("<image ").count(), 1, "one image");
        assert!(x.contains(
            "<image id=\"img0\" name=\"tex0\"><init_from>tri_tex0.png</init_from></image>"
        ));
        assert_eq!(x.matches("<material id=\"mattex0\"").count(), 1);
        assert_eq!(
            floats_of(&x, "geo0-pos"),
            vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        );
        // COLLADA's texture origin is the bottom-left one, so V is flipped
        assert_eq!(
            floats_of(&x, "geo0-uv"),
            vec![0.0, 1.0, 1.0, 1.0, 0.0, 0.75]
        );
        assert_eq!(floats_of(&x, "geo0-col").len(), 12);
        assert!(x.contains("<triangles count=\"1\" material=\"tex0\">"));
        // VERTEX, NORMAL, TEXCOORD and COLOR, so four indices per vertex
        let tris = &x[x.find("<triangles").expect("triangles")..];
        assert_eq!(
            tag_attrs(tris, "input", "semantic"),
            ["VERTEX", "NORMAL", "TEXCOORD", "COLOR"]
        );
        assert!(x.contains("<p>0 0 0 0 2 2 2 2 1 1 1 1</p>"));
        assert!(x.contains("<instance_geometry url=\"#geo0\">"));
    }

    #[test]
    fn missing_indices_are_clamped_not_dropped() {
        // A draw whose vertices carry no normal or UV still writes three indices
        // per triangle, and an out-of-range index falls back to 0.
        let m = Mesh::new(
            "m",
            vec![[0.0; 3]; 3],
            vec![],
            vec![],
            vec![Draw::new(
                None,
                vec![[
                    (Some(0), None, None, None),
                    (Some(9), None, None, None),
                    (Some(2), None, None, None),
                ]],
            )],
        );
        let x = to_dae(&Model { meshes: vec![m] }, &HashMap::new(), &[], None, &[]);
        assert!(x.contains("<p>0 2 0</p>"));
        let tris = &x[x.find("<triangles").expect("triangles")..];
        assert_eq!(tag_attrs(tris, "input", "semantic"), ["VERTEX"]);
        assert_eq!(x.matches("<material id=\"matuntextured\"").count(), 1);
    }

    #[test]
    fn skeleton_skin_and_clips() {
        let bones = rig_bones();
        let hand = Mesh::new(
            "hand",
            vec![[0.0; 3]; 3],
            vec![],
            vec![],
            vec![single_tri(0, 1, 2)],
        );
        let model = Model {
            meshes: vec![tri_mesh(), hand],
        };
        let seq1 = seq(
            "wave",
            vec![track(
                1,
                vec![
                    akey(0.0, Some([0.0, 0.0, 0.0, 1.0]), Some([0.0, 0.0, 0.0])),
                    akey(30.0, Some([0.0, 0.0, 0.0, 1.0]), Some([0.0, 2.0, 0.0])),
                ],
                30.0,
            )],
        );
        let bank = Bank {
            sequences: vec![seq1],
            skipped: 0,
        };
        let sw = skin(vec![
            (0, vec![(0, 1.0)]),
            (1, vec![(1, 1.0)]),
            (2, vec![(0, 0.5), (1, 0.5)]),
        ]);
        let x = to_dae(
            &model,
            &names(&[(0, "t.png")]),
            &bones,
            Some(&sw),
            &rig_banks("bank13", &bank),
        );
        assert_eq!(joint_ids(&x), ["j0", "j1"]);
        // the bone tree is nested, and the mesh the actor points at hangs from its bone
        assert_eq!(
            enclosing_nodes(&x, " id=\"j1\"").last().map(String::as_str),
            Some("j0")
        );
        let geo_chain = enclosing_nodes(&x, "url=\"#geo1\"");
        assert_eq!(geo_chain[geo_chain.len() - 2], "j1");
        // the skinned mesh instances the controller instead, at identity, naming the root joint
        assert!(x.contains("<instance_controller url=\"#ctrl0\">"));
        assert_eq!(x.matches("<skeleton>#j0</skeleton>").count(), 1);
        assert!(x.contains("<vertex_weights count=\"3\">"));
        assert!(x.contains("<vcount>1 1 2</vcount>"));
        assert_eq!(
            floats_of(&x, "ctrl0-bind").len(),
            32,
            "one inverse bind per joint"
        );
        // one clip per sequence, with a matrix channel on the animated bone only
        assert_eq!(x.matches("<animation_clip ").count(), 1);
        assert!(x.contains("name=\"bank13 / wave\""));
        assert!(x.contains("<instance_animation url=\"#clip0-a\"/>"));
        assert_eq!(tag_attrs(&x, "channel", "target"), ["j1/transform"]);
        assert_eq!(
            floats_of(&x, "clip0-j1-out").len(),
            32,
            "two keys as 4x4 matrices"
        );
        assert_eq!(
            floats_of(&x, "clip0-j1-in"),
            vec![0.0, 1.0],
            "the keys at frames 0 and 30"
        );
    }

    #[test]
    fn animation_matrix_carries_the_key_translation() {
        let bones = rig_bones();
        let s = seq(
            "s",
            vec![track(
                1,
                vec![
                    akey(0.0, None, Some([3.0, 4.0, 5.0])),
                    akey(30.0, None, Some([3.0, 9.0, 5.0])),
                ],
                30.0,
            )],
        );
        let bank = Bank {
            sequences: vec![s],
            skipped: 0,
        };
        let x = to_dae(
            &Model {
                meshes: vec![tri_mesh()],
            },
            &HashMap::new(),
            &bones,
            None,
            &rig_banks("", &bank),
        );
        let m = floats_of(&x, "clip0-j1-out");
        assert_eq!(m.len(), 32, "one 4x4 per key");
        // row-major, so each key's translation is the last column
        assert_eq!(col(&m[..16], 3), vec![3.0, 4.0, 5.0, 1.0]);
        assert_eq!(col(&m[16..], 3), vec![3.0, 9.0, 5.0, 1.0]);
    }

    #[test]
    fn sequences_that_never_move_are_left_out() {
        // A third of the game's sequences hold the rest pose for their whole
        // length; offering them as something to play is just noise.
        let bones = rig_bones();
        let still = seq(
            "placeholder",
            vec![track(
                1,
                [0.0, 20.0, 40.0]
                    .iter()
                    .map(|&t| akey(t, Some([0.0, 0.0, 0.0, 1.0]), Some([0.0, 1.0, 0.0])))
                    .collect(),
                40.0,
            )],
        );
        let moves = seq(
            "wave",
            vec![track(
                1,
                vec![
                    akey(0.0, Some([0.0, 0.0, 0.0, 1.0]), Some([0.0, 1.0, 0.0])),
                    akey(30.0, Some([0.0, 0.0, 0.0, 1.0]), Some([0.0, 2.0, 0.0])),
                ],
                30.0,
            )],
        );
        let bank = Bank {
            sequences: vec![still, moves],
            skipped: 0,
        };
        let x = to_dae(
            &Model {
                meshes: vec![tri_mesh()],
            },
            &HashMap::new(),
            &bones,
            None,
            &rig_banks("", &bank),
        );
        assert_eq!(x.matches("<animation_clip ").count(), 1);
        assert!(x.contains("name=\"wave\""));
        assert!(!x.contains("placeholder"));
    }

    #[test]
    fn empty_model_still_parses() {
        // No drawable mesh: the libraries the schema wants non-empty are left out.
        let x = to_dae(
            &Model {
                meshes: vec![Mesh::new("m", vec![], vec![], vec![], vec![])],
            },
            &HashMap::new(),
            &[],
            None,
            &[],
        );
        assert!(!x.contains("<library_effects>"));
        assert!(x.contains("<visual_scene id=\"scene\""));
    }

    fn scaled_head_mesh() -> Mesh {
        Mesh::new(
            "head",
            vec![[0.0; 3]; 3],
            vec![],
            vec![],
            vec![single_tri(0, 1, 2)],
        )
    }

    #[test]
    fn joints_carry_no_scale() {
        // A Blender armature bone cannot hold a scale, so one that rides on a
        // JOINT is dropped by an importer. The scale goes on the geometry's own
        // node instead, and is accumulated into the child translations.
        let model = Model {
            meshes: vec![tri_mesh(), scaled_head_mesh()],
        };
        let x = to_dae(&model, &HashMap::new(), &scaled_rig(), None, &[]);
        let ids = joint_ids(&x);
        assert_eq!(ids, ["j0", "j1", "j2"]);
        for jid in &ids {
            let m = node_matrix(&x, &format!(" id=\"{jid}\" "));
            assert_eq!(scale_of(&m), [1.0, 1.0, 1.0], "{jid} still carries a scale");
        }
        // the mesh hangs off the scaled bone, so its own node takes the scale over
        assert_eq!(
            scale_of(&geo_node_matrix(&x, "url=\"#geo1\"")),
            [0.25, 0.25, 0.25]
        );
        // j2's translation is measured in its parent's accumulated scale: 8 * 0.25 = 2
        assert_eq!(
            col(&node_matrix(&x, " id=\"j2\" "), 3),
            vec![0.0, 2.0, 0.0, 1.0]
        );
        assert_eq!(
            col(&node_matrix(&x, " id=\"j1\" "), 3),
            vec![0.0, 4.0, 0.0, 1.0]
        );
    }

    #[test]
    fn animated_translation_is_scaled_like_the_rest_pose() {
        let bones = scaled_rig();
        let s = seq(
            "s",
            vec![track(
                2,
                vec![
                    akey(0.0, None, Some([0.0, 8.0, 0.0])),
                    akey(30.0, None, Some([0.0, 16.0, 0.0])),
                ],
                30.0,
            )],
        );
        let bank = Bank {
            sequences: vec![s],
            skipped: 0,
        };
        let x = to_dae(
            &Model {
                meshes: vec![tri_mesh()],
            },
            &HashMap::new(),
            &bones,
            None,
            &rig_banks("", &bank),
        );
        let m = floats_of(&x, "clip0-j2-out");
        assert_eq!(
            col(&m[..16], 3),
            vec![0.0, 2.0, 0.0, 1.0],
            "8 * 0.25, matching the rest pose"
        );
        assert_eq!(col(&m[16..], 3), vec![0.0, 4.0, 0.0, 1.0], "16 * 0.25");
        assert_eq!(scale_of(&m[..16]), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn inverse_binds_match_the_scale_free_skeleton() {
        // The bind pose has to be the skeleton as written, not as the game holds
        // it, or the skinned mesh comes apart at every scaled joint.
        let bones = scaled_rig();
        let sw = skin(vec![
            (0, vec![(1, 1.0)]),
            (1, vec![(1, 1.0)]),
            (2, vec![(2, 1.0)]),
        ]);
        let x = to_dae(
            &Model {
                meshes: vec![tri_mesh()],
            },
            &HashMap::new(),
            &bones,
            Some(&sw),
            &[],
        );
        let ib = floats_of(&x, "ctrl0-bind");
        assert_eq!(ib.len(), 48, "three joints");
        for k in 0..3 {
            assert_eq!(scale_of(&ib[k * 16..(k + 1) * 16]), [1.0, 1.0, 1.0]);
        }
        // j1 sits at y 4 with no scale, so its inverse bind translates by -4
        assert_eq!(col(&ib[16..32], 3), vec![0.0, -4.0, 0.0, 1.0]);
    }

    #[test]
    fn g9_matches_python_format() {
        assert_eq!(fmt_g9(1.0), "1");
        assert_eq!(fmt_g9(0.75), "0.75");
        assert_eq!(fmt_g9(-0.0), "-0");
        assert_eq!(fmt_g9(1e-5), "1e-05");
        assert_eq!(fmt_g9(1.5e20), "1.5e+20");
        assert_eq!(fmt_g9(123456789.0), "123456789");
        assert_eq!(fmt_g9(1234567890.0), "1.23456789e+09");
        assert_eq!(fmt_g9(0.1426), "0.1426");
        assert_eq!(fmt_g9(f64::INFINITY), "inf");
        assert_eq!(fmt_g9(f64::NAN), "nan");
    }
}
