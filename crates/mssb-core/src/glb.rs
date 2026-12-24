//! Reads binary glTF files: the meshes of a scene with their place in it, their skeleton and
//! shapes, and the names of their materials. `gltf.rs` writes them.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use anyhow::{bail, ensure, Context, Result};
use gltf::mesh::Mode;
use serde_json::{json, Value};

use crate::c3::{mul, Mat4, IDENTITY};

/// The meshes of a file's scene.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub meshes: Vec<PlacedMesh>,
    pub materials: Vec<Material>,
    pub skeletons: Vec<Vec<Joint>>,
    /// the file moves its pictures over its surfaces, which is not read
    pub moved_pictures: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Material {
    pub name: String,
    pub color: [f32; 4],
    /// the picture's file, a PNG or a JPEG
    pub picture: Option<Vec<u8>>,
    /// which of the texture coordinates the picture uses
    pub set: usize,
    /// what is behind can be seen through it
    pub clear: bool,
    pub both_sides: bool,
}

/// A bone of a skeleton.
#[derive(Debug, Clone, Default)]
pub struct Joint {
    pub name: String,
    /// The bones it hangs from, the nearest first.
    pub above: Vec<String>,
    /// From the space of the mesh, at rest, to the bone's own.
    pub to_bone: Mat4,
    /// From there to its place in the scene.
    pub world: Mat4,
}

/// A mesh as a node of the scene shows it.
#[derive(Debug, Clone)]
pub struct PlacedMesh {
    /// its place in the file's list of meshes
    pub index: usize,
    pub name: String,
    pub node: String,
    /// from the mesh's own space to the scene's
    pub world: Mat4,
    /// from the mesh's own space to that of the node above
    pub own: Mat4,
    /// The nodes it hangs from, the nearest first, with their place in the scene.
    pub above: Vec<(String, Mat4)>,
    /// the skeleton that bends it
    pub skeleton: Option<usize>,
    pub parts: Vec<Part>,
}

/// The triangles of a mesh that share a material. The lists for the corners' values are as long
/// as `positions`, or empty.
#[derive(Debug, Clone, Default)]
pub struct Part {
    pub material: Option<String>,
    /// its place in the scene's list
    pub material_index: Option<usize>,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub colors: Vec<[f32; 4]>,
    pub coords: Vec<Vec<[f32; 2]>>,
    /// for each point, the numbers of its bones in the skeleton and their weights
    pub weights: Vec<Vec<(usize, f32)>>,
    pub shapes: Vec<Shape>,
    /// the front is where the corners run counterclockwise
    pub triangles: Vec<[usize; 3]>,
}

/// Another shape of a part (a shape key), as what it adds to each point and its normal.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

pub(crate) fn matrix(columns: [[f32; 4]; 4]) -> Mat4 {
    [0, 1, 2, 3].map(|r| [0, 1, 2, 3].map(|c: usize| f64::from(columns[c][r])))
}

/// Opens a .glb, or says why it can't be used.
pub(crate) fn open(file: &[u8]) -> Result<gltf::Gltf> {
    ensure!(
        file.starts_with(b"glTF"),
        "this is not a binary glTF file (.glb)"
    );
    let whole = with_zeros(file)?;
    let gltf = gltf::Gltf::from_slice(&whole).map_err(|e| match e {
        gltf::Error::Validation(all) => {
            let what = all.first().map(|(at, e)| format!("{e} at {at}"));
            anyhow::anyhow!("the glTF file is not valid: {}", what.unwrap_or_default())
        }
        e => anyhow::anyhow!("the glTF file can't be read: {e}"),
    })?;
    if let Some(needed) = gltf.extensions_required().next() {
        bail!("the file needs the glTF extension {needed}: export it without compression");
    }
    let bin = gltf.blob.as_deref().unwrap_or_default();
    for b in gltf.buffers() {
        ensure!(
            matches!(b.source(), gltf::buffer::Source::Bin) && b.length() <= bin.len(),
            "the file keeps its data in another file: export it as one .glb"
        );
    }
    for v in gltf.views() {
        ensure!(
            v.offset() + v.length() <= bin.len(),
            "the glTF file is cut short"
        );
    }
    Ok(gltf)
}

