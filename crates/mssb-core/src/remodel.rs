//! Makes one of the game's models from a glTF file.
//!
//! A glTF file can't say everything the console needs: which of a character's textures shades
//! another, how a surface blends, what the skeleton moves. So a new model starts from the one
//! it replaces. That one's own export tells where each of its parts is and which material
//! stands for which of its [`Look`]s, and the new file refers to both by name.

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, bail, ensure, Context, Result};

use crate::c3::{invert, mul, unit, xform, Mat4};
use crate::geo::Palette;
use crate::glb::{Material, Part, PlacedMesh, Scene};
use crate::image::{read_png, resize};
use crate::morph::Morph;
use crate::rigged::{at_rest, Bones, Motions, Rig};
use crate::skin::Skin;
use crate::surface::{color, emptied, surfaces, Corner, Look, Surface};

/// What a new model may have that the old one doesn't, and the reverse. An `Err` holds the
/// reason why not.
#[derive(Debug, Clone)]
pub struct Rules {
    /// Meshes with new names. They become a piece of one of the model's own parts.
    pub new_parts: Result<(), String>,
    /// Parts that the file leaves out. They stay in the model and draw nothing.
    pub missing_parts: Result<(), String>,
    /// Materials with new names. Holds the number that the first new texture gets.
    pub new_materials: Result<usize, String>,
    /// The parts that the game draws shadows on, by their numbers.
    pub ground: Vec<usize>,
}

impl Rules {
    /// Only what the model has.
    pub fn strict() -> Rules {
        let no = || "this model has to keep its own".to_string();
        Rules {
            new_parts: Err(no()),
            missing_parts: Err(no()),
            new_materials: Err(no()),
            ground: Vec::new(),
        }
    }
}

/// A texture for the end of the model's table.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Remodel {
    pub palette: Palette,
    pub skin: Option<Skin>,
    pub morph: Option<Morph>,
    pub pictures: Vec<Picture>,
    /// What the user should know about how the file was read.
    pub notes: Vec<String>,
}

