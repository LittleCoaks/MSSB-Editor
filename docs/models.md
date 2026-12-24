# Models, animations and textures

This page covers replacing a model, a stadium's walls and ground, or a texture, and how
models and animations are exported. The last two sections describe how the files are
stored, for people who work on the code.

## Replacing 3D models

*Replace this model…* on a file's page and `mssbtool editor replace-model` put a
binary glTF file (`.glb`) in place of a model. Start from the model's own
download. In Blender's export settings, set Vertex Color to Active. The page has
the details under *How to make a replacement*.

- **Materials.** One with the original's name is drawn as the game draws it. One
  with a new name brings its own picture or colour.
- **Bones.** The game's animations move the bones by number, so the skeleton
  keeps its bones and their names. A point has up to four bones.
- **Expressions and grips** are shape keys, and keep their names. A hand's bat and
  ball are part of its model: they are shrunk to a point in the shapes without them.
- **A character is several files.** A match shows `model.dat` up close and
  `model_lod.dat` from farther away, such as the pitcher seen by the batter.
  Every colour gets a new model, and so do the other files with the same hand. The
  selection screens and the challenge map have models of their own.
- **Size.** Flat shading gives each triangle its own points, which makes a model
  several times larger. A match sets memory aside by the largest file of each
  kind (`crates/mssb-core/src/park_size.rs`), and a file that leaves too little is
  refused. With the original stadiums, a character's `model.dat` can be about
  355,000 bytes.

Models that glTF can't hold can't be replaced. The page says so on those.

## Replacing walls and ground

The walls and ground are a stadium's collision: the surfaces that the ball and the
players meet. They are separate from the model. A fence that is only in the model
doesn't stop the ball.

*Replace walls and ground…* on a stadium's page takes a binary glTF file, and
`mssbtool editor replace-collision` does the same. *Download walls and ground (.glb)*
gives the current collision as a glTF file with one mesh for each surface, and
`mssbtool editor collision` writes the same file. Use the same file as the model, or
a simpler one.

The name of each material says what the surface is. Other words in the name are
fine, so "brick wall" is a wall. When a name has more than one of these words, the
last one counts, so "grass wall" is a wall.

| Material name | Surface |
|---|---|
| grass, dirt, rough, water, rough terrain | Ground. Solid from above only. |
| wall | A fence. Players with the skill can climb it. |
| unclimbable wall | A fence that nobody can climb. |
| structure | Stands, roofs and everything behind the fence. A fair fly ball that lands on it is a home run. It doesn't stop fielders in fair ground, so use a wall for that. |
| foul pole, foul line | A fly ball that hits it is a home run. It is always fair. |
| pit | A hole. Ground, like the others above. |
| pit wall | The sides of a hole. A ball that rolls in is a ground-rule double, and a fair fly ball into it is a home run. |
| chain chomp hazard | Stops the ball, as a wall does. |
| no collision, nothing | Left out, so the ball goes through. |

Walls are solid on both sides, unless Backface Culling is on for the material in
Blender. Then only the front is solid. Ground is solid from above only. Foul ground
is worked out from where a surface is, not from its name.

A unit is a meter in Blender. The bases, the mound, the foul lines and the places
where fielders start can't be moved. The center fielder starts 76 units from home,
so put the fence well behind that. In fair ground, fielders walk through walls that
are less than 70 units from home. Runners walk through walls everywhere. A thrown ball
goes through walls for its first 20 frames, about a third of a second.

When the file is imported, the editor checks it for mistakes that show only in a
match. The checks follow the game's rules. The page lists the results under the
button, and the import still writes the file. The checks are:

- A wall in fair ground nearer than 72 units from home. Fielders walk through walls
  there that are nearer than 70.
- No ground at height 0 under a base, the mound or a fielder's starting place.
- A wall between home and one of those places, or closer than 4 units behind one.
- A hole or gap in the ground. The ball falls through it.
- Directions from home with no wall, so a ball can roll out of the park.
- Directions with no structure within 40 units behind the wall. A fly ball there is
  not a home run.

The checks run only when the game's own collision for that stadium passes them.
Minigame parks have no fence or whole field, so they are not checked.