impl Scene {
    pub fn read(file: &[u8]) -> Result<Scene> {
        let gltf = open(file)?;
        let bin = gltf.blob.as_deref().unwrap_or_default();
        let scene = gltf.default_scene().or_else(|| gltf.scenes().next());
        let mut out = Scene {
            materials: gltf.materials().map(|m| material(&m, bin)).collect(),
            moved_pictures: gltf.extensions_used().any(|e| e == "KHR_texture_transform"),
            ..Scene::default()
        };
        let mut parents = HashMap::new();
        for n in gltf.nodes() {
            parents.extend(n.children().map(|c| (c.index(), n.clone())));
        }
        for s in gltf.skins() {
            let read = s.reader(|_| Some(bin)).read_inverse_bind_matrices();
            let to_bone: Option<Vec<Mat4>> = read.map(|all| all.map(matrix).collect());
            let bones: HashSet<usize> = s.joints().map(|j| j.index()).collect();
            let joints = s.joints().enumerate().map(|(i, j)| {
                let up = |n: &gltf::Node| parents.get(&n.index()).cloned();
                let above: Vec<gltf::Node> = std::iter::successors(up(&j), up)
                    .take(gltf.nodes().len())
                    .collect();
                let own = |n: &gltf::Node| matrix(n.transform().matrix());
                let bones = above.iter().filter(|n| bones.contains(&n.index()));
                Joint {
                    name: j.name().unwrap_or_default().to_string(),
                    above: bones.map(|n| n.name().unwrap_or_default().into()).collect(),
                    to_bone: to_bone
                        .as_ref()
                        .and_then(|m| m.get(i).copied())
                        .unwrap_or(IDENTITY),
                    world: above.iter().fold(own(&j), |m, n| mul(&own(n), &m)),
                }
            });
            out.skeletons.push(joints.collect());
        }
        for n in scene.context("the glTF file has no scene")?.nodes() {
            node(&n, &mut Vec::new(), bin, &mut out)?;
        }
        Ok(out)
    }
}

/// The file with a list of zeros for each one that it leaves out. A list without data is all
/// zeros in glTF, and Blender leaves them out for shape keys that move nothing in one of a mesh's
/// materials. The reader wants to see data.
fn with_zeros(file: &[u8]) -> Result<Cow<'_, [u8]>> {
    let Ok(mut glb) = gltf::Glb::from_slice(file) else {
        return Ok(file.into());
    };
    let mut json: Value = serde_json::from_slice(&glb.json)?;
    let mut zeros = 0;
    for a in json["accessors"].as_array().into_iter().flatten() {
        if a.get("bufferView").is_some() || a.get("sparse").is_some() {
            continue;
        }
        // the largest element is a matrix of 16 numbers of 4 bytes
        let count = a["count"].as_u64().unwrap_or(0).max(1);
        zeros = zeros.max(count.saturating_mul(64));
    }
    if zeros == 0 {
        return Ok(file.into());
    }
    ensure!(
        zeros <= 1 << 28,
        "the glTF file has a list that is too long"
    );
    let mut bin = glb.bin.take().unwrap_or_default().into_owned();
    bin.resize(bin.len().next_multiple_of(4), 0);
    let start = bin.len();
    bin.resize(start + zeros as usize, 0);
    let views = json["bufferViews"].as_array_mut();
    let views = views.context("the glTF file has no data")?;
    views.push(json!({"buffer": 0, "byteOffset": start, "byteLength": zeros}));
    let view = views.len() - 1;
    for a in json["accessors"].as_array_mut().into_iter().flatten() {
        if let Some(a) = a.as_object_mut() {
            if !a.contains_key("sparse") {
                a.entry("bufferView").or_insert(view.into());
            }
        }
    }
    json["buffers"][0]["byteLength"] = bin.len().into();
    glb.json = serde_json::to_vec(&json)?.into();
    glb.bin = Some(bin.into());
    Ok(glb.to_vec()?.into())
}

fn material(m: &gltf::Material, bin: &[u8]) -> Material {
    let look = m.pbr_metallic_roughness();
    let base = look.base_color_texture();
    let picture = base
        .as_ref()
        .and_then(|t| match t.texture().source().source() {
            gltf::image::Source::View { view, .. } => {
                Some(bin[view.offset()..view.offset() + view.length()].to_vec())
            }
            gltf::image::Source::Uri { .. } => None,
        });
    Material {
        name: m.name().unwrap_or_default().to_string(),
        color: look.base_color_factor(),
        picture,
        set: base.map_or(0, |t| t.tex_coord() as usize),
        clear: m.alpha_mode() != gltf::material::AlphaMode::Opaque,
        both_sides: m.double_sided(),
    }
}

fn node(
    n: &gltf::Node,
    above: &mut Vec<(String, Mat4)>,
    bin: &[u8],
    out: &mut Scene,
) -> Result<()> {
    ensure!(
        above.len() < 256,
        "the glTF file's nodes are nested too deep"
    );
    let own = matrix(n.transform().matrix());
    let world = above.last().map_or(own, |a| mul(&a.1, &own));
    if let Some(mesh) = n.mesh() {
        let name = mesh.name().unwrap_or_default().to_string();
        let parts = mesh
            .primitives()
            .map(|p| part(&p, bin))
            .collect::<Result<Vec<_>>>()
            .with_context(|| format!("the mesh {name}"))?;
        let mut parts = parts;
        let names = shape_names(&mesh);
        for p in &mut parts {
            for (shape, name) in p.shapes.iter_mut().zip(&names) {
                shape.name.clone_from(name);
            }
        }
        out.meshes.push(PlacedMesh {
            index: mesh.index(),
            node: n.name().unwrap_or(&name).to_string(),
            name,
            world,
            own,
            above: above.iter().rev().cloned().collect(),
            skeleton: n.skin().map(|s| s.index()),
            parts,
        });
    }
    above.push((n.name().unwrap_or_default().to_string(), world));
    for child in n.children() {
        node(&child, above, bin, out)?;
    }
    above.pop();
    Ok(())
}

