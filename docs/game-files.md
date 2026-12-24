# The game: discs, versions and folders

This page covers the copies of the game the editor can open, the versions it knows,
and the files it writes. It is for people who set up the editor or try a build in
Dolphin or Project Rio.

## Setup: choosing the game

The editor needs your copy of the game. Choose it once on the Game and settings page, or
with `mssbtool editor game <path>`. The choice is saved in `config.json` in the data
folder (see [development.md](development.md#folders-and-settings)). Any of
these works:

- A disc image: .iso, .gcm, .ciso, .rvz, .wia, .gcz or .wbfs. Drag it onto that page, use *Browse for ISO...*, pick it in
  the in-page file explorer, or type the path. Everything can be viewed straight out
  of the image. Nothing is extracted.
- An extracted folder. Use Dolphin's *Extract Files* layout (`files/` and `sys/` side
  by side, or the `files/` folder itself) or a GameCube Rebuilder root (`&&systemdata/`).
  This is the writable form. Custom music, file and texture replacement and character
  cloning write into it.
- A decomp folder. This is a copy of the game's decomp, built from its C source. See
  [Decomp folders](decomp-folders.md).

Viewing works from all of them. Editing needs a folder.

When an image is selected, the page offers to extract it to `<iso name> (extracted)`
beside the image. It offers the whole game (600 MB) or only the music in `snd/`
(about 180 MB). The page pairs the two, so the image stays the read source while the
folder takes the writes.

The decomp repo is not required. The index ships with the program, and a rebuild
decompresses the RELs out of `aaaa.dat` itself. Symbol names are only added when the
decomp repo is present as a sibling `MSSB Decomp` folder or through `MSSB_DECOMP`.

Drag-and-drop of paths and the native Browse dialogs work in the app. The in-page
explorer is there when a native dialog is not available.

## Versions of the game

The disc's six-character id names the build. Both kiosk demos call themselves
`RELSAB`, so they are told apart by the country code in `bi2.bin`:

| id | key | what it is |
| --- | --- | --- |
| `GYQE01` | `GYQE01` | Mario Superstar Baseball (USA) |
| `GYQP01` | `GYQP01` | Mario Superstar Baseball (Europe) |
| `GYQJ01` | `GYQJ01` | Super Mario Stadium: Miracle Baseball (Japan) |
| `RELSAB` | `RELSAB-US` | the US/EU kiosk demo (157 MB archive) |
| `RELSAB` | `RELSAB-JP` | the Japanese kiosk demo |

They are all the same engine: the same archive format, the same descriptor tables,
the same 54 character slots. What differs is where those tables sit in `main.dol`,
because the code around them is a different size in each region. Nothing is written
down per version. [`layout.rs`](../crates/mssb-core/src/layout.rs) finds the tables in
whatever DOL it is given. These are the RELs' descriptors in `aaaa.dat`, the ARAM chunk
and the character sub-file table, the master, stadium and MusyX tables, the streamed
music table, and the small slot, glove and event tables. The small tables hold the same
values everywhere, so the code can search for them.

To see what it found for the game you have selected, run:

```bash
mssbtool editor tables
```

The American, European and Japanese discs ship with an index. Point the editor at any other
build, and the page offers to build that build's index once. A build takes a few
minutes. The demos take about two. The index is kept in the data folder as
`index/<key>.json` and reused from then on.

Two things are American-only. They degrade quietly on other builds:

- **Community asset names.** `index/known_names.json` is a list of offsets in the US
  `ZZZZ.dat`. These offsets mean nothing in another build, so those entries are named
  from their contents instead (embedded `.gpc` model names, the character tables)
  rather than "First Found Mario".
- **Decomp symbol names.** The index takes its symbols from the decomp's US build. On
  the others, entries are grouped by the descriptor table they sit in rather than by
  symbol.

## What ships, what is generated

The program never carries game data. The repository and the built binary contain only
the index (offsets, sizes, names) and the UI. Everything visual is produced from your
own copy after a game is selected:

- Thumbnails are made the first time a page asks for one. They are kept in
  `cache/<game>/v2/thumbs/`. The galleries draw models in 3D and keep those pictures in
  the app's own storage. A replaced entry's thumbnail is rebuilt. `mssbtool editor thumbs`
  fills the whole cache up front if you want it warm.
- Full-size textures, WAVs and models are decoded on demand into `cache/`.

`cache/` can be deleted at any time.

## Play

**Play** (top right) starts the game in Dolphin or Project Rio. Both take `-e <game>`.
Project Rio is a Dolphin fork. Play can start:

- a decomp folder's built ISO,
- a disc image as it is,
- an extracted folder, through its `sys/main.dol`. Dolphin boots that as the whole
  extracted game, so edits to a folder can be tried without making an ISO.

For a disc image with an extracted folder, Play starts the folder once something in it was
changed. If the folder has only part of the game, Play starts the original image and says
so. Make an ISO to play the changes then.

Rio and Dolphin are found where they usually install. Another path is set on Game and
settings and kept in `config.json` as `"dolphin"`.

## Make an ISO

**Make ISO…** (top right, for an extracted folder or a disc image with one) writes the game
with your changes to a new ISO, about 600 MB. Use it to play outside the editor. Files that
aren't in the folder come from the disc image. The ISO can't go inside the game's folder or
over the original image. `mssbtool editor make-iso <file>` does the same.

The ISO holds the whole game, so it isn't something to post online.

## Opening a built game

The index has the original game's places. In a build, files that grew are elsewhere.
[`places.rs`](../crates/mssb-core/src/places.rs) reads the records in `main.dol` and the
RELs when a game is opened. Added code moves the records themselves. They are found
through the ones around them that did not change. In an extracted copy whose records
moved, files can be viewed but not replaced. Change them in the decomp folder and build
again.
