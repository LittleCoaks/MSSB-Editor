# The interface

This page describes each page of the editor and what it offers. You browse by what a
thing is, and never need to know which file it is in:

- **Home**: a tile for each kind of thing, and a shortcut to every character
  and stadium.
- **Characters**, **Stadiums**, **Objects** (balls, items and other models),
  **Pictures** (every texture, filtered by owner, with multi-select download),
  **Music**, **Sounds**, **Text** (searchable), **Movies** and **Game values**:
  a gallery or list of each kind. A character's page has its model,
  animations, colours, voices, stats and files together. A stadium's has the
  park, its props and how the ball bounces there.
- **All files**: every indexed file, as a folder tree under the decomp's names,
  or as a list. The technical view adds ids, offsets, sizes and sorting. The
  archive map is described below. Add a file... (where the game takes added
  files) puts a file of your own in the game, for your C code to load.
- **A file's page**: what the file holds (model, pictures, sound, text or
  numbers), Download raw file, Replace, Make a copy, Restore original, and
  *Used by*: the tables that load the file and the functions that load them,
  linked to mssb-dtk. Offsets, sections, the hex view and the Data view are
  under Details.
- **Search** (top bar, or Ctrl+K): finds things by name, and files by path,
  id (`#91`), offset (`0x9504800`) or symbol.
- **Changes** (top bar, once something is changed): everything that differs
  from the original game, each with Restore, and Restore everything.
- **Undo and Redo** (top bar, Ctrl+Z and Ctrl+Y): take back saved edits one at a
  time, also Restore everything and changes to added files. They last until the
  editor is closed or another game is opened. A file that another program changed
  after the edit is left as it is.
- **Game and settings**: choose a disc image, an extracted folder or a decomp
  folder, prepare it for editing, set the emulator that Play starts (Dolphin or
  Rio), and check for updates.

The archive map in **All files** is a strip of ZZZZ.dat with every file drawn
to scale and coloured by kind, gaps dark. Hovering names a block, clicking
opens it, and archive order lists the files as they sit in the archive with
the unindexed gaps as rows, which is how a leftover such as the Utada song
shows up next to the files it was packed with.

What is still to do is kept in [TODO.md](../TODO.md).

## A file's page

The tabs appear only for what the file holds:

- **3D model**: a textured 3D view. Drag to orbit, and use the mouse to zoom and pan. W, A, S
  and D fly the camera and its pivot together, so it can go inside the stands. The arrow keys
  turn on the spot, for when the pivot is behind you. It can also draw the wireframe.
- **Textures**: every decoded picture. Click one for its full size.
- **Audio**: a player for each sound.
- Others, such as **Text**, **Songs**, **Stats** and **Movie**, when the file has them.

Details has the descriptor, the code that refers to the file, the container's sections and
a paged hex view. Buttons download the file, or extract it with its pictures, sounds and
models into the [exports folder](development.md#folders-and-settings).

## The Characters page

This page lists the game's 32 characters (`crates/mssb-core/src/roster.rs`, `/api/roster`).
The game has 54 slots, and the page puts them under the 32 character ids the game itself
uses, so the five Toads are one entry with five colours. Each character shows:

- its model: the slot's pack, the low-detail copy and the ARAM body, with a colour dropdown
  that draws it with another slot's texture set
- its hands, gloves and bat
- the 17 animation banks, by their development file names and what they animate. Click one to
  play its animations on the model
- the voice group, with a play button and WAV download per clip
- every file the tables tie to the character

*Download everything* writes the model as glTF and COLLADA with all animations, as OBJ, the
textures per colour and the voice clips under `extracted/characters/<name>/`.

### Where the bat is

There is no bat file. Every hand container carries, after its GeoPalette, a section with
version word 0x40001 holding complete vertex sets for the hand
(`crates/mssb-core/src/handpose.rs`):

- The batting hands (`L/R_hand07`, 556 triangles) model the bat as triangles collapsed onto
  the palm. Two of their twelve poses pull it out into a 1.8-unit bat gripped in the fist.
- The simpler `L/R_hand00` hands have three poses: open, holding the bat, and hidden.
- Goomba, Paragoomba and Petey have no hands. They have the bat itself in their hand slots.

The animation event tracks (sub-items 4..6 of each slot, codes 0x64xx) choose the pose per
frame. The viewer's bat choice applies the bat pose (`pose=` on the `.glb`, `.dae` and `.obj`
routes).

## The Stadiums page

This page (`crates/mssb-core/src/stadiums.rs`, `/api/stadiums`) lists the seven parks of the
DOL's `StadiumFiles` table. The table has 21 descriptors, three per stadium, in this order:
Mario Stadium, Bowser Castle, Wario Palace, Yoshi Park, Peach's Garden, DK Jungle, Toy Field.
A stadium with fewer files repeats one file across its slots.

The versions of a park are labelled day or night from the sky's texture. Mario Stadium has
two day files and a night one. Bowser Castle has two dark files and a daylight practice field.
What separates two day files is still unknown.

### What the 3D view draws

The view draws every model section of a file together (`/api/entry/<id>/model/all.glb`, or
`all.dae`):

- the park
- its sky dome, drawn inside-out so the camera can look through it
- the sun's glare, a mesh named 加算光 ("additive light"), blended additively

The night look is part of the geometry. Every stadium mesh carries per-vertex colours (GX
RGB565, RGB8 or RGBA4 arrays, exported as glTF `COLOR_0`), and the night file's average about
half the day file's. The shadows and lighting are in them. The skeleton sections only differ
in object positions.

A park with several skeletons pairs its actors with its GeoPalettes in order: the park's,
then the sky's. Two field packs (Wario Palace, Toy Field) are GeoPalettes with a version word
of 0.

### Objects

Each park's prop pack (game.rel's `StadiumPropFiles` table) is drawn into the scene one model
at a time, rigged, each looping its own animation (the *animated* toggle):

- Scenery that the pack's actors place themselves: waves, river, smoke.
- Props wherever game.rel's placement tables stand a copy
  (`crates/mssb-core/src/placement.rs`): Mario Stadium's five palms, Bowser Castle's six
  Thwomps and star panels, Wario Palace's Chain Chomps, sandstorms, bench plants and sand
  stars. Mario Stadium's day and night makes of the boat and palm follow the shown file's sky.

Props the game only moves from code have no resting place and are left out of the scene:
Piranha Plants, Peach's blocks, barrels, the Klaptrap, Toy Field's panels. Picking the pack
shows every object on its own, with only that object's animations on offer. A bank belongs to
the model whose skeleton it moves, and the backend drops a bank asked for on any other. The
props' banks use animType 0x2B (scale + rotation + translation, see
`crates/mssb-core/src/anim.rs`).

### Walls and ground

*Collision* above the model draws the walls and ground as see-through panels coloured by
surface, with a legend. It is off until asked for. To replace them, see
[Replacing walls and ground](models.md#replacing-walls-and-ground). How they are stored is in
[File formats](formats.md#collision).

## The Data view

A file that nothing decodes opens in the Data view. It shows the bytes in rows
of a stride guessed from where they repeat (usually a table's record size,
`crates/mssb-core/src/structview.rs`). Each 4-byte column is read as floats when
nearly every row parses as one, else as shorts, else as bytes. The stride and
the reading can be changed by hand.

A ZZZZ.dat file that does decode also has the Data view, as a Data button under
Details. The view is for looking at the files nothing decodes yet (the camera
sets, the hand-pose event sets) rather than an answer about them.
