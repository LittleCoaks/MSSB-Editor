# Working on the editor

This page is for people who change the editor itself: how to build, run, test and release
it, and what each source file does.

## Build and run

The editor is a Tauri v2 app in `crates/mssb-editor`, with its logic in the Rust library
`crates/mssb-core` and its pages in Svelte and TypeScript in `frontend/`. Building it needs
Rust and Node.js. ffmpeg is optional, for MP4 export.

Build the pages once, then start the app:

```bash
cd frontend && npm ci && npm run build && cd ..
cargo run --release -p mssb-editor
```

`cargo build --release` in the root builds everything, including the command line
(`mssbtool`, see [The command line](command-line.md)).

The app has no HTTP server and no browser mode. The window loads the pages through a custom
`mssb` URL scheme, and the same scheme serves the `/api/...` routes. Native file dialogs
and file drops go through the app. Long jobs (indexing, extraction, building, music
install) run in the background, and the pages poll their progress.

The app icon, a black-and-white baseball, is in `crates/mssb-editor/icons`. The pages'
favicon is `frontend/public/favicon.svg`.

## Work on the pages

Start the development backend and the Vite server in two terminals:

```bash
cargo run --release -p mssb-editor --example dev_server   # plain HTTP on 127.0.0.1:8460, development only
cd frontend && npm run dev                                 # Vite with hot reload, proxying /api to 8460
```

`npm run build` writes `frontend/dist`, and `npm run check` runs svelte-check and tsc.

## Folders and settings

| what | where |
| --- | --- |
| settings (`config.json`), `cache/`, `updates/` | the data folder: `%APPDATA%\MSSB Editor` on Windows, `~/Library/Application Support/MSSB Editor` on macOS, `~/.local/share/mssb-editor` on Linux |
| exports (`extracted/`) | `Documents\MSSB Editor\extracted` on Windows, the data folder elsewhere |

Uninstalling the editor leaves both alone. See `crates/mssb-core/src/config.rs`.

| variable | effect |
| --- | --- |
| `MSSB_EDITOR_HOME` | the data folder, exports included. Set it to a temporary folder for every test and trial run |
| `MSSB_EDITOR_DATA` | the folder that holds the shipped `index/`. Without it, the program looks beside itself, then in each folder above itself for `index/GYQE01.json` |
| `MSSB_GAME` | the game to use, an image or a folder, for one run. The saved setting stays as it is |
| `MSSB_DECOMP` | a copy of mssb-dtk, for symbol names when the index is rebuilt |

## Tests

```bash
cargo test --release
```

This runs the unit tests. Tests that need the game skip when it isn't given:

- `MSSB_ORIG_DIR=<folder>` is an extracted disc with `sys/main.dol` and `files/aaaa.dat`.
- `MSSB_GAME=<image or folder>` runs the tests on a whole game.

```bash
MSSB_GAME=<image or folder> cargo test --release -p mssb-core --test reference
```

This one checks the whole library. It compares what every file of the game decodes to with
the hashes in `tests/reference/GYQE01.json`. `--test samples` does the same for one export
of each kind, with `tests/reference/samples_GYQE01.json`. After a change that is meant to
alter an export, run it once with `MSSB_SAMPLES_UPDATE=1`.

On every push, `.github/workflows/ci.yml` builds the pages, then runs `cargo fmt`, clippy
and the tests on Linux, Windows and macOS, and a type check of the pages.

## Installers and releases

To make an installer, build the pages as above, install the Tauri command line and build
from the app's folder:

```bash
cargo install tauri-cli --version "^2" --locked
cd crates/mssb-editor
cargo tauri build
```

This makes an NSIS installer on Windows, a .dmg on macOS, and an AppImage and a .deb on
Linux. The Windows installer installs for all users in `Program Files\MSSB Editor`, the
folder that versions up to 0.4 used. It first removes a 0.4 install silently
(`crates/mssb-editor/windows/installer-hooks.nsh`), so an update leaves one copy.

To release, push a tag `vX.Y.Z` that matches `version` under `[workspace.package]` in the
root `Cargo.toml`. `.github/workflows/release.yml` builds the installers and publishes them
as a GitHub Release. It also attaches `mssbtool` on its own
(`mssbtool-windows-x86_64.exe`, `mssbtool-macos-universal`, `mssbtool-linux-x86_64`), for a
decomp folder's build to download. The `editor` commands of that copy need this repo's
`index/` folder too: set `MSSB_EDITOR_DATA` to the folder that holds it.

## Updates

The program checks the newest GitHub Release when it starts
(`crates/mssb-core/src/update.rs`). A setting on **Game and settings** turns the check off,
and a button there runs it by hand. When a newer version exists, a bar appears at the top.
**Install** downloads the installer for the platform into the data folder:

- On Windows the setup starts and upgrades in place.
- On macOS the disk image opens, for a drag to Applications, and the editor quits, because
  Finder won't replace a running program.
- On Linux the new AppImage is only downloaded.

A development build only reports updates.

## Source layout

```
crates/
  mssb-core/        the library: everything the editor knows about the game
  mssb-editor/      the Tauri app: the window, the `mssb` scheme and the /api routes
  mssbtool/         the command line: `mssbtool editor <cmd>` and the build tools a decomp
                    folder runs
frontend/           the Svelte and TypeScript pages (builds into frontend/dist)
index/              each release's index, asset list and source index, and the names of
                    tables, files and sounds
docs/               these pages
samples/            a small mod that adds a picture
tests/reference/    hashes that the tests compare with
```

### crates/mssb-core/src