/// `old` with the meshes of `new`. `rig` is what moves the points of `old`, and `export` is
/// the export of `old`, with its skeleton.
///
/// Objects of `old` that the export leaves out, because they draw nothing, stay as they are.
pub fn replace(
    old: &Palette,
    rig: &Rig,
    export: &Scene,
    new: &Scene,
    rules: &Rules,
) -> Result<Remodel> {
    let mut out = old.clone();
    let mut notes = Vec::new();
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

    // a character's body, which takes everything that bends
    let body = places.iter().position(|(_, p)| p.skeleton.is_some());
    let bones = body
        .and_then(|b| export.skeletons.get(places[b].1.skeleton?))
        .map(|joints| Bones { joints });
    let materials = places.iter().map(|(i, p)| {
        let names = p.parts.iter().map(|p| p.material.as_deref());
        let names = names.map(Option::unwrap_or_default);
        (*i, names.zip(&taken[*i]).collect())
    });
    let mut motions = Motions::new(rig, &old.objects, materials);

    // which part each mesh of the file goes to
    let mut hosts: Vec<usize> = Vec::new();
    // the new meshes, by the part that takes them
    let mut guests: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
    for m in &new.meshes {
        if let (Some(body), true) = (body, m.skeleton.is_some()) {
            hosts.push(body);
            continue;
        }
        if let Some(own) = places.iter().position(|(_, p)| same_mesh(p, m)) {
            hosts.push(own);
            continue;
        }
        if let Some(body) = body {
            guests.entry(body).or_default().push(&m.node);
            hosts.push(body);
            continue;
        }
        if let Err(why) = &rules.new_parts {
            let all: Vec<&str> = places.iter().map(|(_, p)| p.name.as_str()).collect();
            bail!(
                "the model has no part called {}, and can't get a new one: {why}. Its parts are {}",
                m.node,
                all.join(", ")
            );
        }
        let host = host(old, &places, m, &rules.ground)
            .context("the model has no part that can take a new one")?;
        guests.entry(host).or_default().push(&m.node);
        hosts.push(host);
    }
    for (host, names) in &guests {
        let part = match body {
            Some(b) if b == *host => "the body".to_string(),
            _ => format!("the part {}", places[*host].1.name),
        };
        notes.push(match names.as_slice() {
            [one] => format!("{one} is new, and became a piece of {part}."),
            all => {
                let first = all[..all.len().min(5)].join(", ");
                let more = match all.len().saturating_sub(5) {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                format!("{first}{more} are new, and became pieces of {part}.")
            }
        });
    }

    let mut fresh = Fresh::default();
    let mut colorless = false;
    let mut repainted: Vec<&str> = Vec::new();
    let mut skin = None;
    let mut loose = 0;
    for (at, (i, place)) in places.iter().enumerate() {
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
        let own = new.meshes.iter().zip(&hosts).filter(|(_, &h)| h == at);
        for (m, _) in own {
            // A bone that hides its part has no size, and no way back. All there is to go by then
            // is where the part is on its bone, which a 3D program may have lost too.
            let flat = |m: &Mat4| determinant(m).abs() < 1e-9;
            let world = match &bones {
                Some(b) => b.sized(m, new),
                None => m.world,
            };
            let matrix = match (flat(&place.world), flat(&m.own)) {
                (false, _) => mul(&to_own, &world),
                (true, false) => m.own,
                (true, true) => place.own,
            };
            // what a skeleton bends goes where its bones are, wherever its node is
            let joints = m.skeleton.and_then(|s| new.skeletons.get(s));
            let matrix = match joints.and_then(|j| at_rest(j)) {
                Some(place) if body == Some(at) => mul(&to_own, &place),
                _ => matrix,
            };
            let bound = match &bones {
                Some(b) if body == Some(at) => Some(b.bind(m, joints, &matrix, &mut notes)?),
                _ => None,
            };
            for p in m.parts.iter().filter(|p| !p.triangles.is_empty()) {
                let (weights, ways) = match &bound {
                    Some(b) => b.points(p, &matrix, &mut loose)?,
                    None => Default::default(),
                };
                let mut tags = [motions.points(p, &matrix, &ways, weights), Vec::new()];
                let material = p.material.as_deref().unwrap_or("without a name");
                let known = [material, plain(material)];
                let known = known
                    .into_iter()
                    .find_map(|m| looks.get_key_value(m))
                    .or_else(|| {
                        // from another export of the model, which numbers its passes its own way
                        let code = look_code(material)?;
                        looks
                            .iter()
                            .filter(|(m, _)| look_code(m) == Some(code))
                            .min_by_key(|(&m, _)| m)
                    });
                let Some((&material, &look)) = known else {
                    let first = rules.new_materials.as_ref().map_err(|why| {
                        anyhow!(
                            "{} has the material {material}, which the model doesn't have, and \
                             can't get a new one: {why}",
                            m.node
                        )
                    })?;
                    let made = p.material_index.and_then(|n| new.materials.get(n));
                    let made = made.cloned().unwrap_or_else(|| Material {
                        color: [1.0; 4],
                        both_sides: true,
                        ..Material::default()
                    });
                    let look = fresh
                        .look(
                            p.material_index,
                            &made,
                            *first,
                            !made.clear && rules.ground.contains(i) && is_flat(p, &m.world),
                        )
                        .with_context(|| format!("the material {material}"))?;
                    let mut p = p.clone();
                    if made.picture.is_none() {
                        p.coords = vec![vec![[0.0; 2]; p.positions.len()]];
                    } else if made.set < p.coords.len() {
                        p.coords.swap(0, made.set);
                    }
                    let triangles = triangles(&p, &matrix, &look, plain_color, &ways, &tags)
                        .with_context(|| format!("the material {material} of {}", m.node))?;
                    // solid ones are there before anything is laid over them or seen through
                    let at = if made.clear { usize::MAX } else { 0 };
                    all.push((at, look, triangles));
                    continue;
                };
                let was = place
                    .parts
                    .iter()
                    .chain(export.meshes.iter().flat_map(|m| &m.parts))
                    .find(|o| o.material.as_deref() == Some(material));
                colorless |= p.colors.is_empty() && was.is_some_and(|o| !o.colors.is_empty());
                if !repainted.contains(&material)
                    && was.is_some_and(|o| repaint(picture(export, o), picture(new, p)))
                {
                    repainted.push(material);
                }
                tags[1] = motions.coords(p, material);
                let triangles = triangles(p, &matrix, look, plain_color, &ways, &tags)
                    .with_context(|| format!("the material {material} of {}", m.node))?;
                // where the object had this material, or else last
                let code = look_code(material);
                let same = |m: &&str| code.is_some() && look_code(m) == code;
                let at = order.iter().position(|&m| m == material);
                let at = at.or_else(|| order.iter().rposition(same));
                all.push((1 + at.unwrap_or(order.len()), look.clone(), triangles));
            }
        }
        if all.is_empty() {
            ensure!(
                body != Some(at),
                "the file has nothing that bends with the skeleton, and the model needs a body. \
                 Check that Skinning is on in the glTF export"
            );
            if let Err(why) = &rules.missing_parts {
                bail!(
                    "the file has no {}, which the model needs: {why}",
                    place.name
                );
            }
            notes.push(format!(
                "The file has no {}, so that part is now empty.",
                place.name
            ));
            out.objects[*i] = emptied(object);
            continue;
        }
        // later surfaces are drawn over the ones before them
        all.sort_by_key(|(at, ..)| *at);
        let all: Vec<Surface> = all
            .into_iter()
            .map(|(_, look, triangles)| Surface { look, triangles })
            .collect();
        let (object, bent) = motions
            .build(*i, object, &all)
            .with_context(|| format!("the part {}", place.name))?;
        out.objects[*i] = object;
        skin = skin.or(bent);
    }
    if loose > 0 {
        notes.push(format!(
            "{loose} points have no bone, and now move with the first one, {}. Give them a vertex \
             group.",
            bones.as_ref().map_or("", |b| &b.joints[0].name)
        ));
    }
    let morph = motions.finish(rig, &out.objects, &mut notes);
    ensure!(
        out.objects.iter().any(|o| !o.states.is_empty()),
        "the file has nothing to draw"
    );
    if colorless {
        notes.push(
            "The original has vertex colours, which give it much of its shading, and this file has \
             none, so it will look flat and bright. If that is not what you want, set Vertex Color \
             to Active in Blender's glTF export, under Data > Mesh."
                .into(),
        );
    }
    if !repainted.is_empty() {
        notes.push(format!(
            "The pictures of these materials are different in the file, and were left as they are \
             in the game: {}. Change them on the Textures tab, or give the material a new name.",
            repainted.join(", ")
        ));
    }
    if new.moved_pictures {
        notes.push(
            "The file moves or scales pictures with a Mapping node, which is not read. Change the \
             UV map instead."
                .into(),
        );
    }
    Ok(Remodel {
        palette: out,
        skin,
        morph,
        pictures: fresh.pictures,
        notes,
    })
}

/// The part that takes a mesh of its own name: the smallest one that reaches as far, so that
/// its numbers stay fine, or the one that reaches farthest. Ground goes to one that takes
/// shadows.
fn host(
    old: &Palette,
    places: &[(usize, &PlacedMesh)],
    m: &PlacedMesh,
    ground: &[usize],
) -> Option<usize> {
    let flat = m.parts.iter().any(|p| is_flat(p, &m.world));
    let reach = |points: &mut dyn Iterator<Item = [f64; 3]>| {
        points.flatten().fold(0.0, |most: f64, v| most.max(v.abs()))
    };
    let mine = reach(
        &mut m
            .parts
            .iter()
            .flat_map(|p| &p.positions)
            .map(|p| xform(&m.world, p.map(f64::from), 1.0)),
    );
    let mut all: Vec<((bool, bool), f64, usize)> = places
        .iter()
        .enumerate()
        .filter(|(_, (_, p))| determinant(&p.world).abs() >= 1e-9)
        .map(|(at, (i, p))| {
            let b = old.objects[*i].bounds.map(f64::from);
            let corner = |k: usize| [b[k & 1], b[2 + (k >> 1 & 1)], b[4 + (k >> 2)]];
            let far = reach(&mut (0..8).map(|k| xform(&p.world, corner(k), 1.0)));
            let shadowless = flat && !ground.contains(i);
            ((shadowless, old.objects[*i].ambient.is_some()), far, at)
        })
        .collect();
    // one that isn't lit needs no normals
    all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let best = all.first()?.0;
    all.retain(|p| p.0 == best);
    let fits = all.iter().find(|p| p.1 >= mine);
    fits.or(all.last()).map(|p| p.2)
}

fn picture<'a>(s: &'a Scene, p: &Part) -> Option<&'a [u8]> {
    s.materials.get(p.material_index?)?.picture.as_deref()
}

