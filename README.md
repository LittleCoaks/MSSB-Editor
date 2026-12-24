# MSSB Editor

Browse, view and extract the assets packed inside `ZZZZ.dat`, the 450 MB
archive that holds nearly all of Mario Superstar Baseball's data, and edit the
music, textures, files, character stats and game values. Every release of the game works: the
American (GYQE01), European (GYQP01) and Japanese (GYQJ01) discs and both
kiosk demos - see [Versions of the game](#versions-of-the-game). The editor
is a Tauri v2 desktop app written in Rust. Building it needs Rust and Node.js;
ffmpeg is optional, for MP4 export.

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
`frontend/dist` (not committed, so build it before the app). You browse by
what a thing is, and never need to know which file it is in:

- **Home** - a tile for each kind of thing, and a shortcut to every character
  and stadium.
- **Characters**, **Stadiums**, **Objects** (balls, items and other models),
  **Pictures** (every texture, filtered by owner, with multi-select download),
  **Music**, **Sounds**, **Text** (searchable), **Movies** and **Game values**
  - a gallery or list of each kind. A character's page has its model,
  animations, colours, voices, stats and files together; a stadium's has the
  park, its props and how the ball bounces there.
- **All files** - every indexed file, as a folder tree under the decomp's
  names, a sortable table with offsets and sizes, or a map of the archive.
- **A file's page** - what the file holds (model, pictures, sound, text or
  numbers), Download, Replace, Restore, and *Used by*: the source files and
  functions that load it, linked to mssb-dtk. Offsets, sections and the hex
  view are under Details.
- **Search** (top bar, or Ctrl+K) - finds things by name, and files by path,
  id (`#91`), offset (`0x9504800`) or symbol.
- **Changes** (top bar, once something is changed) - everything that differs
  from the original game, each with Restore, and Restore everything.
- **Undo and Redo** (top bar, Ctrl+Z and Ctrl+Y) - take back saved edits one at a
  time, also Restore everything and changes to added files. They last until the
  editor is closed or another game is opened. A file that another program changed
  after the edit is left as it is.
- **Game and settings** - choose the ISO or folder, extract it for editing,
  the emulator and updates.

To work on the UI:

```bash
cd frontend
npm ci
npm run build      # writes frontend/dist
npm run check      # svelte-check / tsc
```

For UI work, start the development backend and the Vite server in two terminals:

```bash
cargo run --release -p mssb-editor --example dev_server   # plain HTTP on 127.0.0.1:8460, development only
cd frontend && npm run dev                                 # Vite with hot reload, proxying /api to 8460
```

The archive map in **All files** is a strip of ZZZZ.dat with every file drawn
to scale and coloured by kind, gaps dark. Hovering names a block, clicking
opens it, and archive order lists the files as they sit in the archive with
the unindexed gaps as rows, which is how a leftover such as the Utada song
shows up next to the files it was packed with.

What is still to do is kept in [TODO.md](TODO.md).

### Game values

**Game values** (`crates/mssb-core/src/values.rs`) lists the constant number
tables of the game's code: ball bounce per stadium, character sizes, timings
and about 2,000 more. Where a table is and what its numbers are comes from
mssb-dtk's source and symbols, kept in `index/source_<ID>.json`; the numbers
are read from the open game. `game_values.json` gives the best understood
tables a title, a sentence of help and row and column names. Any table
downloads as CSV.

An array the decomp declares as `char` is text: the debug menus' labels, the
memory card save's title and the like. Each string is one row, and the page
shows how many bytes it uses and how many it can have. The game stores text as
Shift-JIS, so a Japanese character takes two bytes. What is left of a string's
place is filled with zeros.

A table of C structs has a row for each struct and a column for each of its
fields, such as `pos.x` or `bonus[1]`. `cstruct.rs` works out where the fields
are from the decomp's declarations. Pointers are left out. A field the source
sets with a macro or a sum is shown and can't be changed. In a folder that
declares the struct in another way than the index, the whole table can't be.

A number the source writes as a name, such as `CHAR_ID_MARIO`, is picked from a
list. The list holds the enum or the block of `#define`s that the column's names
come from (`crates/mssb-core/src/cnames.rs`), and any number can still be typed.
A decomp folder gets the name in its source. The index keeps the lists, so they
work on an extracted game too. A value the source writes as a plain number shows
as a number, even when a name in the list has the same value.

On an extracted game a saved table is written into `main.dol` or its REL, and
the original bytes are kept for Restore. In a decomp folder the numbers are
rewritten in the C source, leaving the rest of the file alone; a table whose
source holds `#if` lines or no plain numbers is shown but not editable. Japanese
text is written there as byte escapes. A macro that stands for a whole row, such as
`UI_DESC(1, UI_DESC_HIDDEN, 20, UI_NO_PARENT, 22, 0)`, is read as that row
(`crates/mssb-core/src/cmacro.rs`). A changed argument is changed in the call; for a
value the macro sets itself, such as the position, the call is replaced with the
row written out. A disc
image is view only. The tables are known for the American and Japanese
releases, and only while the executables keep the original layout.

The C source is shared by every release. `#if VERSION` and macros such as
`US_JP(a, b)` give a release its own numbers, and the editor reads and writes
the ones of the release that is open (`crates/mssb-core/src/cver.rs`). A number
the source writes once for several releases changes in all of them. The page
says so above the table when the folder is open as the Japanese release, or when
another release has been extracted into it too.

To refresh the index from a decomp checkout, run
`mssbtool editor update-source-index`. It lists the tables that could be edited
in a decomp folder with the old index and can't with the new one, so check that
list before committing: a cleanup in the decomp can take a table away.

## Setup: choosing the game