The import refuses a file when a material name doesn't say a surface. The error lists
up to 12 of those names. It also refuses a file with no surfaces. A file with more
than 5,000 triangles gets a note, since the original parks have at most 4,074 and a
match may slow down. Materials left out are listed in the notes.

To see the result, turn on "collision" above the model.

Implementation: `crates/mssb-core/src/park_collision.rs`. The collision file format
is in `crates/mssb-core/src/collision.rs`.

## Replacing a texture

`replace-texture` (and *Replace with PNG…* on a file's Textures tab) re-encodes a PNG
in the record's own format, size, mip count and palette size. It writes the result
over the original bytes, so nothing else in the file moves.

A PNG of another size is resampled to fit. Palette formats get a median-cut palette
in the record's TLUT format. CMPR uses a small DXT1 encoder with 1-bit alpha. Writes
are capped at the room the table reserves for that record.

The whole entry then goes through the usual replace path (recompress, repoint,
backup), so *Restore original* undoes it.

**Any size.** Ticking "keep the PNG's size" on the Textures tab (or `resize=1` on the
replace route) gives the texture the image's own dimensions instead of resampling it.

`crates/mssb-core/src/rebase.rs` then rebuilds the texture table with new data
offsets. Mip levels are kept as far as the new size allows. Records that shared pixels
or a palette keep sharing them.

The section container is rebuilt around the table. Every section addresses its own
contents relative to its own start, so the sections after the table slide along,
32-byte aligned, and the header's slot order is kept. Models refer to textures by
index, so nothing else changes.

The longer file is appended to ZZZZ.dat and its descriptors repointed as for any
replacement. Files in the ARAM chunk (the character body models and texture sets) can
take more room too, within the limits under
[Character files that grow](editing.md#character-files-that-grow).

## Dolphin texture packs

Every texture can be exported under the name Dolphin gives it when dumping
(`crates/mssb-core/src/dolphin.rs`):
`tex1_<w>x<h>[_m]_<hash>[_<palette hash>]_<format>.png`.

- The hashes are XXH64 of the base level's raw GX bytes and of the palette.
- `_m` appears when the mip chain is loaded.
- The GX format number is at the end.

Checked against a real Dolphin dump of this game: 100 of 104 dumped names reproduce
exactly. The rest are textures the game composes at run time.

These exports use Dolphin names:

- *Dolphin texture pack* on a file's page, on a character, or on a stadium.
- *Zip with Dolphin names* on a file's page.

The folder exports go to `extracted/dolphin/<disc id>/` (`GYQE01` for the American
disc). That folder drops straight into Dolphin's `Load/Textures/` as a custom-texture
pack.

A single texture's *Download PNG* also saves under its Dolphin name. Edit the PNGs
(same or larger size), and Dolphin loads them in place of the originals. No ISO
change is needed.

## Playing animations

The model viewer plays animations. Pick a bank first. The list starts with the
sections of the file itself, then the character's standalone banks from the DOL
sub-file table. Then pick a sequence.

About a third of the game's sequences hold the rest pose for their whole length (24
tracks, 40 frames, nothing changing). `crates/mssb-core/src/anim.rs` leaves those out of the exports and the
picker. A bank offers only what actually plays, and the counts beside it are of those.

To join clips into one sequence, use *+ add to sequence*. A sequence can mix
animations from different banks, and *play sequence* plays them one after another.

## Exporting animations to Blender

The viewer's *Download* button takes the format: `.glb`, `.obj`, or `.dae (zip)`.
`.glb` and `.dae` carry the skeleton, the skin and the animations of the bank that is
selected. `.obj` has the geometry only, with no skeleton or animation, split into its
named parts.

The routes are `/api/entry/<id>/model/<sec>.glb?anim=<entry>:<section>`, and the same
query on the `.dae` route. The `.dae (zip)` download holds the COLLADA file and its
textures. COLLADA writes each sequence as an `<animation_clip>` over per-bone matrix
channels, and names its textures `<model>_tex<n>.png`. `mssbtool editor model --format
dae` writes these beside the file.

Animations run at 30 frames a second. **Set the Blender scene to 30 frames a second
before you import a .glb.** At Blender's own 24, its export moves the poses and changes
some lengths.

The game shows the half frames too, between the whole frames. The exports don't check
those. About one track in eight is more than a degree off on one of them.

The glTF and COLLADA exports add keys on whole frames where straight steps, or
Blender's way of blending rotations, would show something else by more than 0.001
radians or units. Bone poses read from the game's memory during a play in Dolphin match
the exported poses to single precision.

## Replacing an animation

Pick the animation in the 3D view, then use *Replace …* below it. It takes a glTF file
(`.glb`), and `mssbtool editor replace-animation` does the same. *Download the model with
these animations* gives the file to start from.

1. In Blender, set the frame rate to 30 fps before you import the download.
2. Pick the animation in the Action Editor, and change it in Pose Mode.
3. Export everything as glTF Binary (.glb), with the animation's name kept. Or export only
   that animation.

Each import takes one animation from the file. Several animations of a file are replaced one
after another.

- **Bones.** A bone you didn't move keeps the game's own keys. For the others, the import
  leaves out every key it can without moving the bone by more than 0.001 radians or units.
  Bones can't be added or renamed, and moving one in Edit Mode is refused.
- **Frame rate.** A file made at another rate is refused when its keys show it. When they
  don't, a different length does, and the message names Blender's setting.
- **Length.** A different length is refused unless *Allow another length* is ticked. The page
  says what the game is known to wait for in that file.
- **Contact and release.** The moment the bat meets the ball, or the ball leaves the hand, is
  stored in another file and stays where it was. The grips of the hands and the faces are
  shapes of the model, and when they switch isn't changed either.
- **Shared files.** Some characters share an animation file, and some files are on the disc
  twice. The page lists who else a change shows on, and copies change together.
- **Size.** A match sets memory aside by the largest file of each kind, so a file that
  grows past the largest costs up to nine times what it grew by. One that leaves too little is
  refused, with the number of bytes to cut. The page says how large the file can be. Fewer
  keys make it smaller. In a test with every
  kind of match animation at the limit, the heaviest teams and the largest stadium, about
  400 KB of memory was still free.

Animations that hold still for their whole length aren't in the exports, so they can't be
replaced. The same goes for nine files that the game never uses, which the editor's index cuts
short. The page says so on those.

Implementation: `crates/mssb-core/src/anim_import.rs` and `anim_write.rs`.

## What an exported model holds

`crates/mssb-core/src/c3.rs` parses Nintendo CharPipeline (C3) **GeoPalette** sections
(the `0x005BBC61` sections of a container). It follows roeming's MSSB-Export-Models.
The parser reads descriptors, display-object layouts, quantized position, normal and
UV arrays, display-state lists, and GX display-list primitives (quads, triangles,
strips, fans).

Every parseable section is exported in one of three forms:

- binary glTF, with its textures embedded. Texture indices in the display states
  index the container's texture table.
- COLLADA (`crates/mssb-core/src/dae.rs`), with the PNGs beside it.
- OBJ + MTL + PNGs.

The console draws a triangle whose corners run clockwise. These formats want the
opposite, so an export turns every triangle around.

**Compositing.** The display states carry no blend mode. Every draw in the game writes
the same `0x1111` word. So the compositing of a surface is read from its pixels, in
`crates/mssb-core/src/gx.rs`:

- A texture whose alpha is only ever 0 or 255 is a cutout.
- A texture with values in between is a gradient. It must not be alpha-tested into
  hard edges where it is a layer over something else. On a surface of its own, the
  gradient is part of how the console shaded the texture. Blending it turns solid
  scenery see-through.
- A texture with nothing solid anywhere in it is an overlay. So is one whose colour
  is flat while its alpha carries the picture. An overlay has no sensible threshold
  to test against, so it is blended wherever it is drawn. Wario Palace's stonework
  is a grey ramp whose alpha peaks at 182 and dips in the middle. Testing it at half
  kept only the near-black end, and hung black shapes over the palace.
- A solid texture that is mostly pure black is paint on a black ground. The console
  added it to what was underneath. The share of pure black separates these from an
  evenly dark surface.
- A draw whose own vertex colours carry alpha below 1 is faded, like the mown stripes
  on a field.

**Decals.** The game also paints markings, scuffs and lettering as extra draws. Each
lies exactly in the surface below it, and the game just obeys its own draw order. A
depth buffer cannot separate identical depths. `crates/mssb-core/src/c3.rs` records which
layer each one is.

All of that reaches the viewer as glTF material `extras` (`decal`, `blend`). The
viewer turns them into a polygon offset, additive blending, and drawing in the order of
the file. Without it, a stadium's infield comes out under black blobs, with the layers
tearing into each other.

**Masked layers.** Some draws use two textures, each on coordinates of its own. The
first is only a mask. The second is the picture seen through it. The emblem in Yoshi
Park's outfield and the grass around its bases are one grass picture seen through
different masks.

A texture stays bound until the file binds another, so such a draw may name only one
of the two. A glTF export has the two combined as the material's texture, for programs
that know nothing of this. It also holds both originals. `extras.maskedLayer` holds the
numbers of the `mask` and `picture` textures, and `TEXCOORD_1` places the picture. The
viewer uses the originals. COLLADA and OBJ have the combined texture only.

**Overlays.** Other draws lay a second texture over their own, again on coordinates of
its own. Examples are the shade on the stands in Mario Stadium and Peach's Garden, and
the dirt around Yoshi Park. The overlay's alpha says how much of it to use. It is mixed
with, added to, or subtracted from what is below. Some overlays have a third texture
that thins them out.

No single texture can stand for all this. A glTF's material shows only the lowest
one in other programs. `extras.overlay` describes the rest:

- `blend`: `mix`, `add` or `subtract`.
- `picture`, and `mask` if there is one. Each has its glTF `texture`, its `texCoord`
  set, and `alphaFromBrightness`.

The viewer draws them. COLLADA and OBJ leave the overlay out, though its picture is
among the exported textures.

glTF and COLLADA also carry the skeleton, the skin and the animation banks. See
[Animation banks and skins](#animation-banks-and-skins) below.

## Animation banks and skins

`ANIMBank` files (the 1,193 standalone `anim` entries and the ANIM sections inside
character packs) share the 0x007B7960 version word with actors.
`crates/mssb-core/src/anim.rs` documents the layout. The important findings:

- A keyframe setting holds a quaternion (4 x s16, 14 fraction bits) when `animType & 8`.
- It holds a translation (3 x s16, fraction bits from `quantizeInfo`) when
  `animType & 1`.
- Tracks are keyed by bone id. All the bones with an id follow the first track that
  has it.
- The animation *replaces* the bone's rest rotation.

The skin section (`sHdr`) maps ranges of the body's interleaved position array to
bones, by their pre-order index in the actor's tree. Its source vertices equal the rest
pose, so it exports as ordinary glTF skinning.

The game smooths most tracks between their keys. Rotations use squad
(slerps between slerps), and the rest use Bezier or Hermite curves. Tangents are stored
beside the keys. `crates/mssb-core/src/anim_curve.rs` is a port of the decomp's
`animPipe.c`, in the same single precision.

The lists that bend the body tile its vertices in runs, but the runs do not quite meet.
One to three vertices fall between each pair (Peach: 20 of the 912 she draws). Those
vertices are real, drawn vertices. Binding them to bone 0 (the root) left them in the
bind pose, and then tore them across the screen once an animation moved it. Each one
sits within a few hundredths of the model's height of a vertex that the run beside it
covers. The export gives such a vertex that vertex's bones. Over five characters and
forty animation frames, that takes the worst drift from 190% of the model's height down
to none at all.

Hands, gloves and bats are separate models. They are per-slot items in the master
table, or extra sections in menu packs, and are modelled from the wrist along +X. Every
rig shares the same arm ids (16..20 left, 22..26 right). The character faces +Z, so
bone 19 at +X is its left hand. The viewer hangs them from wrist bones 19 and 25. Each
wrist can show a hand, a glove or a bat, and they follow the animation.
