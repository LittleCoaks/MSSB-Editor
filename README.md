# MSSB Editor

Browse, view and extract the assets packed inside `ZZZZ.dat`, the 450 MB
archive that holds nearly all of Mario Superstar Baseball's data, with editing
and custom-music support on the roadmap. Every release of the game works: the
American (GYQE01), European (GYQP01) and Japanese (GYQJ01) discs and both
kiosk demos - see [Versions of the game](#versions-of-the-game). Pure Python
3.10+; the only optional dependency is pywebview for the desktop window.

The archive has **no table of contents**. Most assets are described by a
16-byte descriptor baked into `main.dol` or one of the RELs; this tool finds
those descriptors, verifies them against the archive, then fills the remaining
gaps with two scans borrowed from roeming's
[MssbAssetDecompressor](https://github.com/roeming/MssbAssetDecompressor)
(`AdGCForm` sound banks and a brute-force LZSS probe) and builds the index the
game never shipped. Community file names come from that repo and from
[MSSB-Export-Models](https://github.com/roeming/MSSB-Export-Models), which
also documents the C3 model format and can export character models to OBJ.
See [Format notes](#format-notes) below.

## The interface

The UI is a Svelte + TypeScript app in `frontend/`, built into
`zzzzdat/ui/dist` (checked in, so nothing but Python is needed to run it).
It is organised for people who are not reverse engineers:

- **Home** - game status in plain words and the three things people come for:
  browse assets, change the music, movies & sounds.
- **Browse assets** - every indexed file in one table with its offsets, sizes,
  kind and the executable references it is loaded from, sortable and
  filterable. The catalog narrows it: *Characters*, *Stadiums*, *Menus & UI*,
  *Props*, *Movies*, *Music*, *Sounds*, *Everything else* and *Unused data*,
  built from the community names, the model names inside the files and the
  executable tables they are loaded from, then a second list for the group
  within it (one character, one park). The detail panel has a 3D model tab,
  texture gallery (with *Replace with PNG* on an extracted game), audio
  player, details and hex.
- **Audio** - two sub-tabs. *Music*: a three-step replace flow (pick a song,
  choose the track, install) with the original always restorable. *Sound
  effects*: every MusyX group (game sounds, then the 32 characters' voices)
  down the side, and the picked group as one compact list - a row per sound
  effect or per sample, a filter, and a single shared player (`/api/sounds`,
  `SoundList.svelte`; a sound group's *Audio* tab in Browse assets is the
  same list).
- **Game** - drop / browse / explore to pick the ISO or folder, extract for editing.

To work on the UI:

```bash
cd frontend
npm install
npm run dev        # Vite dev server with hot reload, proxying /api to the Python server on 8420
npm run build      # writes zzzzdat/ui/dist (commit the result)
npm run check      # svelte-check / tsc
```

**Browse assets** also carries an archive map: a strip of ZZZZ.dat with every
file drawn to scale and coloured by kind, gaps dark. Hovering names a block,
clicking opens it, and the "archive order" tick lists the files in the order
they sit in the archive with the unindexed gaps as rows, which is how a
leftover such as the Utada song shows up next to the files it was packed
with. A file's Details tab links to its neighbours in the archive.

What is still to do is kept in [TODO.md](TODO.md).

## Setup: choosing the game

The editor needs your copy of the game, chosen once on the **Game** page (or
with `python -m zzzzdat game <path>`), and saved in `config.json` next to the
program. Any of these works:

- a **.iso / .gcm image** - drag it onto the Game page (desktop window), use
  *Browse for ISO...*, pick it in the in-page file explorer, or type the path.
  Everything can be viewed straight out of the image; nothing is extracted.
- an **extracted folder** - Dolphin's *Extract Files* layout (`files/` and
  `sys/` side by side, or the `files/` folder itself) or a GameCube Rebuilder
  root (`&&systemdata/`). This is the writable form: custom music, file and
  texture replacement and character cloning write into it.
- an **mssb-mods checkout** - the game rebuilt from the decomp's C source.
  See below.

Viewing works from both; editing needs the folder. When an ISO is selected the
Game page offers to extract it (all 1.4 GB, or just `sys/` + `snd/` for music)
to `<iso name> (extracted)` beside the image, and pairs the two so the image
stays the read source while the folder takes the writes. The decomp repo is
not required: the index ships with the program, and a rebuild decompresses the
RELs out of `aaaa.dat` itself (symbol names are only added when the decomp repo
is present as a sibling `MSSB Decomp` folder or via `MSSB_DECOMP`).

Drag-and-drop of paths and the native Browse dialogs work in the desktop
window; a plain browser tab cannot see dropped file paths, so it gets the
in-page explorer instead.

## Versions of the game

The disc's six-character id names the build; both kiosk demos call themselves
`RELSAB`, so they are told apart by the country code in `bi2.bin`:

| id | key | what it is |
| --- | --- | --- |
| `GYQE01` | `GYQE01` | Mario Superstar Baseball (USA) |
| `GYQP01` | `GYQP01` | Mario Superstar Baseball (Europe) |
| `GYQJ01` | `GYQJ01` | Super Mario Stadium: Miracle Baseball (Japan) |
| `RELSAB` | `RELSAB-US` | the US/EU kiosk demo (157 MB archive) |
| `RELSAB` | `RELSAB-JP` | the Japanese kiosk demo |

They are all the same engine: the same archive format, the same descriptor
tables, the same 54 character slots. What differs is *where* those tables sit
in `main.dol`, because the code around them is a different size in each
region. Nothing is written down per version - `zzzzdat/layout.py` finds the
tables in whatever DOL it is given (the RELs' descriptors in `aaaa.dat`, the
ARAM chunk and the character sub-file table, the master, stadium and MusyX
tables, the streamed-music table, and the small slot/glove/event tables, which
hold the same values everywhere and so can simply be searched for). Run

```bash
python -m zzzzdat tables
```

to see what it found for the game you have selected.

Only the American disc ships with an index, because it is the one the index
in this repository was built from; point the editor at any other build and the
Game page offers to build that build's index once (a few minutes; the demos
take about two). It is kept in the data folder as `index/<key>.json` and
reused from then on.

Two things are American-only, and degrade quietly elsewhere:

- **Community asset names.** `index/known_names.json` is a list of offsets in
  the US `ZZZZ.dat`, which mean nothing in another build, so those entries are
  named from their contents instead (embedded `.gpc` model names, the
  character tables) rather than "First Found Mario".
- **Decomp symbol names.** The decomp is of the US build, so on the others
  entries are grouped by the descriptor table they sit in rather than by
  symbol.

## Usage

```bash
cd "MSSB Editor"
pip install pywebview              # optional: needed for the desktop window
python -m zzzzdat                  # desktop window (same as `python -m zzzzdat app`)
python -m zzzzdat serve            # or the web UI in your browser at http://127.0.0.1:8420/
python -m zzzzdat list             # all entries
python -m zzzzdat list --kind textures --module menus
python -m zzzzdat info 8           # sections, textures, references
python -m zzzzdat hexdump 8 --offset 0x48f40 --length 0x80
python -m zzzzdat extract 8 --png  # -> extracted/0008_06cfd000_dol_StadiumFiles.bin (+ PNGs)
python -m zzzzdat extract-all --png
python -m zzzzdat textures 8       # only the PNGs
python -m zzzzdat wav 10005        # decode audio to WAV (disc music, or DSP streams inside an entry)
python -m zzzzdat extract 89 --wav
python -m zzzzdat model 893 --format all    # glTF (.glb), COLLADA (.dae) and OBJ+MTL+PNG of "First Found Mario"
python -m zzzzdat extract-all --model glb
python -m zzzzdat soundfont 32     # the instrument bank as a SoundFont 2 bank (.sf2)
python -m zzzzdat layout           # coverage map of the archive
python -m zzzzdat index            # rebuild this game's index (~3 min; --no-scan for ~40 s)
python -m zzzzdat tables           # where this build keeps its descriptor tables
```

Extracted files land in `extracted/` (git-ignored). Names are
`<id>_<archive offset>_<embedded name>_<module>_<symbol>.<ext>` so an entry can
always be traced back to the code that loads it. The embedded name (e.g.
`stadium0`, `packun`, `taru_clash`) comes from `.gpc`/`.tpl` strings the game
left inside the files; about half the entries carry one. An extraction that
asks for something decoded also writes the entry's own bytes, except for a
MusyX group: its `.grp` says nothing the WAVs and the SoundFont do not, so it
is left out (`--raw` and the "Raw file" download still write it).

The web UI lists every entry with filters and sorting, and shows per entry:
the descriptor, which executables reference it, the container's sections,
every decoded texture (click for full size), a model tab with a textured 3D
viewer (three.js, orbit/zoom/pan, W/A/S/D to fly the camera and its pivot
together so it can go inside the stands, arrow keys to turn on the spot -
dragging orbits the pivot, which is useless once the pivot is behind you -
wireframe), an audio tab with an in-page
player for each stream, a paged hex viewer, and buttons to download or extract
(with PNGs / WAVs / models) into `extracted/`.

## What ships, what is generated

The program never carries game data. The repository and the built binary
contain only the index (offsets, sizes, names) and the UI. Everything visual is
produced from the user's own copy after a game is selected:

- thumbnails are made the first time a page asks for one and kept in
  `cache/<game>/thumbs/` (only the Characters and Stadiums lists show them, so
  it is a few dozen images; a replaced entry's thumbnail is rebuilt, and
  `zzzzdat thumbs` fills the whole cache up front if you want it warm);
- full-size textures, WAVs and models are decoded on demand into `cache/`.

`cache/` can be deleted at any time.

### An mssb-mods checkout

[mssb-mods](https://github.com/ProjectRio/mssb-mods) builds the game from the
decomp's C source. `python build.py --disc <image>` in it extracts the game's
data into `assets/`: the files of ZZZZ.dat decompressed, under mssb-dtk's
names, and the disc's music. Its build packs every file that differs from the
disc back into ZZZZ.dat and rewrites the records that point at it.

Pick the checkout's root folder and the editor reads the files from
`assets/`. A replaced file or texture is written to `assets/<path>`, and that
is the whole edit: run `python build.py` in the checkout to put it in the ISO.
A file is *replaced* when its contents differ from what the disc held
(`orig/GYQE01/assets.sha1`); before the first change the editor keeps the
original in `orig/GYQE01/editor_backup/` for *Restore*. A file in the ARAM
chunk can't grow, since the game loads the chunk whole, and the editor refuses
a replacement that would not fit, as the build would.

**Build** (top right) runs `python build.py` in the checkout and shows its
output; the packaged editor uses the Python on PATH. **Play** then starts the
built ISO.

Changes to the game's code (character clones, table edits) belong in the
checkout's C source, so the editor doesn't make them there. The files no
record points at stay inside ZZZZ.dat: the editor lists them only when it can
read the disc image the checkout was extracted from (`orig/GYQE01/disc_path.txt`,
an .iso or .gcm), and can't change them.

### Play

**Play** (top right) starts the game in Dolphin or Project Rio (a Dolphin
fork; both take `-e <game>`): an mssb-mods checkout's built ISO, a disc image
as it is, or an extracted folder through its `sys/main.dol`, which Dolphin
boots as the whole extracted game, so edits to a folder can be tried without
making an ISO. Rio and Dolphin are found where they usually install; another
path is set on the Game page and kept in `config.json` as `"dolphin"`.

## Editing: replacing files

With ZZZZ.dat and aaaa.dat in the game folder (*Prepare for editing* on the
Game page, or `python -m zzzzdat dump --only ZZZZ.dat,aaaa.dat`) any indexed
entry can be replaced with new raw contents, from the Details tab of an asset
or from the command line:

```bash
python -m zzzzdat replace 893 my_mario_pack.bin   # entry id + file with the raw (decompressed) contents
python -m zzzzdat modified                        # what has been replaced
python -m zzzzdat restore-entry 893               # undo
```

`zzzzdat/edit.py` compresses the data with the entry's original LZSS settings
(`zzzzdat/lzss.py` now has an encoder; it packs ~3% tighter than the game's
own files and round-trips exactly), writes it in place when it fits the old
0x800-aligned slot and otherwise appends it to ZZZZ.dat, then repoints every
descriptor that references the entry: in `main.dol` directly (including the
ARAM-relative master character table), or inside a REL by decompressing it out
of `aaaa.dat`, patching, recompressing and updating the REL's own descriptor.
The first change to an entry backs up its bytes and descriptors (and the
stock REL slot) under `<files>/_mssb_editor_backup/`; `restore` puts
everything back byte-for-byte. `overrides.json` there tells the index where
replaced entries now live.

This is the raw layer that texture and model replacement will build on: for
now the replacement file must already be in the game's own format (for
example a "Raw file" download edited in a hex editor). The approach follows
DrSeil's character-cloning work
([mssb-dtk, feat/character-cloning-texture-decoupling](https://github.com/DrSeil/mssb-dtk/tree/feat/character-cloning-texture-decoupling)),
which also proved in-game that repointed descriptors and appended data work
with no code patches.

### Character tables

`zzzzdat/chars.py` names the two DOL tables that define the 54 playable
character slots: the **sub-files table** at `0x800F1D78` (54 slots x 19
tracks: model, low-detail model, 17 animation banks; colour variants point at the
same files as their base slot) and the **master descriptors** at
`0x800EFD38` (516 entries, offsets relative to the 0x1A15E800 ARAM chunk:
the 33 distinct body models, 21 texture sets for the colour-variant slots,
then per slot right/left hand, bat, alternate bat, three grip poses, and the
rig), plus the **slot table** at `0x800F73B8` (54 x u16, `model << 8 |
textureSet`, 0xFF = the model's own textures), which is what makes a colour
variant: the same body model drawn with another texture set. The slot order
is the game's roster order, confirmed from the model names inside each
slot's pack and the community's "First Found" names. DrSeil's guide first
documented the tables but lists the slots in another order. The **hand table** at `0x800F5D98` holds six descriptors per slot (hands with
the batting event track, gloves, hands with the pitching track), reached
through the per-slot u16 table at `0x800EEAAC` (slot x 6); the u16 table at
`0x800EEB18` gives each character one of the 29 **hand-pose event sets**
(master items 486+, mirrored at `0x800F71D8`), -1 for Boo, King Boo, Shy Guy
and Petey. Both those tables were once thought to be sound. The per-slot
sub-items 4..6 and the shared sets share one record layout: a count, then
entries of (total frames, key count, flags, (code, frame) pairs); a code's
high byte is a channel (0x64 = hand pose) and the frame word's high byte
marks the moment: 0x80 bat contact (mid-swing on nearly every swing), 0x50
pitch release, 0x40 the catch, 0x60 follow-through, 0x20 the last frame. debug.rel keeps the development file names of every
sub-file (`char/ninNN/model0.dat`, `model1.dat`, `motb.dat` ... `motpm.dat`),
which is where the bank names in the UI come from. game.rel's two data
tables are the preset team rosters (12 x 1440 bytes, copied to
`inMemRoster`) and 18 camera keyframe sets loaded into `g_Camera`. The catalog
uses these tables to name assets ("Toad (blue) - textures (ARAM)", "Bowser -
pitching hand-pose track") and groups every slot, variants included. A character
model's viewer has a colour-variant selector that draws it with a variant
slot's texture set (the `variant=` query of the `.glb` route).

### The Characters page

The **Characters** page lists the game's 32 characters (`zzzzdat/roster.py`,
`/api/roster`): the 54 slots folded onto the 32 character ids the game itself
uses, so the five Toads are one entry with five colours. Each character shows
its model (the slot's pack, the low-detail copy and the ARAM body), a colour
dropdown that redraws it with a variant slot's texture set, its hands and
gloves, the bat (see below), the 17 animation banks labelled by their
development file names and what they animate (click one to play its
animations on the model), the voice group with a play button and WAV download
per clip, and every file the tables tie to the character. "Export everything"
writes the model as glTF and COLLADA with all animations, OBJ, textures per
colour and the voice clips under `extracted/characters/<name>/`.

**Where the bat is.** There is no bat file. Every hand container carries,
after its GeoPalette, a section with version word 0x40001 holding complete
vertex sets for the hand (`zzzzdat/handpose.py`): the batting hands
(`L/R_hand07`, 556 triangles) model the bat as triangles collapsed onto the
palm, and two of their twelve poses pull it out into a 1.8-unit bat gripped
in the fist; the simpler `L/R_hand00` hands have three poses (open, holding
the bat, hidden). The animation event tracks (sub-items 4..6 of each slot,
codes 0x64xx) choose the pose per frame. Goomba, Paragoomba and Petey, who
have no hands, have the bat itself in their hand slots. The viewer's "with
bat" attachment and the "with bat" equipment chips on the Characters page
apply the bat pose (`pose=` on the `.glb`/`.dae`/`.obj` routes).

### The Stadiums page

The **Stadiums** page (`zzzzdat/stadiums.py`, `/api/stadiums`) lists the seven
parks from the DOL's `StadiumFiles` table (21 descriptors, three per stadium
in table order: Mario Stadium, Bowser Castle, Wario Palace, Yoshi Park,
Peach's Garden, DK Jungle, Toy Field; a stadium with fewer files repeats one
file across its slots). The viewer draws every model section of a file
together (`/api/entry/<id>/model/all.glb`, or `all.dae`): the park, its sky dome drawn
inside-out so the camera can look through it, and the sun-glare billboard
(a mesh named 加算光, "additive light") blended additively. Each park's prop
pack (game.rel's `StadiumPropFiles` table) is drawn into the scene one model
at a time, rigged, each looping its own animation (*animated* toggle):
scenery the pack's actors place themselves (waves, river, smoke), and the
instanced props wherever game.rel's placement tables stand a copy
(`zzzzdat/placement.py`: Mario Stadium's five palms, Bowser Castle's six
Thwomps and star panels, Wario Palace's Chain Chomps, sandstorms, bench
plants and sand stars; Mario Stadium's day and night makes of the boat and
palm follow the shown file's sky). Props the game only moves from code
(Piranha Plants, Peach's blocks, barrels, the Klaptrap, Toy Field's panels)
have no resting place and are left out of the scene; picking the pack shows
every object on its own, with only that object's animations on offer (a
bank is bound to the model whose skeleton it moves, and the server drops a
bank asked for on any other). The props' banks use animType 0x2B (scale +
rotation + translation, see `anim.py`). The variants are labelled day or night from the sky dome's
texture (Mario Stadium: two day files and a night one; Bowser Castle: two
dark files and a daylight practice field); what separates two day files is
still unknown. The night look is baked into the geometry: every stadium mesh
carries per-vertex colours (GX RGB565/RGB8/RGBA4 arrays, now exported as
glTF COLOR_0), and the night file's average about half the day file's, which
is where the shadows and lighting live; the skeleton sections only differ in
object positions. The collision overlay is off until asked for. Each pack also has a collision mesh
(`zzzzdat/collision.py`): a
`00 NN 43 00` section of NN records, each a run of GX-style primitives
(u16 kind, u16 n: kind 1 = triangle strip of n triangles, kind 0 = triangle
list of n triangles) whose points are (x, y, z, u16 surface tag, u16 0). The
viewer's "collision" tick draws it as translucent panels coloured by surface
type with a legend. The types are game.rel's `BALL_COLLISION_TYPE`
(`collision_primitives.h` in the decomp): 1 grass, 2 wall, 3 structure, 4
foul line, 5 unclimbable wall, 6 dirt, 7 pit wall, 8 pit, 9 rough terrain, 10
water, 11 Chain Chomp hazard, with bit 0x80 marking foul territory; the game
reads the type from the newest vertex of the triangle the ball hit. Finding it also fixed the posing of packs
with several skeletons: actors pair with GeoPalettes in order (the park's,
then the sky's), not by nearest-preceding section, which had posed the park
with the sky's transform. Two field packs (Wario Palace, Toy Field) are GeoPalettes with a
version word of 0, which the parser now accepts; before that they rendered
as an empty sky.

### Character cloning

The **Characters** page (folded away under "Slot cloning") and
`clone-character SOURCE TARGET` make one
roster slot play as another character, following DrSeil's verified recipe:
the slot's 19 sub-file descriptors, seven sub-items and rig in the master
table, its glove index and its slot-table entry (body model and texture
set) are rewritten to describe the source, so cloning a colour variant gives
the recolour too. By default the 19 sub-files are copied to the end of
ZZZZ.dat so the clone can be retextured on its own, and the rig is copied in
place inside the ARAM chunk when the source fits the target's span (the
chunk is packed tightly and loaded whole, so it cannot grow); the body
model is copied in place as well when the target's own model has no other
user and the source has no recolour, otherwise the clone shares the
source's model through the slot table. Sub-items are shared. `--share`
writes no data at all. The index shows the
copies under the target character; `restore-character` puts every table and
in-place byte back exactly. See `zzzzdat/clone.py`.

## Custom music

The [MSSB-Custom-Music](https://github.com/LittleCoaks/MSSB-Custom-Music)
tool is merged in as `zzzzdat/music/` (its encoder, resampler, DOL
stream-table reader and installer, unchanged apart from imports; its self-test
runs with `python -m zzzzdat.music.selftest`). It needs a **writable game
dump** with `snd/my_snd_h` and `sys/main.dol`:

```bash
python -m zzzzdat game "D:\games\Mario Superstar Baseball.iso"   # or an extracted folder
python -m zzzzdat dump --only snd/      # extracts snd/ and sys/ beside the ISO (~180 MB) and pairs them
python -m zzzzdat dump                  # or the whole disc (1.4 GB), the folder Dolphin can boot
python -m zzzzdat music list
python -m zzzzdat music install song.mp3 --track mario_01_h.adp
python -m zzzzdat music restore --track mario_01_h.adp
python -m zzzzdat music --root "D:\dumps\GYQE01\files" list   # another dump (also sets the game)
```

Any audio the decoders can open (wav always; mp3/flac/ogg with
`pip install miniaudio`, more with ffmpeg on PATH) is conformed to 48 kHz
16-bit stereo, encoded to DTK ADPCM (bit-exact decoder, encoder within 0.03 dB
of Nintendo's `trkmake`), padded with silence to the stock length so the
console never streams past the end, and written over the track after backing
up the original once. When the length differs from the DOL's stream table it
prints the two Gecko writes that repoint it. `pip install numpy` makes
encoding about 30x faster.

The **Audio** page's *Music* tab does the same with a file drop zone, progress
bar, a player for every track, and restore buttons.

## Models

`zzzzdat/c3.py` parses Nintendo CharPipeline (C3) **GeoPalette** sections
(the `0x005BBC61` sections of a container) following roeming's
MSSB-Export-Models: descriptors, display-object layouts, quantized
position/normal/UV arrays, display-state lists and GX display-list primitives
(quads, triangles, strips, fans). Every parseable section is exported as a
binary glTF with its textures embedded (texture indices in the display states
index the container's texture table), as COLLADA (`zzzzdat/dae.py`) with the
PNGs beside it, or as OBJ + MTL + PNGs.

**Compositing.** The display states carry no blend mode - every draw in the game
writes the same `0x1111` word - so how a surface wants compositing is read off
the data instead (`gx.composite_kind`): a texture whose alpha is only ever 0 or
255 is a cutout; one with values in between is a gradient that must not be
alpha-tested into hard edges *where it is a layer over something else* (on a
surface of its own that gradient is part of how the console shaded the
texture, and blending it turns solid scenery see-through); one with nothing
solid anywhere in it, or whose colour is flat while its alpha carries the
picture, is an overlay with no sensible threshold to test against and is
blended wherever it is drawn (Wario Palace's stonework is a grey ramp whose
alpha peaks at 182 and dips in the middle, and testing it at half kept only
the near-black end and hung black shapes over the palace); and a solid one
that is mostly *pure* black is
paint on a black ground, which the console added to what was underneath (the
share of pure black rather than overall darkness is what separates those from an
evenly dark surface). A draw whose own vertex colours carry alpha below 1 is
faded, like the mown stripes on a field. The game also paints markings, scuffs
and lettering as extra draws lying exactly in the surface below them and just
obeys its own draw order; a depth buffer cannot separate identical depths, so
`c3.decal_levels` records which layer each one is. All of that reaches the
viewer as glTF material `extras` (`decal`, `blend`), which it turns into a
polygon offset, a render order and additive blending. Without it a stadium's
infield comes out under black blobs with the layers tearing into each other.

glTF and COLLADA also carry the skeleton, the skin and the animation banks (see
below); OBJ is geometry only, so it comes out in the bind pose split into its
named parts.

## Audio

Two ADPCM flavours are decoded to WAV on the fly (`zzzzdat/dsp.py`):

- **Disc music** - the 17 `snd/my_snd_h/*.adp` files are GameCube DTK
  streams (48 kHz stereo, 32-byte frames, XA coefficients, arithmetic as in
  vgmstream's `ngc_dtk_decoder.c`). They are listed as entries 10000+ with
  archive `disc`, read straight from the ISO.
- **DSP-ADPCM** - any standard 0x60-byte DSPADPCM header found inside an
  entry becomes an audio stream. So far exactly one exists: the 288 s, 32 kHz
  mono stream inside the `AdGCForm` file at 0x8F2E808 (entry 89). It is not a
  sound bank: it is a complete, unlooped, fade-out master of **"Letters" by
  Hikaru Utada** (Deep River, 2002), identified by ear. Nothing in the game
  references it; it sits between two referenced files (`p_machine00.gpc` and
  `chain.gpc`), so it was packed by the build like any other asset, presumably
  a placeholder or test stream someone forgot to remove. The sound effects and
  voice lines are in the MusyX groups of the `audioFileTable` series (see below).

## Desktop window and packaging

`python -m zzzzdat app` runs the HTTP server on a random loopback port in a
background thread and shows the UI in a native window through
[pywebview](https://pywebview.flowrl.com/) (Edge WebView2 on Windows, WebKit
elsewhere). Without pywebview installed it falls back to the browser. The page
and the API are identical in both modes, so everything the browser tab can do,
the window can do - including downloads, which pywebview cancels unless
`ALLOW_DOWNLOADS` is set (`zzzzdat/app.py` sets it, and each backend then asks
where to save).

To ship it as a standalone program:

```bash
pip install pywebview pyinstaller
python build.py            # -> dist/MSSB Editor/MSSB Editor.exe
```

`python build.py --installer` goes on to pack that folder into
`dist/MSSB Editor Setup <version>.exe` with NSIS (`installer/installer.nsi`):
Program Files, a Start menu entry, an optional desktop shortcut and an
uninstaller. The installed program keeps its settings and cache in
`%APPDATA%\MSSB Editor` and writes exports to `Documents\MSSB Editor\extracted`,
so uninstalling never touches your work. On macOS the same command
produces `dist/MSSB Editor <version>.dmg` with the .app bundle and an
Applications shortcut. CI builds the Windows folder and installer on every
push; pushing a tag `vX.Y.Z` (matching `zzzzdat/version.py`) runs the
Release workflow, which builds the Windows installer and the macOS disk image
and publishes them as a GitHub Release.

**Updates.** The program checks the newest GitHub Release when it starts
(`zzzzdat/update.py`; a setting on the Game page turns the check off, and a
button runs it by hand). When a newer version exists a bar appears at the
top; Install downloads the installer for your platform into the data folder
and starts it: on Windows the setup upgrades in place, on macOS the disk
image opens for a drag to Applications. A development checkout only reports
updates.

The bundle carries the UI, three.js and the shipped index; the executable
opens the window when double-clicked and behaves like the CLI when given
arguments (`"MSSB Editor.exe" list --kind hvqm4`). The icon (a black-and-white
baseball) is drawn by `tools/make_icon.py`, which writes the browser favicon
(`frontend/public/favicon.svg`) and the window/executable icon
(`zzzzdat/ui/icon.ico`, `icon.png`); re-run it and rebuild the frontend after
changing the drawing. Users pick their
own ISO or extracted folder on the Game page the first time; `config.json`
and the cache go to `%APPDATA%\MSSB Editor`, exports to
`Documents\MSSB Editor\extracted`.

## What is indexed

`index/GYQE01.json`, the American disc's index, holds 2212 entries covering
447.8 MB of the 450 MB archive (the rest is 0x800 padding). Other builds are
indexed the same way, on the machine that has them; the Japanese kiosk demo,
for instance, comes out at 1854 entries covering 156.3 of its 157.5 MB. Where
they come from:

| source (`refs`) | count | how |
| --- | --- | --- |
| `dol`, `menus`, `game`, `debug` | 1226 | 16-byte descriptors in the executables, each test-decoded |
| `scan:AdGCForm` | 345 | files tagged with an `AdGCForm` fingerprint: one 5 MB stored DSP-ADPCM bank at 0x8F2E800, plus 344 compressed texture containers packed back to back at 0x19C86800-0x1A15E800 |
| `scan:lzss-probe` | 641 | every 0x800 boundary in the remaining gaps that decodes as LZSS; a stream is assumed to run to the next hit. Their decompressed sizes are approximate (a little trailing junk decoded from padding is possible). |

### Names: tables and paths

The names shown are mssb-dtk's. The decompilation decides what each asset file
is called: its `config/GYQE01/assets.txt` gives every file the game loads by a
record a path such as `aram/char/mario/model.dat` or
`stadium/mario_stadium.dat`, the decomp's C source names the file by a macro
made from it, and mssb-mods extracts the files into an `assets/` folder under
the same paths. The editor ships a copy (`index/assets_GYQE01.txt`; refresh
it with `python tools/update_asset_list.py`, or pass a mssb-dtk checkout) and
*Browse assets* shows those paths as a folder tree. The streamed music keeps
its disc path (`snd/my_snd_h/...`). The other builds of the game borrow the
American names wherever a file sits in the same table slot. What follows is
the editor's own naming, still used for what the list leaves out (the
unreferenced files) and to match the list to every build.

The game has no file names, only descriptor tables, so names come in two
layers. The **tables** carry real symbol names in the decomp
(`CharacterFiles[54][19]`, `AramCharacterFiles`, `CharacterHandFiles`,
`CommonUIFiles_inGame`, `StadiumPropFiles`...): `index/symbol_names.json`
records each one with what its index means, the code that reads it and how
sure that is, plus the symbols still waiting for better evidence. Every
**file** then gets a path built from its table slot (`zzzzdat/names.py`):
`char/waluigi/model` is `CharacterFiles[11][0]`, `char/waluigi/anim_motb` its
batting bank (the track's development file name), `char/mario/handpose_batting`
a hand-pose track, `char/shared/handpose_event_set_03` a shared event set.
Files outside the character tables are named after the asset name embedded in
them or their community name (`stadium/...`, `prop/...`, `tex/...`,
`audio/group_30`); unreferenced files take the name of the file they copy
(`unreferenced/...`), a cloned slot's own files are `displaced/...`, and the
few that nothing identifies are `unidentified/<kind>_<offset>`. The path shows
in the details pane, the search box and `zzzzdat list`.

### What the unreferenced files are

About 40% of the archive is never named by a descriptor. `zzzzdat/twins.py`
works out what it is when the index is built (or with `python -m zzzzdat
annotate`), and the catalog names and groups it accordingly. The offsets below
are the US build's; they are not written down anywhere, but found as the
unbroken runs of unreferenced files and then told apart by what is in them
(the run that ends where the ARAM chunk begins is the mirror; the others by
whether their banks carry prototype or per-character sequence names), so the
same analysis runs on every build:

* **Animation sources** (0x0F12C800-0x186A1800, 157 MB, 540 banks): one bank
  per character and category with the sequence names still in them
  (`b00_wa_000`: category letter, base roster slot, action, take). The 17
  shipped banks per character hold the same animations with the names
  stripped; each source is matched to its shipped twin by sequence count,
  track count and durations, and the viewer then shows the real names on the
  shipped bank (417 of the shipped banks get names this way). They are listed
  under their character as "batting/running/pitching/fielding/catching/
  reaction animation source".
* **Prototype library** (0x0CE16800-0x0E581000, 25 MB): the same categories
  for a placeholder rig (`f_k_01`) plus test packs (`hitomi.gpc`, `s16.gpc`,
  `taiki.gpc`, a Koopa skin test), each stored twice.
* **Earlier copy of the character data** (0x19A6F800-0x1A15E800, 7 MB): the
  chunk the master table addresses at 0x1A15E800, mostly byte-identical.
  Bank 13 (`motrtoy`) names all sixteen of its sequences "other01", so
  those 32 sources carry no slot digits; they are placed by the character
  run they sit in. Three banks at the end of the run are a prototype Bowser
  batting set (`Kuppa_B_bant`, `_swing`, `_takeback`, ...) and two are test
  banks (`test`, `f_h_01`).
* **Leftovers**: small records next to those blocks.

Entries whose content is identical to a referenced file are shown as "copy
of ..." with a link to the original (`twin`). The remaining DOL-table entries
(title screen, team logos, help screens, loading tips, debug graphics, ...)
are named by hand in `index/editor_names.json`, which is loaded alongside the
community names.

Index entries are classified by content:

| kind | count | notes |
| --- | --- | --- |
| `anim` | 1161 | Files starting with `00 7B 79 60`: large record tables pointed at by the per-character tables, probably animation sets (unverified) |
| `container` | 779 | Table of u32 section offsets; sections hold textures, C3 geometry palettes, etc. |
| `textures` | 40 | A bare texture table |
| `hvqm4` | 3 | Nintendo HVQM4 1.3 movies (intro 82 MB, 23 MB, 3 MB) |
| `rel` | 3 | `menus.rel`, `game.rel`, `debug.rel` in `aaaa.dat` (listed for completeness) |
| `adgc` | 1 | the DSP-ADPCM sound bank |
| `songs` | 2 | MusyX song containers (19 + 1 sequenced songs), exported as MIDI |
| `text` | 6 | text string tables, decoded to strings (see below) |
| `roster` | 1 | the character stat table and preset line-ups |
| `musyx` | 48 | MusyX sound groups from the `audioFileTable` table: 47 sound-effect groups (875 effects, 1,300 samples) and one instrument bank |
| `unknown` | 175 | |
| `dtk-adpcm` | 17 | disc `.adp` music (not in the archive; ids 10000+) |

About 9,300 textures are decodable across all entries. Sixty entries carry a
community name (`index/known_names.json`: the three movies, the stadiums, and
the "First Found <character>" model files); the web UI and `list` show it in
bold in the name column, and `list --grep` searches it.

## Format notes

### Entry descriptor (in main.dol / *.rel)

```
u16 pad            always 0
u8  repeat_bits    LZSS length field width   (0 when stored)
u8  lookback_bits  LZSS distance field width (0 when stored)
u32 flags_size     bits 28..31: 4 = compressed, 0 = stored;  bits 0..27: decompressed size
u32 offset         byte offset in ZZZZ.dat, always 0x800-aligned
u32 disc_size      bytes to read from the archive
```

Descriptors are passed to `ARAMTransfer` (`0x800A70DC`). The three entries at
`0x800E8AA8` describe the RELs inside `aaaa.dat`; every other one is ZZZZ.dat.
Movies are streamed through `MovStreamThread` with the same descriptor shape.

### LZSS

Big-endian 32-bit words, fields pulled from the low end of a bit buffer.
`1` + 8 bits = literal; `0` + `lookback_bits` distance + `repeat_bits` length
= copy `length + 2` bytes from `out[-1 - distance]`. When a field straddles a
word boundary the leftover bits form the *high* part of the value. This is the
same scheme as `decompress.py` in the decomp repo; `zzzzdat/lzss.py` is a
faster, behaviour-identical rewrite. Two parameter sets occur: `0x040B`
(R=4, L=11) and `0x050E` (R=5, L=14).

### AdGCForm fingerprint

`u32 flags|size, u32 params` (both **little**-endian, same meaning as the
descriptor fields) immediately followed by the ASCII magic `AdGCForm`; for
compressed files the LZSS stream starts right after the magic. Found by
scanning the archive for the magic. Despite the name, most files tagged this
way are ordinary texture containers; the one stored file is a DSP-ADPCM bank
(magic, 0x20 bytes of zero form header, standard DSPADPCM header at 0x28,
frames from 0x88).

### Section container

Header of u32 offsets; the first is the header size (0x20/0x40/0x60/...), unused
slots are 0. Each section starts with a 32-bit type word:

| word | section |
| --- | --- |
| `0x005BBC61` | Nintendo CharPipeline (C3) **GeoPalette**: `version, userDataSize, pUserData, numGeoDescriptors, pGeoDescriptorArray`, descriptors `{pDisplayObject, pName}`; ends with the `name.tpl` it textures from and `GroupNN` strings. roeming's MSSB-Export-Models parses these all the way to OBJ. |
| `0x007B7960` | record table; as a small section it holds transform floats and ends with the object's `name.gpc` |
| `0x00184300`, `0x00014300` | related C3 palettes (not decoded) |
| `count, 0, ...` | texture table (first halfword is the texture count) |

### Animation banks and skins

`ANIMBank` files (the 1,193 standalone `anim` entries and the ANIM sections
inside character packs) share the 0x007B7960 version word with actors.
`zzzzdat/anim.py` documents the layout. The important findings: keyframe
settings hold a quaternion (4 x s16, 14 fraction bits) when `animType & 8`
and a translation (3 x s16, fraction bits from `quantizeInfo`) when
`animType & 1`; tracks are keyed by bone id; the animation *replaces* the
bone's rest rotation. The skin section (`sHdr`) maps ranges of the body's
interleaved position array to bones by their pre-order index in the actor's
tree, with source vertices equal to the rest pose, so it exports as ordinary
glTF skinning. Hermite tangents are ignored (linear / slerp between keys).

The lists tile the body's vertices in runs, but the runs do not quite meet:
one to three vertices fall between each pair (Peach: 20 of the 912 she draws).
Whatever the file means by that, they are real, drawn vertices, and binding
them to bone 0 - the root - left them right in the bind pose and then tore them
across the screen the moment an animation moved it. Each one sits within a few
hundredths of the model's height of a vertex the run beside it covers, so
`anim.fill_weight_gaps` gives it that vertex's bones; over five characters and
forty animation frames that takes the worst drift from 190% of the model's
height down to none at all.

Hands, gloves and bats are separate models (per-slot items in the master
table, or extra sections in menu packs) modelled from the wrist along +X.
Every rig shares the same arm ids (16..20 left, 22..26 right - the character
faces +Z, so bone 19 at +X is its left hand), so the viewer can hang them from
wrist bones 19 and 25 ("with hands / gloves / bat") and
they follow the animation.

The model viewer plays them: pick a bank (sections of the file itself, then
the character's standalone banks from the DOL sub-file table), then a
sequence. About a third of the game's sequences hold the rest pose for their
whole length (24 tracks, 40 frames, nothing changing); `anim.is_static` leaves
those out of the exports and the picker, so a bank offers only what actually
plays, and the counts beside it are of those. `.glb` and `.dae` downloads carry
the skeleton, skin and animations
(`/api/entry/<id>/model/<sec>.glb?anim=<entry>:<section>`, same query on the
`.dae` route). COLLADA writes each sequence as an `<animation_clip>` over
per-bone matrix channels and names its textures `<model>_tex<n>.png`, which
"Export model" and `zzzzdat model --format dae` write beside the file.

### MusyX sound groups

The game's sound effects run on Factor 5's MusyX engine (the decomp has its
source under `src/Musyx`). The 48 files of the `audioFileTable` table are
group files: four sections (project, sample directory, pool, sample data)
that `sndPushGroup` takes as-is. `zzzzdat/musyx.py` documents the layout;
in short, the project's FX table maps a sound-effect id to a macro, the
macro's `START_SAMPLE` steps name the samples, and the sample directory
gives each sample's offset, rate, base note, loop and DSP-ADPCM
coefficients. The Audio tab lists every sample of a group with the effects
that use it, and a button per effect plays its sample. Thirty-four of the
groups are character voice sets (13 lines each); which character each
belongs to is not yet known.

Any group also downloads as a **SoundFont 2 bank** (`zzzzdat/sf2.py`,
`/api/entry/<id>/soundfont.sf2`): the samples become the `smpl` chunk and the
macro / layer / keymap graph becomes preset and instrument zones, so the game's
instruments open in any sampler. A song group's normal pages land in bank 0 and
its drum pages in bank 128; an sfx group gets one preset per FX-table entry.
Pitch follows what the renderer plays - the sample's base note is the root key,
`ADD_KEY` and layer/keymap transposes become `coarseTune`, and a macro whose
`SET_KEY` pins the pitch gets `scaleTuning` 0 - and the macro's curve table
becomes the volume envelope.

### Sampled music in the sound groups

Three MusyX groups carry music as plain samples rather than sequences, stored
as separate left and right samples of equal length: group 0 is the
Dictionary music (a 34.7 s loop), group 32 holds the main menu music (a
76.6 s loop, samples 34+35) and group 53 a 20.7 s pair plus a 4 s jingle pair. The Audio tab
shows such a pair as one stereo player with a stereo WAV download
(`/api/entry/<id>/audio/<n>/stereo.wav`).

### Movies

The three cutscenes are HVQM4 1.3 (Hudson's codec, 640x448 at 30 fps with
32 kHz ADPCM audio). Decoding uses Tilka's bit-accurate reverse-engineered
decoder (LGPL v2+, vendored under `native/hvqm4/` with the changes listed in
its header and re-applied by `vendor.py`), built into a small helper:

```
python native/build_hvqm4.py     # needs clang or gcc; on Windows the LLVM
                                 # component of Visual Studio is enough
```

The helper (`native/bin/hvqm4dec`) decodes a movie once into the cache as
back-to-back JPEG frames (TinyJPEG, public domain) with an index, plus the
audio as WAV; the Movie tab then plays it with the audio element as the
clock and frames drawn on a canvas.

*Download MP4* turns the decoded movie into one file, built once into the
cache and then served. With ffmpeg on PATH that is H.264 and AAC, which
plays anywhere; the frame rate goes in as the exact ratio the decoder
reported (`1000000/33333`, not a rounded 30.0) so a five-minute intro does
not drift out of sync, and the audio is resampled to 48 kHz because AAC will
not take the game's 32028 Hz. Without ffmpeg the frames are muxed as they
are into a Motion JPEG MP4 - lossless and quick, since nothing is
re-encoded, but the file is as big as the frames (a bit over 200 KB each, so
the intro runs past a gigabyte) and only a player like VLC will open it, not
a browser. The button says MJPEG when that is what you will get.

*Export frames + WAV* still writes numbered JPEGs for a manual encode
(`ffmpeg -framerate 30 -i frame_%05d.jpg -i audio.wav movie.mp4`) or for an
editor. Without the helper the movies are still listed and their raw `.h4m`
can be exported. The Windows build ships the helper beside the exe.

### Sequenced songs

The menu themes, jingles and results music are not recordings: they are
MusyX sequences played on the instrument bank (sound group 31). They live in
two files referenced from game.rel, a 19-song container and a one-song
container, and `src/menus/rep_01A0.c` in the decomp shows the menus using
the first two songs of the 19. `zzzzdat/song.py` documents the arrangement
layout (an older MusyX version: track table at 0x18, no loop-point table),
decodes the 4- and 6-byte pattern events and writes standard MIDI files
with the tempo track and one track per channel at 384 ticks per quarter.
Program numbers are the bank's instrument slots, so a General MIDI player
substitutes its own sounds. The Songs tab can also *play* a song:
`zzzzdat/render.py` resolves each note through the bank's pages, layers,
keymaps and macros to a sample, pitch-shifts it against the sample's base
note, loops it while the note is held and mixes with velocity, channel
volume and pan (numpy required). Envelopes and effects are not modelled,
so it is a faithful-enough preview rather than the game's mixer. Each song
also downloads as MIDI or WAV; *Export MIDI* writes them all.

### Text strings

Six files are the game's string tables (u16 count, version 0x131, offsets
to strings of 16-bit words ended by 0x4000): 790 menu strings (bank 0, the
one the text engine also keeps its own data in), the 954 challenge-mode
lines and 599 more from menus.rel, 168 from game.rel and two small ones from
main.dol. The decomp's text engine (`src/text/text_draw.c`) settles what the
words mean: bit 14 marks a control word (line break, space, wide space,
colour 1-9 from a table in the DOL, inserted numbers and strings, the nine
controller icons, large-font and grid-font switches, typing speed,
challenge-mode sound cues); anything else is a glyph. With the grid font on,
which nearly every string switches on first, a word is `ASCII - 0x21` into
an 11-px grid in ASCII order; with the proportional font, words go through
bank 0's remap table (its string 7) or, at 0x8000 and above, name a 22-px
cell directly. `zzzzdat/text.py` decodes them; `zzzzdat/textrender.py`
draws them with the game's own font pages (the four textures of entry 78,
once mislabelled a title-screen pack), the icon pack after bank 0, and the
width, offset and colour tables found in main.dol by their contents. The
Text tab shows every string decoded with the control words as tags or drawn
as the game draws it in any of the four styles, searches this table or all
of them, and downloads a .txt (`/api/entry/<id>/text`, `/text/<n>.png`,
`/text.txt`, `/api/text/search?q=`). Inserted values draw as 0 and
inserted strings are left out, since a menu supplies those at run time.

### Character stats and line-ups

The first file game.rel loads (`rosterFileDescriptorGame`, 18,144 bytes) is the master
stat table: 54 `CharacterStats` rows of 0xA0 bytes in roster order, the
struct the decomp gives for `inMemRoster` (pitching speeds and curve,
fielding-ability flags, batting contact and power, trajectory, speed, arm,
class, weight, captain and star flags, the four menu stat bars, then a
54-byte chemistry table, one byte per teammate). After the rows come 528
18-byte line-up records (nine character ids, 0xFF empty, then nine 0x0A
bytes); 48 are filled, in groups of four per captain in challenge-mode
order: the full nine, shorter squads, the captain alone, an empty one.
`zzzzdat/presets.py` parses both; the Stats & line-ups tab shows the stat
table, the chemistry grid and the line-ups (`/api/entry/<id>/roster`).

### Data tab

Every ZZZZ.dat file that is not media gets a Data tab: the bytes in rows of
a stride guessed from where they repeat (usually a table's record size,
`zzzzdat/structview.py`), each 4-byte column read as floats when every row
parses as one, else shorts, else bytes; the stride and the reading can be
changed by hand. It is for looking at the files nothing decodes yet (the
camera sets, the hand-pose event sets) rather than an answer about them.

### Texture table

0x20-byte records, data offsets relative to the table start:

```
u16 count (record 0 only)   u16 pad
u32 data offset             u32 TLUT offset
u16 height u16 width        u8 flags[4] (wrap S/T, filter, ?)   (height first, as in the SDK's TEXHeader)
f32 LOD bias                u16 pad  u8 mip levels  u8 GX format
u16 TLUT entries            u8 TLUT format  u8 pad
```

All GX formats (I4, I8, IA4, IA8, RGB565, RGB5A3, RGBA8, C4, C8, C14X2, CMPR)
are decoded and encoded by `zzzzdat/gx.py`. Mip levels follow the base level
contiguously, each at the block-rounded size of its dimensions, so a record
with `mip levels = n` owns `n + 1` levels. A few tables reserve fewer bytes
than the block-rounded size (the last block row of an odd-sized C8 image runs
into the next texture) and some records share pixel data.

### Dolphin texture packs

Every texture can be exported under the name Dolphin gives it when dumping
(`zzzzdat/dolphin.py`): `tex1_<w>x<h>[_m]_<hash>[_<palette hash>]_<format>.png`,
the hashes being XXH64 of the base level's raw GX bytes and of the palette,
`_m` when the mip chain is loaded, and the GX format number at the end.
Checked against a real Dolphin dump of this game: 100 of 104 dumped names
reproduce exactly (the rest are textures the game composes at run time).
"Export for Dolphin" on a file, "Dolphin texture pack" on a character or a
stadium, and the "Zip (Dolphin names)" download all use these names, and the
folder exports go to `extracted/dolphin/<disc id>/` (`GYQE01` for the American
disc), which drops straight into Dolphin's `Load/Textures/` as a
custom-texture pack; a single texture's
Download PNG also saves under its Dolphin name. Edit the PNGs (same or larger
size) and Dolphin loads them in place of the originals, no ISO change needed.

### Replacing a texture

`replace-texture` (and *Replace with PNG* in the gallery) re-encodes a PNG in
the record's own format, size, mip count and palette size and writes it over
the original bytes, so nothing else in the file moves. A PNG of another size is
resampled to fit; palette formats get a median-cut palette in the record's
TLUT format; CMPR uses a small DXT1 encoder with 1-bit alpha. Writes are
capped at the room the table reserves for that record. The whole entry then
goes through the usual replace path (recompress, repoint, backup), so
*Restore original* undoes it.

**Any size.** Ticking "keep the PNG's size" on the Textures tab (or
`resize=1` on the replace route) gives the texture the image's own
dimensions instead of resampling it. `zzzzdat/rebase.py` then rebuilds the
texture table with new data offsets (mip levels are kept as far as the new
size allows, records that shared pixels or a palette keep sharing) and
rebuilds the section container around it: every section addresses its own
contents relative to its own start, so the sections after the table simply
slide along, 32-byte aligned, and the header's slot order is kept. Models
refer to textures by index, so nothing else changes. The longer file is
appended to ZZZZ.dat and its descriptors repointed as for any replacement.
Files whose descriptors sit in the master table's ARAM chunk (the character
body models and texture sets) cannot grow, because the game loads that chunk
whole; the editor refuses those.

## Layout

Per-user files (`config.json`, `cache/`, `extracted/`) live in the repository
root during development and, when frozen, in the platform's app-data folder
(`%APPDATA%\MSSB Editor`, `~/Library/Application Support/MSSB Editor`,
`~/.local/share/mssb-editor`); `MSSB_EDITOR_HOME` overrides that. Shipped
read-only data (the index, the built UI) comes from the bundle. See
`zzzzdat/paths.py`.

Tests: `pip install pytest` then `pytest`. Unit tests use synthetic data;
the `game`-marked tests need the American retail build (their entry ids are
that disc's) and look for it in `MSSB_TEST_GAME`, then the decomp repo's
`orig/GYQE01`, then the configured game when it is GYQE01, skipping with the
reason otherwise. `MSSB_GAME=<iso or folder>` overrides config.json for any
run of the program or a script, without changing the saved setting.

The backend is moving to Rust (see TODO.md). The Cargo workspace is at the
root: `cargo build --release`, `cargo test` (the tests that need the game's
code files read them from `MSSB_ORIG_DIR`, an extracted disc with
`sys/main.dol` and `files/aaaa.dat`). `tools/reference.py` records hashes of
what the Python backend produces for every entry; each Rust module is checked
against `tests/reference/GYQE01.json`.

```
zzzzdat/
  disc.py         find ZZZZ.dat (file or inside the ISO), FST parsing, decomp-repo path
  versions.py     which build of the game a disc is (USA / Europe / Japan / the kiosk demos)
  layout.py       find that build's descriptor tables in its main.dol
  lzss.py         decompressor
  descriptors.py  scan executables for descriptors, verify, build/load the index
  formats.py      identify contents: container / textures / HVQM4 / ADPCM / anim bank
  gx.py           GX texture decoding/encoding + PNG writer
  png.py          PNG reader (stdlib only) and resampling
  texedit.py      in-place texture replacement inside an entry
  dsp.py          DSP-ADPCM and DTK audio decoding + WAV writer
  hvqm.py         HVQM4 movies through the native helper and the movie cache
  musyx.py        MusyX sound groups: sfx -> macro -> sample, sample decoding
  sf2.py          MusyX groups -> SoundFont 2 banks
  song.py         MusyX sequenced songs -> MIDI
  text.py         text string tables -> strings (glyph codes and control words)
  presets.py      the character stat table and preset line-ups
  structview.py   stride and column guesses for undecoded files (the Data tab)
  render.py       plays songs with the instrument bank's samples (numpy)
  c3.py           C3 GeoPalette model parsing, actors, OBJ and glTF export (rigged)
  dae.py          COLLADA export: geometry, skeleton, skin, animation clips
  anim.py         ANIM banks and skin files
  app.py          desktop window (pywebview) around the server
build.py          PyInstaller one-folder build
native/hvqm4/     vendored HVQM4 decoder (LGPL) + TinyJPEG + the hvqm4dec driver; native/build_hvqm4.py builds it
pyproject.toml    package metadata; `pip install -e .` gives a `zzzzdat` command
  store.py        index + archive + cache + extraction
  cli.py          command line
  paths.py        shipped vs per-user locations
  server/         local HTTP API: router + context + jobs, routes/{static,game,entries,media,music,edit}
  ui/dist/        the built Svelte UI (served at /)
  catalog.py      groups entries into characters / stadiums / menus / ... for the UI
  chars.py        the DOL character tables (54 slots x 19 sub-files, master descriptors)
  edit.py         replace / restore entries: LZSS encode, write, repoint descriptors, backups
  clone.py        character cloning on top of edit.py
index/GYQE01.json the US build's generated index (checked in; rebuild with `index`).
                  Other builds' indexes are built on first use into the data folder
extracted/        output folder (ignored)
crates/
  mssb-core/      Rust: disc images (nod: ISO, RVZ, CISO, ...), FST, LZSS, ZZZZ.dat
                  extraction and packing, record rewriting, aaaa.dat / REL packing, ISO writing
  mssbtool/       Rust: the command line mssb-mods' build runs (extract, assets, pack, build-disc)
tools/reference.py  hashes of the Python backend's output, the Rust port's check
```
