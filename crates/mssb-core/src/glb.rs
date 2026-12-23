//! Reads binary glTF files: the meshes of a scene with their place in it, and the names of their
//! materials. `gltf.rs` writes them.

use anyhow::{bail, ensure, Context, Result};
use gltf::mesh::Mode;

use crate::c3::{mul, Mat4};

/// The meshes of a file's scene.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub meshes: Vec<PlacedMesh>,
    pub materials: Vec<Material>,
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
    /// the front is where the corners run counterclockwise
    pub triangles: Vec<[usize; 3]>,
}

impl Scene {
    pub fn read(file: &[u8]) -> Result<Scene> {
        ensure!(
            file.starts_with(b"glTF"),
            "this is not a binary glTF file (.glb)"
        );
        let gltf = gltf::Gltf::from_slice(file).map_err(|e| match e {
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
        let scene = gltf.default_scene().or_else(|| gltf.scenes().next());
        let mut out = Scene {
            materials: gltf.materials().map(|m| material(&m, bin)).collect(),
            moved_pictures: gltf.extensions_used().any(|e| e == "KHR_texture_transform"),
            ..Scene::default()
        };
        for n in scene.context("the glTF file has no scene")?.nodes() {
            node(&n, None, bin, &mut out, 0)?;
        }
        Ok(out)
    }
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
    above: Option<&Mat4>,
    bin: &[u8],
    out: &mut Scene,
    depth: usize,
) -> Result<()> {
    ensure!(depth < 256, "the glTF file's nodes are nested too deep");
    let columns = n.transform().matrix();
    let mut own = [[0.0; 4]; 4];
    for (c, column) in columns.iter().enumerate() {
        for (r, v) in column.iter().enumerate() {
            own[r][c] = f64::from(*v);
        }
    }
    let world = above.map_or(own, |a| mul(a, &own));
    if let Some(mesh) = n.mesh() {
        let name = mesh.name().unwrap_or_default().to_string();
        let parts = mesh
            .primitives()
            .map(|p| part(&p, bin))
            .collect::<Result<Vec<_>>>()
            .with_context(|| format!("the mesh {name}"))?;
        out.meshes.push(PlacedMesh {
            index: mesh.index(),
            node: n.name().unwrap_or(&name).to_string(),
            name,
            world,
            own,
            parts,
        });
    }
    for child in n.children() {
        node(&child, Some(&world), bin, out, depth + 1)?;
    }
    Ok(())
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
        positions,
        triangles,
    };
    let whole = |n: usize| n == 0 || n == out.positions.len();
    ensure!(
        whole(out.normals.len())
            && whole(out.colors.len())
            && out.coords.iter().all(|c| whole(c.len())),
        "has lists of different lengths"
    );
    Ok(out)
}