/// Whether two pictures' files show something else.
fn repaint(old: Option<&[u8]>, new: Option<&[u8]>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) if a != b => match (decode(a), decode(b)) {
            (Ok(a), Ok(b)) => {
                let same = |(a, b): (&[u8; 4], &[u8; 4])| {
                    // the colour of what can't be seen gets lost on the way
                    (a[3] == 0 && b[3] == 0) || (0..4).all(|i| a[i].abs_diff(b[i]) <= 2)
                };
                let (x, y) = (a.rgba.as_chunks::<4>().0, b.rgba.as_chunks::<4>().0);
                (a.width, a.height) != (b.width, b.height) || !x.iter().zip(y).all(same)
            }
            _ => true,
        },
        _ => false,
    }
}

/// Reads a PNG or a JPEG.
fn decode(file: &[u8]) -> Result<Picture> {
    if file.starts_with(b"\x89PNG") {
        let (width, height, rgba) = read_png(file)?;
        return Ok(Picture {
            width,
            height,
            rgba,
        });
    }
    ensure!(
        file.starts_with(b"\xFF\xD8"),
        "its picture is not a PNG or a JPEG"
    );
    let mut d = jpeg_decoder::Decoder::new(file);
    let pixels = d.decode().context("its picture can't be read")?;
    let info = d.info().context("its picture can't be read")?;
    let rgba = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            let all = pixels.as_chunks::<3>().0.iter();
            all.flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
        }
        jpeg_decoder::PixelFormat::L8 => pixels.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        _ => bail!("its picture is a kind of JPEG that can't be read: save it as a PNG"),
    };
    Ok(Picture {
        width: info.width.into(),
        height: info.height.into(),
        rgba,
    })
}