The editor needs your copy of the game, chosen once on the **Game and settings** page (or
with `mssbtool editor game <path>`), and saved in `config.json` in the data
folder (see [Layout](#layout)). Any of these works:

- a **.iso / .gcm image** - drag it onto that page, use
  *Browse for ISO...*, pick it in the in-page file explorer, or type the path.
  Everything can be viewed straight out of the image; nothing is extracted.
- an **extracted folder** - Dolphin's *Extract Files* layout (`files/` and
  `sys/` side by side, or the `files/` folder itself) or a GameCube Rebuilder
  root (`&&systemdata/`). This is the writable form: custom music, file and
  texture replacement and character cloning write into it.
- a **decomp folder** - a copy of the game's decomp, built from its C source.
  See below.

Viewing works from both; editing needs the folder. When an ISO is selected the
page offers to extract it (all 1.4 GB, or just `sys/` + `snd/` for music)
to `<iso name> (extracted)` beside the image, and pairs the two so the image
stays the read source while the folder takes the writes. The decomp repo is
not required: the index ships with the program, and a rebuild decompresses the
RELs out of `aaaa.dat` itself (symbol names are only added when the decomp repo
is present as a sibling `MSSB Decomp` folder or via `MSSB_DECOMP`).

Drag-and-drop of paths and the native Browse dialogs work in the app. The
in-page explorer is there when a native dialog is not available.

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
region. Nothing is written down per version - `crates/mssb-core/src/layout.rs` finds the
tables in whatever DOL it is given (the RELs' descriptors in `aaaa.dat`, the
ARAM chunk and the character sub-file table, the master, stadium and MusyX
tables, the streamed-music table, and the small slot/glove/event tables, which
hold the same values everywhere and so can simply be searched for). Run

```bash
mssbtool editor tables
```

to see what it found for the game you have selected.

The American and Japanese discs ship with an index. Point the editor at any other build and the
page offers to build that build's index once (a few minutes; the demos
take about two). It is kept in the data folder as `index/<key>.json` and
reused from then on.

Two things are American-only, and degrade quietly elsewhere:

- **Community asset names.** `index/known_names.json` is a list of offsets in
  the US `ZZZZ.dat`, which mean nothing in another build, so those entries are
  named from their contents instead (embedded `.gpc` model names, the
  character tables) rather than "First Found Mario".
- **Decomp symbol names.** The index takes its symbols from the decomp's US
  build, so on the others entries are grouped by the descriptor table they sit
  in rather than by symbol.

## Usage

The command line is `mssbtool`, in `crates/mssbtool`. Its `editor` commands
take the same arguments as before. From the repository root, run them with
`cargo run --release -p mssbtool -- editor <cmd>`. After `cargo build --release`,
`target/release/mssbtool editor <cmd>` runs the same commands.

