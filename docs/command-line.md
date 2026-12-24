# The command line

The command line is `mssbtool`, in [`crates/mssbtool`](../crates/mssbtool). This page
lists its commands. It is for people who script the editor or build a mod from the
decomp.

Run the `editor` commands from the repository root with
`cargo run --release -p mssbtool -- editor <cmd>`. After `cargo build --release`,
`target/release/mssbtool editor <cmd>` runs the same commands. Scripts can rely on their output:
its format has stayed the same since the editor was a Python program.

The desktop app opens with `cargo run --release -p mssb-editor` (see
[development.md](development.md)). There is no separate server command.

## Examples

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

Extracted files go to the extracted folder. On Windows that is
`Documents\MSSB Editor\extracted`. Elsewhere it is `extracted/` in the data folder (see
[development.md](development.md)).

Names are `<id>_<archive offset>_<embedded name>_<module>_<symbol>.<ext>` so an entry can
always be traced back to the code that loads it. The embedded name (e.g. `stadium0`,
`packun`, `taru_clash`) comes from `.gpc`/`.tpl` strings the game left inside the files;
about half the entries carry one.

An extraction that asks for something decoded also writes the entry's own bytes, except
for a MusyX group. Its `.grp` says nothing the WAVs and the SoundFont do not, so it is
left out. `--raw` and the "Download raw file" button still write it.

## Editor commands

Every command below runs as `mssbtool editor <command>`.

### Browse the game

- `list`: List entries.
- `info`: Details for one entry.
- `hexdump`: Hex dump of an entry's (decompressed) contents.
- `layout`: Print the archive layout and coverage.
- `tables`: Show where this build of the game keeps its descriptor tables.
- `characters`: List the 54 character slots and their clone state.
- `modified`: List replaced entries.
- `game`: Show or set the game (an .iso/.gcm or an extracted folder).

### Extract and export

- `extract`: Extract one or more entries.
- `extract-all`: Extract every indexed entry.
- `textures`: Decode an entry's textures to PNG files.
- `wav`: Decode an entry's audio to WAV (disc .adp music or DSP streams).
- `model`: Export an entry's models (glTF binary, COLLADA and/or OBJ+MTL+PNG).
- `soundfont`: Export a MusyX group as a SoundFont 2 bank (.sf2).
- `collision`: Export what the ball and the players meet in a stadium as a glTF file (.glb).
- `dump`: Extract the game's files from the ISO into a Dolphin-style folder (needed for
  editing).
- `make-iso`: Write the extracted game, with your edits, as an ISO.

### Edit

- `replace`: Replace an entry's contents with a file (compressed as needed, descriptors
  repointed).
- `replace-texture`: Replace one texture of an entry with a PNG.
- `replace-model`: Replace one model of an entry with a glTF file (.glb).
- `replace-animation`: Replace one animation with that of a glTF file (.glb) made from the
  model's export.
- `replace-collision`: Replace what the ball and the players meet in a stadium with a
  glTF file (.glb).
- `clone-character`: Make a slot play as another character.
- `restore-entry`: Undo a replacement.
- `restore-character`: Undo a character clone.

### Custom music

The `music` commands come from [MSSB-Custom-Music](https://github.com/LittleCoaks/MSSB-Custom-Music).

- `music list`: Every stock track and custom slot with its status.
- `music root`: Show the game root in use.
- `music install`: Encode an audio file and install it as a track.
- `music restore`: Put the original track back.
- `music export`: Decode a track from the dump to WAV.

### Index and caches

- `index`: (Re)build this game's asset index by scanning its executables.
- `thumbs`: Build this game's thumbnail cache now (the app does it in the background).
- `annotate`: Re-run the unreferenced-file analysis (twins, animation sources) on the index.
- `update-asset-list`: Refresh `index/assets_<ID>.txt` from mssb-dtk's asset lists.
- `update-source-index`: Rebuild `index/source_<ID>.json` (where each data symbol is defined
  and used) from a mssb-dtk checkout.

## Disc and decomp tools

These commands run as `mssbtool <command>`. The `assets` and `decomp` commands have
subcommands, shown with a space.

- `extract`: Extract a disc image (or copy an extracted folder) and decompress the RELs
  from `aaaa.dat`.
- `pack`: Write `aaaa.dat` (LZSS-compressed RELs) and `main.dol` with `relFileTable`
  rewritten.
- `build-disc`: Build a GameCube ISO or an extracted folder from a vanilla disc.
- `assets extract`: Decompress the files listed in the manifest from `ZZZZ.dat` into a
  folder.
- `assets pack`: Write a `ZZZZ.dat` patch and the records to rewrite, for the files that
  changed.
- `decomp extract`: Put the files the build needs in `orig/` and the assets in `assets/`.
  Edited assets are kept.
- `decomp build`: Compile the code and write `build/<ID>/mssb.iso` with it and the edited
  assets.
- `decomp header`: Write `build/<ID>/include/added_assets.h`, which names the files in
  `added/` for C code.