/// The largest side of a new texture. The game's own are at most this large, and a park's
/// textures take most of its room.
const LARGEST: usize = 512;

/// The bits of the texture stages' flags that let shadows fall on a surface, in play and when a
/// batter is up.
const SHADOWS: u16 = 0x60;

/// The looks and textures of new materials.
#[derive(Default)]
struct Fresh {
    pictures: Vec<Picture>,
    known: HashMap<(Option<usize>, bool), Look>,
}

impl Fresh {
    /// How to draw a material that the model doesn't have, which is how nearly all of the
    /// stadiums is drawn: the texture times the vertex colours. Players and the ball cast
    /// their shadows on `ground`.
    fn look(
        &mut self,
        index: Option<usize>,
        m: &Material,
        first: usize,
        ground: bool,
    ) -> Result<Look> {
        let key = (index, ground);
        if let Some(l) = self.known.get(&key) {
            return Ok(l.clone());
        }
        let tint = m.color.map(|v| v.clamp(0.0, 1.0));
        // glTF has its factors in linear light, and textures and the console's in sRGB
        let srgb = |v: f32| match v <= 0.003_130_8 {
            true => v * 12.92,
            false => 1.055 * v.powf(1.0 / 2.4) - 0.055,
        };
        let tint = [srgb(tint[0]), srgb(tint[1]), srgb(tint[2]), tint[3]];
        let mut pic = match &m.picture {
            Some(file) => decode(file)?,
            None => Picture {
                width: 8,
                height: 8,
                rgba: vec![255; 8 * 8 * 4],
            },
        };
        for p in pic.rgba.as_chunks_mut::<4>().0 {
            for (v, t) in p.iter_mut().zip(tint) {
                *v = (f32::from(*v) * t).round() as u8;
            }
            if !m.clear {
                p[3] = 255;
            }
        }
        // a texture that repeats has to have sides of 8, 16, 32...
        let side = |n: usize| {
            let up = n.next_power_of_two();
            let near = if up - n > n - up / 2 { up / 2 } else { up };
            near.clamp(8, LARGEST)
        };
        let (w, h) = (side(pic.width), side(pic.height));
        if (w, h) != (pic.width, pic.height) {
            pic.rgba = resize(&pic.rgba, pic.width, pic.height, w, h)?;
            (pic.width, pic.height) = (w, h);
        }
        let at = self.pictures.iter().position(|p| *p == pic);
        let at = at.unwrap_or_else(|| {
            self.pictures.push(pic);
            self.pictures.len() - 1
        });
        let number = first + at;
        ensure!(number < 0x2000, "the model has too many textures");
        let cull = if m.both_sides { 0 } else { 0x4000 };
        let look = Look {
            textures: vec![(0, 0x1111_0000 | number as u32)],
            stages: (0, if ground { SHADOWS } else { 0 }, 1),
            registers: vec![0xFE00_C000, cull, 0xFE00_FFE3, 0x4100_04A1, 0x4000_0017],
        };
        self.known.insert(key, look.clone());
        Ok(look)
    }
}