The desktop app opens with `cargo run --release -p mssb-editor` (see
[Desktop app and packaging](#desktop-app-and-packaging)). There is no separate
server command.

```bash
mssbtool editor list             # all entries
mssbtool editor list --kind textures --module menus
mssbtool editor info 8           # sections, textures, references
mssbtool editor hexdump 8 --offset 0x48f40 --length 0x80
mssbtool editor extract 8 --png  # -> extracted/0008_06cfd000_dol_StadiumFiles.bin (+ PNGs)
mssbtool editor extract-all --png
mssbtool editor textures 8       # only the PNGs
mssbtool editor wav 10005        # decode audio to WAV (disc music, or DSP streams inside an entry)
mssbtool editor extract 89 --wav
mssbtool editor model 893 --format all    # glTF (.glb), COLLADA (.dae) and OBJ+MTL+PNG of "First Found Mario"
mssbtool editor extract-all --model glb
mssbtool editor soundfont 32     # the instrument bank as a SoundFont 2 bank (.sf2)
mssbtool editor layout           # coverage map of the archive
mssbtool editor index            # rebuild this game's index (~3 min; --no-scan for ~40 s)
mssbtool editor tables           # where this build keeps its descriptor tables
```

Extracted files land in `extracted/` (git-ignored). Names are
`<id>_<archive offset>_<embedded name>_<module>_<symbol>.<ext>` so an entry can
always be traced back to the code that loads it. The embedded name (e.g.
`stadium0`, `packun`, `taru_clash`) comes from `.gpc`/`.tpl` strings the game
left inside the files; about half the entries carry one. An extraction that
asks for something decoded also writes the entry's own bytes, except for a
MusyX group: its `.grp` says nothing the WAVs and the SoundFont do not, so it
is left out (`--raw` and the "Raw file" download still write it).

A file's page in the app shows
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
  `cache/<game>/thumbs/` (the galleries draw models in 3D and keep those
  pictures in the app's own storage; a replaced entry's thumbnail is rebuilt, and
  `mssbtool editor thumbs` fills the whole cache up front if you want it warm);
- full-size textures, WAVs and models are decoded on demand into `cache/`.

`cache/` can be deleted at any time.

### A decomp folder

A decomp folder is a copy of [mssb-dtk](https://github.com/ProjectRio/mssb-dtk),
the game's C source. Mods that change the game's code start here:

1. Under **Game and settings**, open **Start a code mod**. Choose a new folder and your
   disc image, which has to be an unmodified copy of the American or Japanese
   release (any image format). To put the mod on GitHub, fork mssb-dtk first and
   give your fork's address.
2. Building needs [Python](https://www.python.org/) and ninja (`pip install ninja`).
   The editor says when one is missing.
3. Change what you like: assets and game values in the editor, code in `src/`.
4. Press **Build**, then **Play**.

With git installed the new folder is a clone, and a fork's clone gets mssb-dtk as
the remote `upstream`. Without git it is a plain download
(`crates/mssb-core/src/newmod.rs`). A copy you already have opens with **Browse for
folder**, and the editor then asks for the disc image.

The editor puts what the build reads in `orig/`, and the game's data in
`assets/`: the files of ZZZZ.dat decompressed, under mssb-dtk's names, and the
disc's music. mssb-dtk's git ignores both. Its `configure.py` and ninja compile
the code, and the editor packs that and every changed asset into
`build/GYQE01/mssb.iso` (`crates/mssb-core/src/decomp.rs`). A new `.c` file in
`src/game`, `src/menus`, `src/main` or `src/debug` is built without listing it.
The same from a terminal:

```
mssbtool decomp extract <folder> <disc image>
mssbtool decomp build <folder>
```

mssb-dtk builds the Japanese release (GYQJ01) from the same source. Choose it
under **Release** in the settings, then its disc image, or add
`--version GYQJ01` to the two commands. One folder can hold both releases. Each
has its own files:

| | American | Japanese |
| --- | --- | --- |
| assets | `assets/` | `assets_GYQJ01/` |
| what the build reads, and the originals for *Restore* | `orig/GYQE01/` | `orig/GYQJ01/` |
| the built ISO | `build/GYQE01/mssb.iso` | `build/GYQJ01/mssb.iso` |

The C source is shared, so a change there can reach both. The rest of this
section names the American folders.

A mod can also add files of its own to the game, for its C code to load by name.
**Add a file…** in All files does it, and **Make a copy…** on a file's page:
see [Adding files to the game](docs/added-assets.md).

By default the ISO keeps the original's game ID. To give a mod its own, put a
`mod.toml` in the folder's root and commit it:

```toml
game_id = "GYQE77"   # six characters, A to Z and 0 to 9
title = "My mod"     # optional: the name in the disc header, up to 63 plain characters
build_date = "now"   # optional, also without a game_id: the date stamp in the code
```

`build_date` is `now`, the time of the build, or a date (year, month, day) written exactly like the
original's, `Ver.05/07/23-11:48:04`. Without it the stamp stays the original one.
It needs a copy of mssb-dtk whose `configure.py` has `--build-date`.

These keys are for the American release. Another release needs an ID of its own,
in a table named after it, and keeps the original's without one:

```toml
[GYQJ01]
game_id = "GYQJ77"
title = "My mod (Japan)"
```

The ID can't be another release's. A mistake in the file stops the build with a
message. Without the file, or without `game_id`, nothing in the header's ID or
title changes. Keys the editor doesn't know are ignored. The editor opens such an
ISO as the release it was made from (`crates/mssb-core/src/modtoml.rs`).

Before you choose a new ID, or play a mod on Project Rio:

- **Project Rio looks for `GYQE01`** in its netplay game list, its Gecko codes and
  more. Expect Rio's own features not to work with another ID, so leave a mod
  meant for playing on Rio without one.
- **Rio's codes are written for the original game's memory addresses.** New C code
  can move the addresses, and so can a change in the size of five files the game
  keeps in memory from the start, such as the menu text. The editor warns about
  the files, not about the code (`crates/mssb-core/src/resident.rs`). Such a mod
  works in plain Dolphin and can crash in Rio with its codes on.
- A memory card save belongs to the ID that made it. The mod starts without the
  player's saves from the original, and can't share them.
- Dolphin keeps settings, codes and texture packs per game ID.

A folder with a `build.py` of its own is built with that instead, and
`python build.py --disc <image>` extracts the disc into it.

The editor reads the files from `assets/`. A replaced file or texture is written to `assets/<path>`, and that
is the whole edit until the next build.
A file is *replaced* when its contents differ from what the disc held
(`orig/GYQE01/assets.sha1`); before the first change the editor keeps the
original in `orig/GYQE01/editor_backup/` for *Restore*. A file in the ARAM
chunk that outgrows its place makes the build lengthen the chunk (see
*Character files that grow*).

**Build** (top right) shows the build's output, with the compiler's errors.
**Play** then starts the built ISO (`build/GYQE01/mssb.iso`, or
`build/mssb-mod.iso` from an older build script).

Game values are saved into the folder's C source. Character clones change
tables the editor doesn't write there, so it doesn't offer them. The files no
record points at stay inside ZZZZ.dat: the editor lists them only when it can
read the disc image the folder was extracted from (`orig/GYQE01/disc_path.txt`,
an .iso or .gcm), and can't change them.

### Play

**Play** (top right) starts the game in Dolphin or Project Rio (a Dolphin
fork; both take `-e <game>`): a decomp folder's built ISO, a disc image
as it is, or an extracted folder through its `sys/main.dol`, which Dolphin
boots as the whole extracted game, so edits to a folder can be tried without
making an ISO. Rio and Dolphin are found where they usually install; another
path is set in Game and settings and kept in `config.json` as `"dolphin"`.

## Editing: replacing files

With ZZZZ.dat and aaaa.dat in the game folder (*Prepare for editing* in
Game and settings, or `mssbtool editor dump --only ZZZZ.dat,aaaa.dat`) any indexed
entry can be replaced with new raw contents, from its page
or from the command line:

```bash
mssbtool editor replace-model 91 2 mario.glb   # one model of entry 91, from a glTF file
mssbtool editor replace-collision 8 park.glb   # a stadium's walls and ground
mssbtool editor replace 893 my_mario_pack.bin   # entry id + file with the raw (decompressed) contents
mssbtool editor modified                        # what has been replaced
mssbtool editor restore-entry 893               # undo
```

`crates/mssb-core/src/edit.rs` compresses the data with the entry's original LZSS settings
(`crates/mssb-core/src/lzss.rs` now has an encoder; it packs ~3% tighter than the game's
own files and round-trips exactly), writes it in place when it fits the old
slot (files start every 0x800 bytes, or every 32 in the ARAM chunk) and otherwise appends it to ZZZZ.dat, then repoints every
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

A character's body model is in the archive twice, once in the ARAM chunk.
When the two copies are identical, replacing or restoring one does both.

### Opening a built game

The index has the original game's places. In a build, files that grew are
elsewhere, so `crates/mssb-core/src/places.rs` reads the records in main.dol and the
RELs when a game is opened. Added code moves the records themselves; they are
found through the ones around them that didn't change. In an extracted copy
whose records moved, files can be viewed but not replaced: change them in the
decomp folder and build again.

### Character files that grow

The ARAM chunk is a stretch of ZZZZ.dat the game reads into sound memory whole
when it starts. A file in it that no longer fits its place goes after the
chunk's end, and `crates/mssb-core/src/aram.rs` makes the chunk longer: it changes
the chunk's record in main.dol and the size `initAramCharacterFileCache` asks for
in its code, and moves the files that follow the chunk to the end of ZZZZ.dat.
When the last such file is restored or fits again, everything goes back where it
was. All of them together can take 1 MB. The rest of sound memory belongs to
the stadium being loaded, the save file and movies.

The game also sets main memory aside by the size of the disc's copy of a file,
not the one in the chunk. `crates/mssb-core/src/buffers.rs` refuses a change that
would be loaded into too little:

- A model with colour variants (Toad, Shy Guy, Koopa Troopa...) can only be as
  large as each colour's own `char/<colour>/model.dat`.
- A colour's `textures.dat` is laid over the textures of the first colour's
  model, so it can only be as large as those.
- A character's hand and glove or pose files together can only be as large as
  its largest `char/<character>/hand_*.dat`.
- Practice loads low-detail models (`model_lod.dat`) into fixed memory: 76,864
  bytes for the characters it puts in the field, and 81,536 for all others.

For all but the last, the editor makes the other files larger along with the one
you change (`crates/mssb-core/src/together.rs`). They are filled up with zeros and
keep what is in them. They are listed on the Changes page, and go back to their
originals once no file needs the room. `mssbtool` does the same, and lists them.

A colour's own `char/<colour>/model.dat` has the same textures as its
`aram/char/<colour>/textures.dat`, and the game draws the second ones. Changing
either changes both. The shape comes from the first colour's model.

The chunk can't be made longer
while a character slot is cloned, and slots can't be cloned while it is longer.

### Character tables

`crates/mssb-core/src/chars.rs` names the two DOL tables that define the 54 playable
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

The **Characters** page lists the game's 32 characters (`crates/mssb-core/src/roster.rs`,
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
vertex sets for the hand (`crates/mssb-core/src/handpose.rs`): the batting hands
(`L/R_hand07`, 556 triangles) model the bat as triangles collapsed onto the
palm, and two of their twelve poses pull it out into a 1.8-unit bat gripped
in the fist; the simpler `L/R_hand00` hands have three poses (open, holding
the bat, hidden). The animation event tracks (sub-items 4..6 of each slot,
codes 0x64xx) choose the pose per frame. Goomba, Paragoomba and Petey, who
have no hands, have the bat itself in their hand slots. The viewer's "with
bat" attachment and the "with bat" equipment chips on the Characters page
apply the bat pose (`pose=` on the `.glb`/`.dae`/`.obj` routes).

### The Stadiums page

The **Stadiums** page (`crates/mssb-core/src/stadiums.rs`, `/api/stadiums`) lists the seven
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
(`crates/mssb-core/src/placement.rs`: Mario Stadium's five palms, Bowser Castle's six
Thwomps and star panels, Wario Palace's Chain Chomps, sandstorms, bench
plants and sand stars; Mario Stadium's day and night makes of the boat and
palm follow the shown file's sky). Props the game only moves from code
(Piranha Plants, Peach's blocks, barrels, the Klaptrap, Toy Field's panels)
have no resting place and are left out of the scene; picking the pack shows
every object on its own, with only that object's animations on offer (a
bank is bound to the model whose skeleton it moves, and the backend drops a
bank asked for on any other). The props' banks use animType 0x2B (scale +
rotation + translation, see `crates/mssb-core/src/anim.rs`). The variants are labelled day or night from the sky dome's
texture (Mario Stadium: two day files and a night one; Bowser Castle: two
dark files and a daylight practice field); what separates two day files is
still unknown. The night look is baked into the geometry: every stadium mesh
carries per-vertex colours (GX RGB565/RGB8/RGBA4 arrays, now exported as
glTF COLOR_0), and the night file's average about half the day file's, which
is where the shadows and lighting live; the skeleton sections only differ in
object positions. The collision overlay is off until asked for. Each pack also has a collision mesh
(`crates/mssb-core/src/collision.rs`): a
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
place inside the ARAM chunk when the source fits the target's span and no
other slot uses that rig (the
chunk is packed tightly, and a clone does not make it longer); the body
model is copied in place as well when the target's own model has no other
user and the source has no recolour, otherwise the clone shares the
source's model through the slot table. Sub-items are shared. `--share`
writes no data at all. The index shows the
copies under the target character; `restore-character` puts every table and
in-place byte back exactly. See `crates/mssb-core/src/clone.rs`.

## Custom music

The [MSSB-Custom-Music](https://github.com/LittleCoaks/MSSB-Custom-Music)
tool is ported into `crates/mssb-core/src/music/` (its encoder, resampler and
installer; its tests run with `cargo test -p mssb-core`). It needs a **writable
game dump** with `snd/my_snd_h`:

```bash
mssbtool editor game "D:\games\Mario Superstar Baseball.iso"   # or an extracted folder
mssbtool editor dump --only snd/      # extracts snd/ and sys/ beside the ISO (~180 MB) and pairs them
mssbtool editor dump                  # or the whole disc (1.4 GB), the folder Dolphin can boot
mssbtool editor music list
mssbtool editor music install song.mp3 --track mario_01_h.adp
mssbtool editor music restore --track mario_01_h.adp
mssbtool editor music --root "D:\dumps\GYQE01\files" list   # another dump, for this command only
```

Any audio the built-in decoder (symphonia) can open is conformed to 48 kHz
16-bit stereo, encoded to DTK ADPCM (bit-exact decoder, encoder within 0.03 dB
of Nintendo's `trkmake`), and written over the track after backing up the
original once. A song can have any length: the DOL's table of tracks has a
length for each, but the game doesn't read it and streams the whole file.

The **Audio** page's *Music* tab does the same with a file drop zone, progress
bar, a player for every track, and restore buttons.

## Models

`crates/mssb-core/src/c3.rs` parses Nintendo CharPipeline (C3) **GeoPalette** sections
(the `0x005BBC61` sections of a container) following roeming's
MSSB-Export-Models: descriptors, display-object layouts, quantized
position/normal/UV arrays, display-state lists and GX display-list primitives
(quads, triangles, strips, fans). Every parseable section is exported as a
binary glTF with its textures embedded (texture indices in the display states
index the container's texture table), as COLLADA (`crates/mssb-core/src/dae.rs`) with the
PNGs beside it, or as OBJ + MTL + PNGs. The console draws a triangle whose corners
run clockwise, and these formats want the opposite, so an export turns every
triangle around.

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
polygon offset, additive blending and drawing in the order of the file. Without it a stadium's
infield comes out under black blobs with the layers tearing into each other.

**Masked layers.** Some draws use two textures, each on coordinates of its own:
the first is only a mask, and the second is the picture seen through it. The
emblem in Yoshi Park's outfield and the grass around its bases are one grass
picture seen through different masks. A texture stays bound until the file
binds another, so such a draw may name only one of the two. A glTF export has
the two combined as the material's texture, for programs that know nothing of
this, and also both originals: `extras.maskedLayer` holds the numbers of the
`mask` and `picture` textures, and `TEXCOORD_1` places the picture. The viewer
uses the originals. COLLADA and OBJ have the combined texture only.

**Overlays.** Other draws lay a second texture over their own, again on
coordinates of its own: the shade on the stands in Mario Stadium and Peach's
Garden, the dirt around Yoshi Park. The overlay's alpha says how much of it to
use, and it is mixed with, added to or subtracted from what is below. Some have
a third texture that thins the overlay out. No single texture can stand for all
this, so a glTF's material shows only the lowest one in other programs, and
`extras.overlay` describes the rest: `blend` (`mix`, `add` or `subtract`), the
`picture` and the `mask` if there is one, each with its glTF `texture`, its
`texCoord` set and `alphaFromBrightness`. The viewer draws them. COLLADA and OBJ
leave the overlay out, though its picture is among the exported textures.

glTF and COLLADA also carry the skeleton, the skin and the animation banks (see
below); OBJ is geometry only, so it comes out in the bind pose split into its
named parts.

## Audio

Two ADPCM flavours are decoded to WAV on the fly (`crates/mssb-core/src/dsp.rs`):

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

## Desktop app and packaging

The editor is a Tauri v2 app in `crates/mssb-editor`. It has no HTTP server and
no browser mode. The window loads the UI through a custom `mssb` URL scheme,
and the same scheme serves the `/api/...` routes. Native file dialogs and file
drops go through the app. Long jobs (indexing, extraction, building, music
install) run in the background, and the UI polls their progress.

To run it from source, build the UI once and then start the app:

```bash
cd frontend && npm ci && npm run build && cd ..
cargo run --release -p mssb-editor
```

To make an installer, install the Tauri CLI and build from the app's folder.
The UI must be built first, as above:

```bash
cargo install tauri-cli --version "^2" --locked
cd crates/mssb-editor
cargo tauri build
```

`cargo tauri build` makes an NSIS installer on Windows, a .dmg on macOS, and an
AppImage and a .deb on Linux. The Windows installer installs for all users in
`Program Files\MSSB Editor`, the folder versions up to 0.4 used, and first
removes a 0.4 install silently (`crates/mssb-editor/windows/installer-hooks.nsh`)
so an update leaves one copy.

Releases are made by pushing a tag `vX.Y.Z`, where `X.Y.Z` matches `version`
under `[workspace.package]` in the root `Cargo.toml`. `.github/workflows/release.yml`
builds the installers and publishes them as a GitHub Release. It also attaches
`mssbtool` on its own (`mssbtool-windows-x86_64.exe`, `mssbtool-macos-universal`,
`mssbtool-linux-x86_64`), for a decomp folder's build to download. Its `editor`
commands need this repo's `index/` folder as well: set `MSSB_EDITOR_DATA` to the
folder that holds it.
`.github/workflows/ci.yml` builds the UI, then runs `cargo fmt`, clippy and the
tests on Linux, Windows and macOS, and a frontend type check.

The installed program keeps its settings and cache in `%APPDATA%\MSSB Editor`
and writes exports to `Documents\MSSB Editor\extracted`, so uninstalling never
touches your work. On macOS the output is a .dmg.

**Updates.** The program checks the newest GitHub Release when it starts
(`crates/mssb-core/src/update.rs`; a setting in Game and settings turns the check
off, and a button runs it by hand). When a newer version exists a bar appears
at the top; Install downloads the installer for your platform into the data
folder and starts it: on Windows the setup upgrades in place, on macOS the disk
image opens for a drag to Applications and the editor quits, because Finder
won't replace a running program. A development build only reports
updates.

The app binary opens the window. The command line is a separate program,
`mssbtool`, with the same `editor` commands as before (for example
`mssbtool editor list --kind hvqm4`). The app icon (a black-and-white
baseball) is in `crates/mssb-editor/icons`, and the UI's favicon is
`frontend/public/favicon.svg`. Users pick their own ISO or extracted folder on
Game and settings the first time; `config.json` and the cache go to
`%APPDATA%\MSSB Editor`, exports to `Documents\MSSB Editor\extracted`.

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
is called: its `config/<ID>/assets.txt` gives every file the game loads by a
record a path such as `aram/char/mario/model.dat` or
`stadium/mario_stadium.dat`, the decomp's C source names the file by a macro
made from it, and a decomp folder extracts the files into an `assets/` folder under
the same paths. The editor ships a copy for the American and Japanese releases
(`index/assets_<ID>.txt`; refresh them with `mssbtool editor update-asset-list`, or pass a mssb-dtk checkout) and
*All files* shows those paths as a folder tree. The streamed music keeps
its disc path (`snd/my_snd_h/...`). The European release and the demos borrow the
American names wherever a file sits in the same table slot. What follows is
the editor's own naming, still used for what the list leaves out (the
unreferenced files) and to match the list to every build.

The game has no file names, only descriptor tables, so names come in two
layers. The **tables** carry real symbol names in the decomp
(`CharacterFiles[54][19]`, `AramCharacterFiles`, `CharacterHandFiles`,
`CommonUIFiles_inGame`, `StadiumPropFiles`...): `index/symbol_names.json`
records each one with what its index means, the code that reads it and how
sure that is, plus the symbols still waiting for better evidence. Every
**file** then gets a path built from its table slot (`crates/mssb-core/src/names.rs`):
`char/waluigi/model` is `CharacterFiles[11][0]`, `char/waluigi/anim_motb` its
batting bank (the track's development file name), `char/mario/handpose_batting`
a hand-pose track, `char/shared/handpose_event_set_03` a shared event set.
Files outside the character tables are named after the asset name embedded in
them or their community name (`stadium/...`, `prop/...`, `tex/...`,
`audio/group_30`); unreferenced files take the name of the file they copy
(`unreferenced/...`), a cloned slot's own files are `displaced/...`, and the
few that nothing identifies are `unidentified/<kind>_<offset>`. The path shows
in the details pane, the search box and `mssbtool editor list`.

### What the unreferenced files are

About 40% of the archive is never named by a descriptor. `crates/mssb-core/src/twins.rs`
works out what it is when the index is built (or with `mssbtool editor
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
| `songs` | 2 | MusyX song containers (19 + 1 sequenced songs), played with the game's own instruments and exported as MIDI |
| `text` | 6 | text string tables, decoded to strings (see below) |
| `roster` | 1 | the character stat table and preset line-ups |
| `musyx` | 48 | MusyX sound groups from the `audioFileTable` table: 47 sound-effect groups (875 effects, 1,300 samples) and one instrument bank |
| `unknown` | 175 | |
| `dtk-adpcm` | 17 | disc `.adp` music (not in the archive; ids 10000+) |

About 9,300 textures are decodable across all entries. Sixty entries carry a
community name (`index/known_names.json`: the three movies, the stadiums, and
the "First Found <character>" model files); the app and `list` show it in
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
same scheme as the decomp repo's LZSS decompressor; `crates/mssb-core/src/lzss.rs`
implements it. Two parameter sets occur: `0x040B`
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
`crates/mssb-core/src/anim.rs` documents the layout. The important findings: keyframe
settings hold a quaternion (4 x s16, 14 fraction bits) when `animType & 8`
and a translation (3 x s16, fraction bits from `quantizeInfo`) when
`animType & 1`; tracks are keyed by bone id, and all the bones with an id follow the
first track that has it; the animation *replaces* the bone's rest rotation. The skin section (`sHdr`) maps ranges of the body's
interleaved position array to bones by their pre-order index in the actor's
tree, with source vertices equal to the rest pose, so it exports as ordinary
glTF skinning.

The game smooths most tracks between their keys (squad for rotations, Bezier or
Hermite for the rest), with tangents stored beside the keys. `anim_curve.rs` is a
port of the decomp's `animPipe.c`. Bone poses read from the game's memory during a
play in Dolphin match it to single precision. glTF and COLLADA exports get extra
keys on whole frames where straight steps, or Blender's way of blending rotations,
would show something else by more than 0.001 radians or units. An animation runs at 30
frames a second, and the game shows the half frames too. The exports don't check
those: about one track in eight is more than a degree off on one of them. **Set a Blender scene to 30 frames a second before you import
a .glb**: at Blender's own 24, its export moves the poses and changes some lengths.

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
"Export model" and `mssbtool editor model --format dae` write beside the file.

### MusyX sound groups

The game's sound effects run on Factor 5's MusyX engine (the decomp has its
source under `src/Musyx`). The 48 files of the `audioFileTable` table are
group files: four sections (project, sample directory, pool, sample data)
that `sndPushGroup` takes as-is. `crates/mssb-core/src/musyx.rs` documents the layout;
in short, the project's FX table maps a sound-effect id to a macro, the
macro's `START_SAMPLE` steps name the samples, and the sample directory
gives each sample's offset, rate, base note, loop and DSP-ADPCM
coefficients. The Audio tab lists every sample of a group with the effects
that use it, and a button per effect plays its sample. Thirty-four of the
groups are character voice sets (13 lines each); which character each
belongs to is not yet known.

Any group also downloads as a **SoundFont 2 bank** (`crates/mssb-core/src/sf2.rs`,
`/api/entry/<id>/soundfont.sf2`): the samples become the `smpl` chunk and the
macro / layer / keymap graph becomes preset and instrument zones, so the game's
instruments open in any sampler. A song group's normal pages land in bank 0 and
its drum pages in bank 128; an sfx group gets one preset per FX-table entry.
A file that has both, such as `group_28.dat`, gets the instruments in those
banks and the effects from bank 1 on.
Pitch follows what the game plays - the sample's base note is the root key,
`ADD_KEY` and layer/keymap transposes become `coarseTune`, cents become
`fineTune`, and a macro whose `SET_KEY` pins the pitch gets `scaleTuning` 0 -
and the macro's curve table becomes the volume envelope. The format has no place
for the game's reverb, and its envelopes fall in dB where the game's fall in a
straight line, so a sampler comes close but isn't the same.

**Replacing a sound:** *Replace…* beside a sound on the **Sounds** page (or a
file's Audio tab) takes a WAV, MP3, FLAC or other audio file. It is resampled to
the original's rate, or one you pick, and encoded to DSP-ADPCM
(`crates/mssb-core/src/dspenc.rs`). A looping sound uses the loop points saved in
the WAV, or else repeats from its start. 176 of the samples are in more than one
group, and the game plays whichever copy it loaded first, so the editor changes all
of them. *Restore* puts one sound back.

MusyX has 8 MB of audio memory for every group loaded at once. A match loads the
voices of all 18 players and comes within 416 KB of filling it in the unmodified
game. Past the end the engine plays the wrong data without an error, so the editor
adds up the largest combination of groups for a match, a minigame, practice and the
menus, and refuses a sound that wouldn't fit (`crates/mssb-core/src/soundedit.rs`). A
group can also grow by no more than 512 KB, since how much main memory is free while
it loads isn't known.

### Sampled music in the sound groups

Three MusyX groups carry music as plain samples rather than sequences, stored
as separate left and right samples of equal length: group 0 is the
Dictionary music (a 34.7 s loop), group 32 holds the main menu music (a
76.6 s loop, samples 34+35) and group 53 a 20.7 s pair plus a 4 s jingle pair. The Audio tab
shows such a pair as one stereo player with a stereo WAV download
(`/api/entry/<id>/audio/<n>/stereo.wav`).

### Movies

The three cutscenes are HVQM4 1.3 (Hudson's codec, 640x448 at 30 fps with
32 kHz ADPCM audio). They are decoded in Rust (`crates/mssb-core/src/hvqm4.rs`),
ported from the decoder in mssb-dtk, so no compiler or helper program is needed.
The decoded movie goes into the cache (`crates/mssb-core/src/movie.rs`) as
JPEG frames with an index, plus the audio as WAV; the Movie tab then plays it
with the audio element as the clock and frames drawn on a canvas.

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
editor.

### Sequenced songs

The jingles of a match, such as those for a home run or the end of the game,
are not recordings. They are MusyX sequences in two files that game.rel names:
one with the 19 songs of a match and its minigames, and one with the single song
of practice. A match plays them with the instruments of sound group 29, in
`group_28.dat`, and practice with those of group 54, in `group_28_practice.dat`.
The names come from `MUSIC_TRACK` in the decomp. `crates/mssb-core/src/song.rs` documents the arrangement
layout, decodes the notes, controllers, pitch bend and loops, and writes standard
MIDI files with the tempo track and one track per channel at 384 ticks per quarter.
Program numbers are the group's instrument slots, so a General MIDI player
substitutes its own sounds. A loop is a pair of markers, `loopStart` and `loopEnd`.
Each song also downloads as MIDI or WAV; *Export MIDI* writes them all.

To change a song in a music program such as Ableton Live or FL Studio, download its
**Kit** and bring the result back with **Import MIDI**. The kit has the MIDI file, a
recording, a Read me, and the game's instruments twice: as a SoundFont, and as WAV
files whose `smpl` chunk has the base note and the loop.

- The import takes one MIDI file, or several with a part in each, since some programs
  export one clip at a time. The page lists the parts, and you pick an instrument, volume,
  pan, reverb and starting place for each. *Listen* plays the song or one part with the
  game's instruments, before anything is saved.
- What a file leaves out is filled in. A part whose name still says *Part 3* gets the
  instrument and levels of part 3 of the original. Others get a suggestion from their name
  or General MIDI number. The tempo and the loop can come from the file, from the original
  or from you, with the loop in bars and beats.
- A song has room for 15 parts and one drum kit. Notes or drums that an instrument
  can't play are listed. The sustain pedal becomes longer notes. Glides between notes and
  chorus are left out, because the game's player doesn't do them.
- The game's own names for the instruments aren't known. The names on the page describe
  how they sound, and are guesses.
- The game fades a song out when the next scene starts, so a longer song is cut off there.
  In a test, the home run song got about five seconds. The star chance cutscene is the
  exception: no other music starts until its song has ended, so it can't have a loop.
- All songs of a file share 128 KB, which a match had room for in a test. The original
  file is 39 KB, and a long song takes about 100 KB for 16,000 notes.

All 20 songs come back from their own MIDI files with the same notes, controllers, tempo
and loop. Three of them were played in Dolphin after that, and the recordings are the same
sample for sample. `songimport.rs` reads the parts and `songmake.rs` writes the game's format.

The Songs tab also *plays* a song. `crates/mssb-core/src/player.rs` does what MusyX and the
console's sound chip do, step by step from the decomp's source: the macros,
envelopes, vibrato, volume curve, pan law, sample filter and reverb. It starts a
song as the game does, with the volume from the game's `sequenceMix` table. All 19
songs of a match and the one of practice were recorded from the game in Dolphin,
with the crowd and the effects silenced, and laid over the player's output. They
match in notes, timing, pitch, balance and reverb, and what is left over is 23 to
61 dB quieter than the song.

What is different on purpose: the loudest point of a WAV is always at 90%, and the four
songs that repeat until the game stops them play their loop twice and then fade.
Not modelled, because no song of the game uses it: the chorus, glides between
notes, and the limit of 48 music voices.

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
which nearly every string switches on first, a word is a place in an 11-px
grid in ASCII order without the backslash (`glyph` in `text.rs`); with the proportional font, words go through
bank 0's remap table (its string 7) or, at 0x8000 and above, name a 22-px
cell directly. `crates/mssb-core/src/text.rs` decodes them; `crates/mssb-core/src/textrender.rs`
draws them with the game's own font pages (the four textures of entry 78,
once mislabelled a title-screen pack), the icon pack after bank 0, and the
width, offset and colour tables found in main.dol by their contents. The
Text tab shows every string decoded with the control words as tags or drawn
as the game draws it in any of the four styles, searches this table or all
of them, and downloads a .txt (`/api/entry/<id>/text`, `/text/<n>.png`,
`/text.txt`, `/api/text/search?q=`).

*Edit* changes a string, with control words as tags such as `<A>` or `<red>` and
a preview in the game's font. A string can be any length: the table is written
again around it, and the game gives each table the memory its size asks for.
Many strings are stored twice, so an edit offers to change the same text in the
other places too. The strings the engine reads its own numbers from are locked.

The Japanese version writes each full-width character as a cell number of its
font page. The editor shows and takes the characters themselves: the kana,
full-width letters, digits and signs, and the kanji the page has. A plain letter or
digit is a half-width one. A character the page lacks is refused with a message.
The kiosk demos' text can't be edited yet.

Inserted values draw as 0 and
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
`crates/mssb-core/src/presets.rs` parses both; the Stats & line-ups tab shows the stat
table, the chemistry grid and the line-ups (`/api/entry/<id>/roster`).

### Data tab

Every ZZZZ.dat file that is not media gets a Data tab: the bytes in rows of
a stride guessed from where they repeat (usually a table's record size,
`crates/mssb-core/src/structview.rs`), each 4-byte column read as floats when every row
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
are decoded and encoded by `crates/mssb-core/src/gx.rs`. Mip levels follow the base level
contiguously, each at the block-rounded size of its dimensions, so a record
with `mip levels = n` owns `n + 1` levels. A few tables reserve fewer bytes
than the block-rounded size (the last block row of an odd-sized C8 image runs
into the next texture) and some records share pixel data.

### Dolphin texture packs

Every texture can be exported under the name Dolphin gives it when dumping
(`crates/mssb-core/src/dolphin.rs`): `tex1_<w>x<h>[_m]_<hash>[_<palette hash>]_<format>.png`,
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

### Replacing 3D models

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
dimensions instead of resampling it. `crates/mssb-core/src/rebase.rs` then rebuilds the
texture table with new data offsets (mip levels are kept as far as the new
size allows, records that shared pixels or a palette keep sharing) and
rebuilds the section container around it: every section addresses its own
contents relative to its own start, so the sections after the table simply
slide along, 32-byte aligned, and the header's slot order is kept. Models
refer to textures by index, so nothing else changes. The longer file is
appended to ZZZZ.dat and its descriptors repointed as for any replacement.
Files in the ARAM chunk (the character body models and texture sets) can take
more room too, within the limits under *Character files that grow*.

## Layout

Per-user files (`config.json`, `cache/`, `extracted/`) live in the platform's
app-data folder (`%APPDATA%\MSSB Editor`, `~/Library/Application Support/MSSB Editor`,
`~/.local/share/mssb-editor`); `MSSB_EDITOR_HOME` overrides that. The shipped
read-only index is found through `MSSB_EDITOR_DATA`, else beside the
executable, else by walking up from the executable to a folder that has
`index/GYQE01.json` (development). See `crates/mssb-core/src/config.rs`.

Tests are Rust. `cargo test --release` runs the unit tests. The tests that need
the game's code files read them from `MSSB_ORIG_DIR` (an extracted disc with
`sys/main.dol` and `files/aaaa.dat`) and skip when it is unset. The whole-backend
check is:

```bash
MSSB_GAME=<iso or folder> cargo test --release -p mssb-core --test reference
```

It compares every entry with `tests/reference/GYQE01.json`.

`MSSB_GAME=<iso or folder>` overrides config.json for any run of the program or
a script, without changing the saved setting.

The Cargo workspace is at the root: `cargo build --release`.

```
crates/
  mssb-core/      the library: disc images (nod: ISO, RVZ, CISO, ...), FST, LZSS, ZZZZ.dat
                  extraction and packing, record rewriting, aaaa.dat / REL packing, ISO writing
  mssb-editor/    the Tauri app: the window, the `mssb` scheme and the /api routes
  mssbtool/       the command line: `mssbtool editor <cmd>` and the build tools a decomp folder runs
frontend/         the Svelte + TypeScript UI (npm; builds into frontend/dist)
index/            the American and Japanese indexes, asset lists and source indexes, symbol names
docs/             how to add files to the game
samples/          a small mod that adds a picture
tests/reference/    GYQE01.json, the reference hashes
extracted/        output folder (ignored)

crates/mssb-core/src/
  disc.rs         find ZZZZ.dat (file or inside the ISO), FST parsing, decomp-repo path
  versions.rs     which build of the game a disc is (USA / Europe / Japan / the kiosk demos)
  layout.rs       find that build's descriptor tables in its main.dol
  lzss.rs         decompressor
  index.rs        scan executables for descriptors, verify, build/load the index
  formats.rs      identify contents: container / textures / HVQM4 / ADPCM / anim bank
  gx.rs           GX texture decoding/encoding + PNG writer
  image.rs        PNG reader (stdlib only) and resampling
  texedit.rs      in-place texture replacement inside an entry
  dsp.rs          DSP-ADPCM and DTK audio decoding + WAV writer
  hvqm4.rs        HVQM4 decoder; movie.rs the movie cache; mp4.rs the built-in MP4 muxer
  musyx.rs        MusyX sound groups: sfx -> macro -> sample, sample decoding
  sf2.rs          MusyX groups -> SoundFont 2 banks
  soundedit.rs    replacing samples in MusyX groups, and the audio memory check
  dspenc.rs       DSP-ADPCM encoder
  song.rs         reads MusyX sequenced songs; songmake.rs writes them
  midi.rs         writes and reads MIDI files; songimport.rs songs from MIDI
  songkit.rs      a song packed for a music program; instruments.rs what the instruments are
  text.rs         text string tables -> strings (glyph codes and control words)
  presets.rs      the character stat table and preset line-ups
  structview.rs   stride and column guesses for undecoded files (the Data tab)
  player.rs       plays a sequenced song as MusyX does
  render.rs       the instruments of a sound group, and songs as WAV
  resident.rs     warns when edits move the code modules in memory, where Rio's codes look
  c3.rs           C3 GeoPalette model parsing, actors, OBJ and glTF export (rigged)
  dae.rs          COLLADA export: geometry, skeleton, skin, animation clips
  glb.rs          reads glTF files; geo.rs and surface.rs write the game's models
  remodel.rs      a new model from a glTF file; rigged.rs its bones and shapes
  skin.rs         bone weights; morph.rs the shapes of faces and hands
  model_import.rs puts a new model in a file; park_collision.rs walls and ground
  park_size.rs    whether stadiums and characters fit in the game's memory
  change.rs       writes all the files of one edit, or none
  anim.rs         ANIM banks and skin files
  store/          index + archive + cache + extraction
  catalog.rs      groups entries into characters / stadiums / menus / ... for the UI
  chars.rs        the DOL character tables (54 slots x 19 sub-files, master descriptors)
  edit.rs         replace / restore entries: LZSS encode, write, repoint descriptors, backups
  clone.rs        character cloning on top of edit.rs
  added.rs        the files a decomp folder adds to the game, and their C names
  store/added.rs  the same files as entries beside the game's own
  modtoml.rs      a decomp folder's mod.toml: the built ISO's own game ID and title
  newmod.rs       start a code mod: a new copy of mssb-dtk
  places.rs       where a built game keeps its files, from the records in its code
  aram.rs         makes the ARAM chunk longer for files that outgrow their places
  buffers.rs      refuses files the game would load into too little memory
  together.rs     the other files that change with a character's: its colours, and room
  copies.rs       the second copy some files have in the ARAM chunk
  values.rs       tables of numbers in the game's code: read, save, restore
  ctable.rs       finds and rewrites the numbers and strings of a table in C source
  ctext.rs        text in `char` arrays: Shift-JIS and C string literals
  cver.rs         the source as one release sees it: #if VERSION and US_JP() macros
  srcindex.rs     reads the tables and their callers out of mssb-dtk's source
  soundnames.rs   names for sound groups and effects, from the decomp
  music/          the custom music installer
  config.rs       shipped vs per-user locations

crates/mssb-editor/src/
  main.rs, lib.rs the app: opens the window, serves the mssb scheme
  ctx.rs          application state and background jobs
  http.rs         requests and responses for the mssb scheme
  routes/         one file per group of /api routes

crates/mssbtool/src/editor/   the `mssbtool editor` commands
```