```
The disc and the archive
  disc.rs           disc images through nod: ISO, RVZ, CISO and others
  fst.rs            the disc's file table: read and build
  game.rs           where the game is, and how to read its files
  versions.rs       which release of the game a disc is (USA, Europe, Japan, the kiosk demos)
  layout.rs         finds that release's descriptor tables in its main.dol
  dol.rs            main.dol's addresses as file offsets
  aaaa.rs           aaaa.dat, which holds the code modules (RELs)
  pack.rs           writes aaaa.dat and a main.dol that points at it
  builddisc.rs      writes an ISO or an extracted folder with changed files
  foldiso.rs        an extracted game as an ISO (Make ISO)
  lzss.rs           the game's compression, both ways
  index.rs          scans the code for descriptors, checks them, builds and loads the index
  twins.rs          works out what the files are that no record points at
  formats.rs        tells what a file holds: container, textures, movie, animation bank...

Names
  names.rs          the paths the editor gives files
  assetlist.rs      mssb-dtk's list of the files in ZZZZ.dat
  catalog.rs        groups files into characters, stadiums, menus and so on
  chars.rs          the character tables (54 slots x 19 files, master descriptors)
  roster.rs         the 32 characters and their colours
  stadiums.rs       the seven parks with their versions and objects
  placement.rs      where a park's objects stand
  soundnames.rs     names for sound groups and effects, from the decomp

Pictures and text
  gx.rs             GX texture decoding and encoding, and a PNG writer
  image.rs          PNG reader and resampling
  texedit.rs        puts a new picture in a texture's place
  rebase.rs         rebuilds a file around a texture of another size
  dolphin.rs        the names Dolphin gives textures
  thumbs.rs         small previews
  text.rs           the string tables
  textrender.rs     strings drawn with the game's fonts

Models and animations
  c3.rs             reads GeoPalette models and actors
  collision.rs      a park's walls and ground
  skin.rs           bone weights
  morph.rs          the shapes of faces and hands
  handpose.rs       the poses of a hand, with and without the bat
  anim.rs           animation banks and skin files
  anim_curve.rs     what the game shows between an animation's keys
  anim_write.rs     writes animation banks; anim_import.rs an animation from a glTF file
  gltf.rs, dae.rs   glTF, OBJ and COLLADA exports
  glb.rs            reads glTF files
  geo.rs, surface.rs  write the game's models
  remodel.rs        a new model from a glTF file; rigged.rs its bones and shapes
  model_import.rs   puts a new model in a file
  park_collision.rs   walls and ground from a glTF file

Sound, music and movies
  dsp.rs            DSP-ADPCM and DTK decoding, and a WAV writer
  dspenc.rs         DSP-ADPCM encoder
  musyx.rs          MusyX sound groups: effect -> macro -> sample
  sf2.rs            sound groups as SoundFont 2 banks
  soundedit.rs      replaces samples, and checks the audio memory
  soundgroup.rs     new sound groups for a mod
  song.rs           reads sequenced songs; songmake.rs writes them
  midi.rs           reads and writes MIDI files; songimport.rs songs from MIDI
  songkit.rs        a song packed for a music program
  instruments.rs    what the instruments are
  player.rs         plays a sequenced song as MusyX does
  render.rs         the instruments of a sound group, and songs as WAV
  music/            streamed music: audio reader, DTK encoder, installer, list of tracks
  hvqm4.rs          movie decoder; movie.rs the movie cache; mp4.rs the MP4 writer

Changing files
  edit.rs           replaces and restores files: compress, write, repoint, back up
  change.rs         writes all the files of one edit, or none
  clone.rs          character cloning
  aram.rs           makes the ARAM chunk longer for files that outgrow their places
  copies.rs         the second copy some files have in the ARAM chunk
  together.rs       the other files that change with a character's: its colours, and room
  buffers.rs        refuses files the game would load into too little memory
  park_size.rs      whether stadiums and characters fit in the game's memory
  resident.rs       warns when edits move the code modules in memory, where Rio's codes look

Values and tables
  values.rs         tables of numbers in the game's code: read, save, restore
  presets.rs        the character stat table and the line-ups
  structview.rs     guesses the shape of files nothing decodes (the Data tab)

Decomp folders
  decomp.rs         builds a copy of mssb-dtk
  project.rs        editing one: changes are files in its assets folder
  newmod.rs         starts a code mod: a new copy of mssb-dtk
  modtoml.rs        its mod.toml: the built ISO's own game ID and title
  places.rs         where a built game keeps its files, from the records in its code
  assets.rs         the files of ZZZZ.dat as loose files, and packed again
  added.rs          the files a mod adds to the game, and their C names
  srcindex.rs       reads the tables and their callers out of mssb-dtk's source
  ctable.rs         finds and rewrites the numbers and strings of a table in C source
  ctext.rs          text in `char` arrays: Shift-JIS and C string literals
  cstruct.rs        the structs of the C source
  cnames.rs         enum values and `#define`s; cmacro.rs macros that write a table row
  cver.rs           the source as one release sees it: #if VERSION and US_JP() macros
  elf.rs            symbols' addresses in a built ELF

The rest
  store/            what the app and the command line call: index, archive, cache, extraction,
                    models, songs, sounds and added files
  playtest.rs       starts the game in Dolphin or Project Rio
  cancel.rs         stops a long job
  config.rs         shipped and per-user folders
  update.rs         the check for a newer release
```

### crates/mssb-editor/src

```
main.rs, lib.rs     the app: opens the window, serves the mssb scheme
ctx.rs              application state and background jobs
http.rs             requests and responses for the mssb scheme
undo.rs             Undo and Redo
routes/             one file per group of /api routes
```

`crates/mssbtool/src/editor/` holds the `mssbtool editor` commands.