/// The part of an exported material's name that says how the console draws it.
fn look_code(name: &str) -> Option<&str> {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let code = name.split(['_', '.']).nth(1)?;
    let exported = name.starts_with("tex") || name.starts_with("untextured");
    (exported && code.len() == 6 && code.bytes().all(hex)).then_some(code)
}

/// A name without the number that Blender adds to a second thing of that name.
pub(crate) fn plain(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, n)) if n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    }
}

fn same_mesh(old: &PlacedMesh, new: &PlacedMesh) -> bool {
    old.name == new.node || old.name == plain(&new.node) || old.name == plain(&new.name)
}

pub(crate) fn determinant(m: &Mat4) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Whether most of a part's area lies flat in the scene, as ground does.
fn is_flat(p: &Part, world: &Mat4) -> bool {
    let at = p.positions.iter();
    let at: Vec<_> = at.map(|v| xform(world, v.map(f64::from), 1.0)).collect();
    let (mut flat, mut all) = (0.0, 0.0);
    for t in &p.triangles {
        let [a, b, c] = t.map(|i| at[i]);
        let (u, v) = (
            [0, 1, 2].map(|i| b[i] - a[i]),
            [0, 1, 2].map(|i| c[i] - a[i]),
        );
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let area = n.iter().map(|v| v * v).sum::<f64>().sqrt();
        all += area;
        if n[1].abs() > 0.7 * area {
            flat += area;
        }
    }
    flat > all / 2.0
}

/// Each point's normal from the triangles around it, for a file without any.
fn flat_normals(p: &Part) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0f32; 3]; p.positions.len()];
    for t in &p.triangles {
        let [a, b, c] = t.map(|i| p.positions[i]);
        let (u, v) = (
            [0, 1, 2].map(|i| b[i] - a[i]),
            [0, 1, 2].map(|i| c[i] - a[i]),
        );
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        for &i in t {
            for (sum, v) in out[i].iter_mut().zip(n) {
                *sum += v;
            }
        }
    }
    out
}

/// What takes the normals of a surface that goes through `m`. They go through the inverse the
/// other way round, which keeps them upright on a surface that is stretched.
pub(crate) fn upright(m: &Mat4) -> Mat4 {
    let back = invert(m);
    let mut out = *m;
    for (r, row) in out.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = back[c][r];
        }
    }
    out
}

