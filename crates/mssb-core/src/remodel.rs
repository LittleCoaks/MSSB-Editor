//! Makes one of the game's models from a glTF file.
//!
//! A glTF file can't say everything the console needs: which of a character's textures shades
//! another, how a surface blends, what the skeleton moves. So a new model starts from the one
//! it replaces. That one's own export tells where each of its parts is and which material
//! stands for which of its [`Look`]s, and the new file refers to both by name.

use std::collections::HashMap;

use anyhow::{ensure, Context, Result};

use crate::c3::{invert, mul, unit, xform, Mat4};
use crate::geo::Palette;
use crate::glb::{Part, PlacedMesh, Scene};
use crate::surface::{build, color, surfaces, Corner, Look, Surface};

/// `old` with the meshes of `new`. `export` is the export of `old`, with its skeleton.
///
/// Objects of `old` that the export leaves out, because they draw nothing, stay as they are.
pub fn replace(old: &Palette, export: &Scene, new: &Scene) -> Result<Palette> {
    let mut out = old.clone();
    // the export lists the meshes in the model's order, and its nodes in the skeleton's
    let mut parts: Vec<&PlacedMesh> = export.meshes.iter().collect();
    parts.sort_by_key(|m| m.index);
    let mut parts = parts.into_iter();
    let mut looks: HashMap<&str, &Look> = HashMap::new();
    let mut places: Vec<(usize, &PlacedMesh)> = Vec::new();
    let taken: Vec<Vec<Surface>> = old.objects.iter().map(surfaces).collect::<Result<_>>()?;
    for (i, all) in taken.iter().enumerate() {
        if all.is_empty() {
            continue;
        }
        let mesh = parts.next().filter(|m| m.parts.len() == all.len());
        let mesh = mesh.context("this model can't be replaced: its export is not like it")?;
        places.push((i, mesh));
        for (part, s) in mesh.parts.iter().zip(all) {
            if let Some(name) = &part.material {
                looks.entry(name).or_insert(&s.look);
            }
        }
    }

    for m in &new.meshes {
        let known = places.iter().any(|(_, p)| same_mesh(p, m));
        ensure!(
            known,
            "the model has no part called {}. Its parts are {}",
            m.node,
            places
                .iter()
                .map(|(_, p)| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    for (i, place) in &places {
        let object = &old.objects[*i];
        let to_own = invert(&place.world);
        let before = &taken[*i];
        // the material of each surface, which come in the order they have to be drawn in
        let order: Vec<&str> = place
            .parts
            .iter()
            .map(|p| p.material.as_deref().unwrap_or_default())
            .collect();
        // the export leaves out a colour that the whole object has
        let colored = before
            .iter()
            .any(|s| s.triangles.iter().flatten().any(|c| c.color.is_some()));
        let plain_color = match &object.colors {
            Some(c) if colored && c.len() == 1 => Some(color(c, 0)?),
            Some(_) if colored => Some([1.0; 4]),
            _ => None,
        };
        let mut all = Vec::new();
        for m in new.meshes.iter().filter(|m| same_mesh(place, m)) {
            // A bone that hides its part has no size, and no way back. All there is to go by then
            // is where the part is on its bone, which a 3D program may have lost too.
            let flat = |m: &Mat4| determinant(m).abs() < 1e-9;
            let matrix = match (flat(&place.world), flat(&m.own)) {
                (false, _) => mul(&to_own, &m.world),
                (true, false) => m.own,
                (true, true) => place.own,
            };
            for p in m.parts.iter().filter(|p| !p.triangles.is_empty()) {
                let material = p.material.as_deref().unwrap_or("without a name");
                let known = [material, plain(material)];
                let known = known.into_iter().find_map(|m| looks.get_key_value(m));
                let (material, look) = known.with_context(|| {
                    format!(
                        "{} has the material {material}, which the model doesn't have",
                        m.node
                    )
                })?;
                let triangles = triangles(p, &matrix, look, plain_color)
                    .with_context(|| format!("the material {material} of {}", m.node))?;
                // where the object had this material, or else last
                let at = order.iter().position(|m| m == material);
                all.push((at.unwrap_or(order.len()), *look, triangles));
            }
        }
        ensure!(
            !all.is_empty(),
            "the file has no {}, which the model needs",
            place.name
        );
        // later surfaces are drawn over the ones before them
        all.sort_by_key(|(at, ..)| *at);
        let all: Vec<Surface> = all
            .into_iter()
            .map(|(_, look, triangles)| Surface {
                look: look.clone(),
                triangles,
            })
            .collect();
        out.objects[*i] =
            build(object, &all).with_context(|| format!("the part {}", place.name))?;
    }
    Ok(out)
}

/// A name without the number that Blender adds to a second thing of that name.
fn plain(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, n)) if n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    }
}