/// The names of a mesh's shapes, which programs keep beside the mesh.
fn shape_names(m: &gltf::Mesh) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Extras {
        #[serde(rename = "targetNames")]
        names: Vec<String>,
    }
    let extras = m.extras().as_ref();
    let read = extras.and_then(|e| serde_json::from_str::<Extras>(e.get()).ok());
    read.map_or(Vec::new(), |e| e.names)
}

fn part(p: &gltf::Primitive, bin: &[u8]) -> Result<Part> {
    let r = p.reader(|_| Some(bin));
    let positions: Vec<[f32; 3]> = r.read_positions().context("has no positions")?.collect();
    ensure!(
        positions.iter().flatten().all(|v| v.is_finite()),
        "has a point that isn't a number"
    );
    let corners: Vec<usize> = match r.read_indices() {
        Some(i) => i.into_u32().map(|i| i as usize).collect(),
        None => (0..positions.len()).collect(),
    };
    ensure!(
        corners.iter().all(|&i| i < positions.len()),
        "has a corner without a point"
    );
    let triangles = match p.mode() {
        Mode::Triangles => corners.as_chunks::<3>().0.to_vec(),
        Mode::TriangleStrip => corners
            .windows(3)
            .enumerate()
            .map(|(i, t)| match i % 2 {
                0 => [t[0], t[1], t[2]],
                _ => [t[1], t[0], t[2]],
            })
            .collect(),
        Mode::TriangleFan => (2..corners.len())
            .map(|i| [corners[0], corners[i - 1], corners[i]])
            .collect(),
        // loose points and edges have nothing to show
        _ => Vec::new(),
    };
    let mut weights: Vec<Vec<(usize, f32)>> = Vec::new();
    for set in 0.. {
        let (Some(joints), Some(shares)) = (r.read_joints(set), r.read_weights(set)) else {
            break;
        };
        weights.resize(positions.len(), Vec::new());
        let all = joints.into_u16().zip(shares.into_f32());
        for (to, (joints, shares)) in weights.iter_mut().zip(all) {
            let all = joints.into_iter().map(usize::from).zip(shares);
            to.extend(all.filter(|w| w.1 > 0.0));
        }
    }
    let shapes = r.read_morph_targets().map(|(points, normals, _)| Shape {
        name: String::new(),
        positions: points.map_or(Vec::new(), Iterator::collect),
        normals: normals.map_or(Vec::new(), Iterator::collect),
    });
    let out = Part {
        material: p.material().name().map(str::to_string),
        material_index: p.material().index(),
        normals: r.read_normals().map_or(Vec::new(), Iterator::collect),
        colors: r
            .read_colors(0)
            .map_or(Vec::new(), |c| c.into_rgba_f32().collect()),
        coords: (0..)
            .map_while(|set| r.read_tex_coords(set))
            .map(|c| c.into_f32().collect())
            .collect(),
        weights,
        shapes: shapes.collect(),
        positions,
        triangles,
    };
    let whole = |n: usize| n == 0 || n == out.positions.len();
    ensure!(
        whole(out.normals.len())
            && whole(out.colors.len())
            && (out.shapes.iter()).all(|s| whole(s.positions.len()) && whole(s.normals.len()))
            && out.coords.iter().all(|c| whole(c.len())),
        "has lists of different lengths"
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_without_data_is_zeros() {
        let json = json!({
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "a", "mesh": 0}],
            "meshes": [{"name": "a", "primitives": [{
                "attributes": {"POSITION": 0},
                "targets": [{"POSITION": 1}]
            }]}],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                 "min": [1.0, 1.0, 1.0], "max": [1.0, 1.0, 1.0]},
                {"componentType": 5126, "count": 3, "type": "VEC3",
                 "min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0]}
            ],
            "bufferViews": [{"buffer": 0, "byteLength": 36}],
            "buffers": [{"byteLength": 36}]
        });
        let glb = gltf::Glb {
            header: gltf::binary::Header {
                magic: *b"glTF",
                version: 2,
                length: 0,
            },
            json: serde_json::to_vec(&json).unwrap().into(),
            bin: Some(1.0f32.to_le_bytes().repeat(9).into()),
        };
        let scene = Scene::read(&glb.to_vec().unwrap()).unwrap();
        let p = &scene.meshes[0].parts[0];
        assert_eq!(p.positions, [[1.0; 3]; 3]);
        assert_eq!(p.shapes[0].positions, [[0.0; 3]; 3]);
    }
}