/// The triangles of a part in the space of the object it goes to: through `matrix`, or each
/// point its own way.
fn triangles(
    p: &Part,
    matrix: &Mat4,
    look: &Look,
    plain_color: Option<[f32; 4]>,
    ways: &[Mat4],
    tags: &[Vec<usize>; 2],
) -> Result<Vec<[Corner; 3]>> {
    let sets = look.sets();
    ensure!(
        p.coords.iter().filter(|c| !c.is_empty()).count() >= sets,
        "needs {sets} UV map{}, and has too few",
        if sets == 1 { "" } else { "s" }
    );
    let all_up = upright(matrix);
    let narrow = |v: [f64; 3]| v.map(|c| c as f32);
    let wide = |v: [f32; 3]| v.map(f64::from);
    let flat = match p.normals.is_empty() {
        true => flat_normals(p),
        false => Vec::new(),
    };
    let normals = if flat.is_empty() { &p.normals } else { &flat };
    let corners: Vec<Corner> = (0..p.positions.len())
        .map(|i| {
            let mut coords = [None; 8];
            for (to, from) in coords.iter_mut().zip(&p.coords).take(sets) {
                *to = from.get(i).copied();
            }
            let way = ways.get(i);
            let at = xform(way.unwrap_or(matrix), wide(p.positions[i]), 1.0);
            let up = way.map_or(all_up, upright);
            Corner {
                tags: [0, 1].map(|k: usize| tags[k].get(i).copied().unwrap_or(0)),
                position: narrow(at),
                normal: normals
                    .get(i)
                    .map(|&n| narrow(unit(xform(&up, wide(n), 0.0)))),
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
    use std::collections::BTreeMap;

    use super::*;
    use crate::c3::{parse_geopalette, Model, IDENTITY};
    use crate::geo::{Array, Coords, Name, Object};
    use crate::glb::{Joint, Shape};
    use crate::gltf::{to_glb, Moves};
    use crate::morph::{Moved, Target};
    use crate::surface::build;

    /// A lit object of two materials: a floor of two triangles, and one triangle above it.
    fn model() -> Palette {
        let corner = |p: [f32; 3], shade: f32| Corner {
            tags: [0; 2],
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
        let glb = to_glb(&m, &none, &[], &Moves::default(), &[], &HashMap::new());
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
                    .map(|t| {
                        let t = t.map(|c| Corner { tags: [0; 2], ..c });
                        let first = (0..3).min_by_key(|&i| format!("{:?}", t[i])).unwrap();
                        format!("{:?}", [0, 1, 2].map(|i| t[(first + i) % 3]))
                    })
                    .collect();
                t.sort();
                (s.look, t)
            });
            all.collect::<Vec<_>>()
        };
        assert_eq!(
            shape(
                &replace(&old, &Rig::default(), &scene, &scene, &Rules::strict())
                    .unwrap()
                    .palette
            ),
            shape(&old)
        );
    }

    #[test]
    fn a_moved_and_renumbered_part_goes_to_its_place() {
        let old = model();
        let (mut m, _) = export(&old);
        for p in &mut m.meshes[0].positions {
            p[2] += 40.0;
        }
        let none = HashMap::new();
        let glb = to_glb(&m, &none, &[], &Moves::default(), &[], &HashMap::new());
        let export = Scene::read(&export(&old).1).unwrap();
        let mut scene = Scene::read(&glb).unwrap();
        scene.meshes[0].node = "floor.001".into();
        scene.meshes[0].world[0][0] = -1.0; // mirrored
        let new = replace(&old, &Rig::default(), &export, &scene, &Rules::strict())
            .unwrap()
            .palette;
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
            format!(
                "{:#}",
                replace(&old, &Rig::default(), &export, &scene, &Rules::strict()).unwrap_err()
            )
        };
        let e = fails(&|s| s.meshes[0].parts[0].material = Some("Material".into()));
        assert!(e.contains("the material Material"), "{e}");
        let e = fails(&|s| s.meshes[0].parts[0].coords.clear());
        assert!(e.contains("UV map"), "{e}");
        let e = fails(&|s| s.meshes.clear());
        assert!(e.contains("no floor"), "{e}");
        let e = fails(&|s| {
            s.meshes[0].name = "Cube".into();
            s.meshes[0].node = "Cube".into();
        });
        assert!(e.contains("no part called Cube"), "{e}");
        assert!(Scene::read(b"solid cube").is_err());
    }

    #[test]
    fn a_new_model_can_bring_its_own_parts_and_materials() {
        let old = model();
        let export = Scene::read(&export(&old).1).unwrap();
        let rules = Rules {
            new_parts: Ok(()),
            missing_parts: Ok(()),
            new_materials: Ok(7),
            ground: vec![0],
        };
        let mut scene = export.clone();
        scene.materials = vec![Material {
            name: "grass".into(),
            color: [0.0, 1.0, 0.0, 1.0],
            both_sides: true,
            ..Material::default()
        }];
        let m = &mut scene.meshes[0];
        (m.name, m.node) = ("Field".into(), "Field".into());
        // laid down, as ground is: up is y in the file
        for p in m.parts.iter_mut() {
            p.positions.iter_mut().for_each(|p| p.swap(1, 2));
            p.normals.clear();
            p.coords.clear();
            p.colors.clear();
            p.material = Some("grass".into());
            p.material_index = Some(0);
        }
        let new = replace(&old, &Rig::default(), &export, &scene, &rules).unwrap();
        let all = surfaces(&new.palette.objects[0]).unwrap();
        assert_eq!(all.iter().map(|s| s.triangles.len()).sum::<usize>(), 3);
        assert_eq!(all[0].look.textures, [(0, 0x1111_0007)]);
        assert_eq!(all[0].look.stages, (0, SHADOWS, 1));
        assert_eq!(new.pictures.len(), 1);
        assert_eq!(new.pictures[0].rgba[..4], [0, 255, 0, 255]);
        assert!(new.notes[0].contains("Field is new"), "{:?}", new.notes);

        // what the model needs is said when a rule is against it
        let strict = Rules {
            new_materials: Err("its textures are in another file".into()),
            ..rules
        };
        let e = replace(&old, &Rig::default(), &export, &scene, &strict).unwrap_err();
        assert!(format!("{e:#}").contains("in another file"), "{e:#}");
    }

    #[test]
    fn missing_colours_are_noted() {
        let old = model();
        let export = Scene::read(&export(&old).1).unwrap();
        let mut scene = export.clone();
        scene.meshes[0].parts[0].colors.clear();
        let new = replace(&old, &Rig::default(), &export, &scene, &Rules::strict()).unwrap();
        assert!(new.notes[0].contains("Vertex Color"), "{:?}", new.notes);
    }

    /// `model` on a skeleton of two bones, with a shape that lifts its first point.
    fn rigged() -> (Palette, Rig, Scene) {
        let mut old = model();
        // a body has its normals beside its points
        let mut like = old.objects[0].clone();
        (like.interleaved, like.positions.width) = (true, 6);
        like.normals = None;
        (like.positions.stride, like.positions.data) = (12, vec![0; 12]);
        old.objects[0] = build(&like, &surfaces(&old.objects[0]).unwrap()).unwrap();
        let mut scene = Scene::read(&export(&old).1).unwrap();
        let joint = |name: &str, above: &[&str], up: f64| {
            let mut world = IDENTITY;
            world[1][3] = up;
            Joint {
                name: name.into(),
                above: above.iter().map(|a| a.to_string()).collect(),
                to_bone: invert(&world),
                world,
            }
        };
        scene.skeletons = vec![vec![joint("hips", &[], 0.0), joint("arm", &["hips"], 2.0)]];
        let m = &mut scene.meshes[0];
        m.skeleton = Some(0);
        for p in &mut m.parts {
            let bone = |p: &[f32; 3]| vec![(usize::from(p[1] > 1.0), 1.0)];
            p.weights = p.positions.iter().map(bone).collect();
            let up = |p: &[f32; 3]| [0.0, 0.0, if p[0] + p[1] == 0.0 { 1.0 } else { 0.0 }];
            p.shapes = vec![Shape {
                name: "shape 1".into(),
                positions: p.positions.iter().map(up).collect(),
                normals: Vec::new(),
            }];
        }
        let moved = Moved {
            target: Target::Points(0),
            width: 3,
            sudden: false,
            values: BTreeMap::new(),
        };
        let morph = Some(Morph {
            shapes: 2,
            moved: vec![moved],
        });
        (old, Rig { skin: None, morph }, scene)
    }

    /// A point with its bones and their weights.
    type Boned = ([f32; 3], Vec<(u16, u16)>);

    /// Each different point with its bones.
    fn bones(r: &Remodel) -> Vec<Boned> {
        let weights = r.skin.as_ref().unwrap().weights();
        let all = surfaces(&r.palette.objects[0]).unwrap();
        let corners = all.iter().flat_map(|s| s.triangles.iter().flatten());
        let mut out: Vec<_> = corners
            .map(|c| (c.position, weights[&c.tags[0]].clone()))
            .collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        out.dedup();
        out
    }

    #[test]
    fn a_body_keeps_its_bones_and_shapes() {
        let (old, rig, scene) = rigged();
        let new = replace(&old, &rig, &scene, &scene, &Rules::strict()).unwrap();
        assert!(new.notes.is_empty(), "{:?}", new.notes);
        assert!(new.palette.objects[0].interleaved);
        let all = bones(&new);
        assert_eq!(all.len(), 7);
        for (p, w) in &all {
            assert_eq!(w[..], [(u16::from(p[1] > 1.0), 256)], "{p:?}");
        }
        let morph = new.morph.unwrap();
        let points: Vec<_> = morph.moved.iter().filter(|m| m.width == 6).collect();
        assert_eq!((morph.shapes, points[0].values.len()), (2, 2));
        let scale = 1 << (new.palette.objects[0].positions.format & 0xF);
        for v in points[0].values.values() {
            assert_eq!(v[6 + 2] - v[2], scale);
        }
    }

    #[test]
    fn a_turned_skeleton_is_the_same_skeleton() {
        let (old, rig, scene) = rigged();
        let mut turned = scene.clone();
        // as Blender does it: the turn of the node above goes into the mesh and the bones
        let flip = |m: &Mat4| {
            let mut m = *m;
            (1..3).for_each(|r| m[r].iter_mut().for_each(|v| *v = -*v));
            m
        };
        for j in &mut turned.skeletons[0] {
            j.to_bone = invert(&flip(&invert(&j.to_bone)));
        }
        for p in &mut turned.meshes[0].parts {
            let shapes = p.shapes.iter_mut().flat_map(|s| s.positions.iter_mut());
            for v in p.positions.iter_mut().chain(&mut p.normals).chain(shapes) {
                (v[1], v[2]) = (-v[1], -v[2]);
            }
        }
        let new = replace(&old, &rig, &scene, &turned, &Rules::strict()).unwrap();
        assert!(new.notes.is_empty(), "{:?}", new.notes);
        let was = replace(&old, &rig, &scene, &scene, &Rules::strict()).unwrap();
        assert_eq!(bones(&new), bones(&was));
        assert_eq!(new.morph, was.morph);
    }

    #[test]
    fn other_skeletons_are_fitted_to_the_games() {
        let (old, rig, scene) = rigged();
        let change = |f: &dyn Fn(&mut Scene)| {
            let mut s = scene.clone();
            f(&mut s);
            replace(&old, &rig, &scene, &s, &Rules::strict())
        };
        let hips = |r: &Remodel| bones(r).iter().all(|(_, w)| w[..] == [(0, 256)]);

        // a bone the game doesn't have
        let new = change(&|s| s.skeletons[0][1].name = "tail".into()).unwrap();
        assert!(
            hips(&new) && new.notes[0].contains("tail to hips"),
            "{:?}",
            new.notes
        );

        // a bone in another place takes its points along
        let new = change(&|s| {
            let arm = &mut s.skeletons[0][1];
            arm.world[1][3] = 3.0;
            arm.to_bone = invert(&arm.world);
        })
        .unwrap();
        assert!(
            new.notes[0].contains("not where the game has them"),
            "{:?}",
            new.notes
        );
        assert!(bones(&new).iter().any(|(p, _)| p[1] == 1.5));

        let new = change(&|s| s.meshes[0].parts[0].weights.clear()).unwrap();
        assert!(new.notes[0].contains("have no bone"), "{:?}", new.notes);

        let new = change(&|s| s.meshes[0].parts.iter_mut().for_each(|p| p.shapes.clear()));
        let new = new.unwrap();
        assert!(new.notes[0].contains("no shape keys"), "{:?}", new.notes);
        assert_eq!(new.morph.unwrap().shapes, 2);

        let why = |r: Result<Remodel>| format!("{:#}", r.unwrap_err());
        let e = why(change(&|s| {
            for j in &mut s.skeletons[0] {
                j.name.insert(0, 'x');
                j.above.clear();
            }
        }));
        assert!(e.contains("other names than the game's"), "{e}");
        let e = why(change(&|s| s.meshes[0].skeleton = None));
        assert!(e.contains("moves with no bone"), "{e}");
    }
}
