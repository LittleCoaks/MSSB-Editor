# Decomp folders

A decomp folder is a copy of [mssb-dtk](https://github.com/ProjectRio/mssb-dtk), the game's C
source. Mods that change the game's code start here. This page covers starting a mod, building
and playing it, and the files the editor keeps in the folder.

## Start a code mod

1. Under **Game and settings**, open **Start a code mod**.
2. Enter a new folder under **New folder**, or pick one with **Choose where…**. Enter your disc
   image under **Your disc image**, or pick it with **Choose disc image…**. The disc image has
   to be an unmodified copy of the American, European or Japanese release, in any image format.
3. Press **Start the mod**.

The copy takes about 60 MB, and about 500 MB more with the disc extracted.

To put the mod on GitHub, fork mssb-dtk first. Open **I have a fork on GitHub** and give your
fork's address. The copy is then made from your fork.

With git installed, the new folder is a clone. A fork's clone gets mssb-dtk as the remote
`upstream`. Without git, the newest source is downloaded as a zip
(`crates/mssb-core/src/newmod.rs`).

A copy you already have opens with **Browse for folder…** under **Game and settings**. The
editor then asks for the disc image.

## Build and play

1. Change what you like. Edit assets and game values in the editor, and code in `src/`.
2. Press **Build**, then **Play**.

Building needs [Python](https://www.python.org/) and ninja (`pip install ninja`). The editor
says when one is missing. The build log opens at the top right and shows the compiler's errors.

**Play** starts the built ISO: `build/GYQE01/mssb.iso`, or `build/mssb-mod.iso` from an older
build script.

The build runs mssb-dtk's `configure.py` and ninja to compile the code. The editor then packs
that, and every changed asset, into `build/GYQE01/mssb.iso`
(`crates/mssb-core/src/decomp.rs`). A new `.c` file in `src/game`, `src/menus`, `src/main` or
`src/debug` is built without listing it.

The same steps from a terminal:

```
mssbtool decomp extract <folder> <disc image>
mssbtool decomp build <folder>
```

A folder with a `build.py` of its own is built with that instead. `python build.py --disc
<image>` extracts the disc into the folder.

## Releases

mssb-dtk builds the European (GYQP01) and Japanese (GYQJ01) releases from the same source.
Choose one under **Release** in the settings, then its disc image. Or add `--version GYQP01` or
`--version GYQJ01` to the two commands. One folder can hold all three. Each has its own files:

| | American | European or Japanese (`<ID>` is `GYQP01` or `GYQJ01`) |
| --- | --- | --- |
| assets | `assets/` | `assets_<ID>/` |
| what the build reads, and the originals for *Restore* | `orig/GYQE01/` | `orig/<ID>/` |
| the built ISO | `build/GYQE01/mssb.iso` | `build/<ID>/mssb.iso` |

The C source is shared, so a change there can reach all of them. The rest of this page names the
American folders.

## Adding files

A mod can add files of its own to the game, for its C code to load by name. **Add a file…** in
**All files** does it, and **Make a copy…** on a file's page. See
[Adding files to the game](added-assets.md).

## Game ID and title

By default the ISO keeps the original's game ID. To give a mod its own, put a `mod.toml` in the
folder's root and commit it:

```toml
game_id = "GYQE77"   # six characters, A to Z and 0 to 9
title = "My mod"     # optional: the name in the disc header, up to 63 plain characters
build_date = "now"   # optional, also without a game_id: the date stamp in the code
```

`build_date` is `now`, the time of the build, or a date (year, month, day) written exactly like
the original's, `Ver.05/07/23-11:48:04`. Without it the stamp stays the original one. It needs a
copy of mssb-dtk whose `configure.py` has `--build-date`.

The keys above are for the American release. Another release needs an ID of its own, in a table
named after it, and keeps the original's without one:

```toml
[GYQJ01]
game_id = "GYQJ77"
title = "My mod (Japan)"
```

The ID can't be another release's. A mistake in the file stops the build with a message. Without
the file, or without `game_id`, nothing in the header's ID or title changes. Keys the editor
doesn't know are ignored. The editor opens such an ISO as the release it was made from
(`crates/mssb-core/src/modtoml.rs`).

## Playing on Project Rio

Read this before you choose a new ID, or play a mod on Project Rio.

- Project Rio looks for `GYQE01` in its netplay game list, its Gecko codes and more. Expect
  Rio's own features not to work with another ID. Leave a mod meant for playing on Rio without
  one.
- Rio's codes are written for the original game's memory addresses. New C code can move the
  addresses, and so can a change in the size of five files the game keeps in memory from the
  start, such as the menu text. The editor warns about the files, not about the code
  (`crates/mssb-core/src/resident.rs`). Such a mod works in plain Dolphin and can crash in Rio
  with its codes on.
- A memory card save belongs to the ID that made it. The mod starts without the player's saves
  from the original, and can't share them.
- Dolphin keeps settings, codes and texture packs per game ID.

## Files in the folder

The editor puts what the build reads in `orig/`, and the game's data in `assets/`: the files of
ZZZZ.dat decompressed, under mssb-dtk's names, and the disc's music. mssb-dtk's git ignores
both. It also ignores `build/`.

A file is *replaced* when its contents differ from what the disc held
(`orig/GYQE01/assets.sha1`). Before the first change, the editor keeps the original in
`orig/GYQE01/editor_backup/` for **Restore**.

The editor reads the files from `assets/`. A replaced file or texture is written to
`assets/<path>`, and that is the whole edit until the next build. A file in the ARAM chunk that
outgrows its place makes the build lengthen the chunk (see
[Character files that grow](editing.md#character-files-that-grow)).

Game values are saved into the folder's C source. Character clones change tables the editor
doesn't write there, so it doesn't offer them.

The files that no record points at stay inside ZZZZ.dat. The editor lists them only when it can
read the disc image the folder was extracted from. That image is recorded in
`orig/GYQE01/disc_path.txt`. It has to be an .iso or .gcm. The editor can't change these files.