fn same_mesh(old: &PlacedMesh, new: &PlacedMesh) -> bool {
    old.name == new.node || old.name == plain(&new.node) || old.name == plain(&new.name)
}

fn determinant(m: &Mat4) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// The triangles of a part in the space of the object it goes to.
fn triangles(
    p: &Part,
    matrix: &Mat4,
    look: &Look,
    plain_color: Option<[f32; 4]>,
) -> Result<Vec<[Corner; 3]>> {
    let sets = look.sets();
    ensure!(
        p.coords.iter().filter(|c| !c.is_empty()).count() >= sets,
        "needs {sets} sets of texture coordinates (UV maps)"
    );
    // normals go through the inverse the other way round, which keeps them upright on a surface
    // that is stretched
    let back = invert(matrix);
    let mut upright = *matrix;
    for (r, row) in upright.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = back[c][r];
        }
    }
    let narrow = |v: [f64; 3]| v.map(|c| c as f32);
    let wide = |v: [f32; 3]| v.map(f64::from);
    let corners: Vec<Corner> = (0..p.positions.len())
        .map(|i| {
            let mut coords = [None; 8];
            for (to, from) in coords.iter_mut().zip(&p.coords).take(sets) {
                *to = from.get(i).copied();
            }
            Corner {
                position: narrow(xform(matrix, wide(p.positions[i]), 1.0)),
                normal: p
                    .normals
                    .get(i)
                    .map(|&n| narrow(unit(xform(&upright, wide(n), 0.0)))),
                color: p.colors.get(i).copied().or(plain_color),
                coords,
            }
        })
        .collect();
    // glTF has the corners of a front run the other way than the console, and so does a mirror
    let turned = determinant(matrix);
    Ok(p.triangles
        .iter()
        .map(|&[a, b, c]| match turned < 0.0 {
            true => [corners[a], corners[b], corners[c]],
            false => [corners[a], corners[c], corners[b]],
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::c3::{parse_geopalette, Model};
    use crate::geo::{Array, Coords, Name, Object};
    use crate::gltf::to_glb;

    /// A lit object of two materials: a floor of two triangles, and one triangle above it.
    fn model() -> Palette {
        let corner = |p: [f32; 3], shade: f32| Corner {
            position: p,
            normal: Some([0.0, 0.0, 1.0]),
            color: Some([shade, 1.0, 1.0, 1.0]),
            coords: [Some([p[0], p[1]]), None, None, None, None, None, None, None],
        };
        let look = |texture: u32, cull: u32| Look {
            textures: vec![(0, 0x1111_0000 | texture)],
            stages: (0, 0, 1),
            registers: vec![0xFE00_C000, cull],
        };
        let [a, b, c, d] = [
            corner([0.0, 0.0, 0.0], 0.0),
            corner([0.0, 2.5, 0.0], 0.0),
            corner([2.5, 2.5, 0.0], 1.0),
            corner([2.5, 0.0, 0.0], 1.0),
        ];
        let up = |c: Corner| Corner {
            position: [c.position[0], c.position[1], 1.25],
            ..c
        };
        let empty = |format, width| Array {
            format,
            width,
            stride: 1,
            data: Vec::new(),
        };
        let like = Object {
            name: Name(b"floor".to_vec()),
            bounds: [0.0; 6],
            corners: Vec::new(),
            positions: empty(0x3A, 3),
            interleaved: false,
            colors: None,
            coords: vec![Coords {
                array: empty(0x3E, 2),
                name: Name(b"floor.tpl".to_vec()),
            }],
            normals: Some(empty(0x3E, 3)),
            ambient: Some(25.0),
            states: Vec::new(),
        };
        let floor = Surface {
            look: look(3, 0),
            triangles: vec![[a, b, c], [a, c, d]],
        };
        let above = Surface {
            look: look(3, 0x4000),
            triangles: vec![[up(a), up(b), up(c)]],
        };
        Palette {
            version: crate::c3::GEOPALETTE_VERSION,
            objects: vec![build(&like, &[floor, above]).unwrap()],
        }
    }

    fn export(p: &Palette) -> (Model, Vec<u8>) {
        let m = parse_geopalette(&p.write().unwrap(), 0).unwrap().unwrap();
        let none = HashMap::new();
        let glb = to_glb(&m, &none, &[], None, &[], &HashMap::new());
        (m, glb)
    }

    #[test]
    fn an_export_comes_back_as_the_same_model() {
        let old = model();
        assert_eq!(Palette::read(&old.write().unwrap()).unwrap(), old);
        let (_, glb) = export(&old);
        let scene = Scene::read(&glb).unwrap();
        // one texture, two ways to draw it: the materials must have different names
        let parts = &scene.meshes[0].parts;
        assert_ne!(parts[0].material, parts[1].material);
        // the points can come in another order
        let shape = |p: &Palette| {
            let all = surfaces(&p.objects[0]).unwrap().into_iter().map(|s| {
                let mut t: Vec<String> = s
                    .triangles
                    .iter()
                    .map(|&t| {
                        let first = (0..3).min_by_key(|&i| format!("{:?}", t[i])).unwrap();
                        format!("{:?}", [0, 1, 2].map(|i| t[(first + i) % 3]))
                    })
                    .collect();
                t.sort();
                (s.look, t)
            });
            all.collect::<Vec<_>>()
        };
        assert_eq!(shape(&replace(&old, &scene, &scene).unwrap()), shape(&old));
    }

    #[test]
    fn a_moved_and_renumbered_part_goes_to_its_place() {
        let old = model();
        let (mut m, _) = export(&old);
        for p in &mut m.meshes[0].positions {
            p[2] += 40.0;
        }
        let none = HashMap::new();
        let glb = to_glb(&m, &none, &[], None, &[], &HashMap::new());
        let export = Scene::read(&export(&old).1).unwrap();
        let mut scene = Scene::read(&glb).unwrap();
        scene.meshes[0].node = "floor.001".into();
        scene.meshes[0].world[0][0] = -1.0; // mirrored
        let new = replace(&old, &export, &scene).unwrap();
        let o = &new.objects[0];
        assert_eq!(o.bounds, [-2.5, 0.0, 0.0, 2.5, 40.0, 41.25]);
        // 41 with ten fraction bits doesn't fit in 16, so the format has nine
        assert_eq!(o.positions.format, 0x39);
        let front = |o: &Object| {
            let [a, b, c] = surfaces(o).unwrap()[0].triangles[0].map(|c| c.position);
            let (u, v) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
            u[0] * v[1] - u[1] * v[0] < 0.0
        };
        // a mirror must not turn the front of the floor down
        assert_eq!(front(&old.objects[0]), front(o));
    }

    #[test]
    fn what_is_wrong_with_a_file_is_said() {
        let old = model();
        let export = Scene::read(&export(&old).1).unwrap();
        let fails = |change: &dyn Fn(&mut Scene)| {
            let mut scene = export.clone();
            change(&mut scene);
            format!("{:#}", replace(&old, &export, &scene).unwrap_err())
        };
        let e = fails(&|s| s.meshes[0].parts[0].material = Some("Material".into()));
        assert!(e.contains("the material Material"), "{e}");
        let e = fails(&|s| s.meshes[0].parts[0].coords.clear());
        assert!(e.contains("UV maps"), "{e}");
        let e = fails(&|s| s.meshes.clear());
        assert!(e.contains("no floor"), "{e}");
        let e = fails(&|s| {
            s.meshes[0].name = "Cube".into();
            s.meshes[0].node = "Cube".into();
        });
        assert!(e.contains("no part called Cube"), "{e}");
        assert!(Scene::read(b"solid cube").is_err());
    }
}
