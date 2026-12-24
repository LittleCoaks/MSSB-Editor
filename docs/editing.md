# Replacing, restoring and undoing files

This page covers how to replace a game file, restore it or undo an edit, and the memory
limits an edit has to meet. The last section covers cloning a character's slot. It is for
people who change the game's files in the editor or from the command line.

## Replacing a file

The game folder has to be ready for editing. Use **Prepare for editing** in **Game and
settings**, or run `mssbtool editor dump --only ZZZZ.dat,aaaa.dat`. After that, any entry in
ZZZZ.dat and any file you added can be replaced. From the command line:

```bash
mssbtool editor replace-model 91 2 mario.glb   # one model of entry 91, from a glTF file
mssbtool editor replace-collision 8 park.glb   # a stadium's walls and ground
mssbtool editor replace 893 my_mario_pack.bin  # entry 893, with raw decompressed bytes
mssbtool editor modified                       # what has been replaced
mssbtool editor restore-entry 893              # put entry 893 back as it was
```

Raw replacement is the general way to replace a file. On a file's page, **Download raw
file** gives the file's decompressed contents. Edit those bytes, then use **Replace…** to
put them back. The new file has to be in the format the game reads.

Some kinds of file have their own import. It takes a standard file and converts it:

| What | How to replace it | Details |
| --- | --- | --- |
| Models | glTF (`.glb`): **Replace this model…**, or `replace-model` | [models.md](models.md) |
| Animations | glTF (`.glb`): **Replace …** below the 3D view, or `replace-animation` | [models.md](models.md#replacing-an-animation) |
| Textures and pictures | PNG: **Replace with PNG…**, or `replace-texture` | [models.md](models.md#replacing-a-texture) |
| Collision (a stadium's walls and ground) | glTF (`.glb`): **Replace walls and ground…**, or `replace-collision` | [models.md](models.md#replacing-walls-and-ground) |
| Sounds and voices | WAV, MP3, FLAC and others: **Replace…** on the Sounds page | [audio.md](audio.md#replacing-sounds-and-voices) |
| Music | WAV, MP3, FLAC and others: the Music page | [audio.md](audio.md#replacing-streamed-music) |
| Sequenced songs | MIDI: **Import MIDI** | [audio.md](audio.md#changing-sequenced-songs-with-midi) |
| Text strings | the Text tab | [formats.md](formats.md#text-strings) |
| Game values | the values pages | [game-values.md](game-values.md) |

A character's body model is in the archive twice. One copy is in the ARAM chunk. When the two
copies are identical, replacing or restoring one changes both.

## Restoring and undoing

Each change keeps the original. The Changes page lists every change, each with its own
**Restore** button, and **Restore everything**, which asks for a confirmation first. A file's
page has **Restore original**.

A restore puts back the bytes and descriptors that the first edit saved, byte for byte. From
the command line, `restore-entry ENTRY` restores one entry, and `restore-character TARGET`
restores one slot that was cloned.

**Undo** and **Redo** take back the saved edits of this session. Ctrl+Z undoes, and Ctrl+Y or
Ctrl+Shift+Z redoes. The edits they cover are changes to entries, decomp and added files,
value tables, music tracks and character slots (`crates/mssb-editor/src/undo.rs`, and the
route in `crates/mssb-editor/src/routes/undo.rs`).

- The history keeps up to 200 steps and 256 MB. The oldest steps go first.
- The history belongs to one game. Opening another game clears it.
- Before Undo puts a file back, it checks that the game still holds what the edit left. A
  file that another program has changed since is left alone.

## Memory limits

The game reads some files into memory of a fixed size. It does not check that a file fits
that memory, so a larger file writes over whatever follows. The editor makes the check. It
refuses a change that would not fit.

### Character files that grow

The ARAM chunk is a stretch of ZZZZ.dat that the game reads into sound memory whole when it
starts. A file in it that no longer fits its place goes after the chunk's end.
`crates/mssb-core/src/aram.rs` then makes the chunk longer. It changes the chunk's record in
main.dol and the size that `initAramCharacterFileCache` asks for in its code. It also moves
the files that follow the chunk to the end of ZZZZ.dat. When the last such file is restored
or fits again, everything goes back where it was. All of them together can take 1 MB.
The rest of sound memory belongs to the stadium being loaded, the save file and movies.

The chunk can't be made longer while a character slot is cloned, and slots can't be cloned
while it is longer. Restore the ones in the way first.

The game also sets main memory aside by the size of the disc's copy of a file, not the one
in the chunk.

### Model, texture and hand sizes

`crates/mssb-core/src/buffers.rs` refuses a change that would be loaded into too little
memory. The rules are:

- A model with colour variants (Toad, Shy Guy, Koopa Troopa...) can only be as large as each
  colour's own `char/<colour>/model.dat`.
- A colour's textures in the ARAM chunk (`aram/char/<colour>/textures.dat`) are laid over the textures of the first colour's
  model. They can only be as large as the room that model has for its textures.
- A character's hand and glove or pose files together can only be as large as its largest
  `char/<character>/hand_*.dat`.
- Practice loads low-detail models (`model_lod.dat`) into fixed memory: 76,864 bytes for the
  characters it puts in the field, and 81,536 for all others.

For the first three rules, the editor makes the other files larger along with the one you
change (`crates/mssb-core/src/together.rs`). They are filled up with zeros and keep what is
in them. They go back to their originals once no file needs the room. They are listed on the
Changes page. `mssbtool` does the same, and lists them.

Each colour's own disc `model.dat` has the same textures as that colour's textures in the ARAM
chunk. The game uses the disc model for its size alone and draws the ARAM textures. Changing
either one changes both. The shape comes from the first colour's model.

### Stadium files

`crates/mssb-core/src/park_size.rs` sets two limits for a stadium file:

- Packed, the file can be at most 971,840 bytes. When a stadium is picked, the menus copy the
  packed file into a block of fixed size.
- Unpacked, a match loads the stadium into main memory, which also holds both teams. The
  stadium can be at most 2,500,000 bytes. In Toy Field it can be at most 2,000,000 bytes.
  Minigames and practice have more room than a match.

The room left for a stadium falls by what the characters and the added code take of the same
memory. Each mode sets aside a fixed number of times the largest file of each kind. A match,
for example, sets aside five times the largest model. So one larger character costs five times
what it grew by, and one that stays under the largest costs nothing.

With the original characters, a match had room for a stadium of 2.90 to 3.14 MB, depending on
the stadium and the teams. Toy Field had room for 2.45 MB. The limits leave about 400 KB of
that, since not every team and scene was tried. These numbers were measured on the American
disc in Dolphin.

Code that a decomp folder adds takes main memory too. It is counted once the folder has been
built. The menus and the challenge map have character files of their own. These are not
checked.

When a change does not fit, the message gives the file, the sizes, and how many bytes to cut.
It also suggests fewer triangles, or fewer or smaller textures.

## Cloning a character

The **Characters** page, under **Slot cloning**, and `clone-character SOURCE TARGET` make one
roster slot play as another character. The method follows DrSeil's verified recipe
([mssb-dtk, feat/character-cloning-texture-decoupling](https://github.com/DrSeil/mssb-dtk/tree/feat/character-cloning-texture-decoupling)).

A clone rewrites these parts of the target slot to describe the source:

- the slot's 19 sub-file descriptors, its seven sub-items and its rig in the master table,
- its glove index,
- its slot-table entry (body model and texture set).

Cloning a colour variant gives the recolour too.

By default the clone copies the data:

- The 19 sub-files are copied to the end of ZZZZ.dat, so the clone can be retextured on its
  own.
- The rig is copied in place inside the ARAM chunk when the source fits the target's span and
  no other slot uses that rig. The chunk is packed tightly, so a clone does not make it longer.
- The body model is copied in place when the target's own model has no other user and the
  source has no recolour. Otherwise the clone shares the source's model through the slot table.
- Sub-items are shared.

With `--share`, the target's descriptors point at the source's bytes, and no file is copied.

The index shows the copies under the target character. `restore-character` puts every table
and in-place byte back exactly. The code is in `crates/mssb-core/src/clone.rs`.

In the European version, ten slots can't play as another character: Yoshi, Wario, both Koopa
Troopas, both Paratroopas, the three Nokis and Petey Piranha. When the game starts, it puts
some of these characters' own animations back, for 50 or 60 Hz. Other slots can still play as
them.

## How the editor writes a file

- The new bytes are LZSS-compressed with the entry's original settings. If the original was
  stored raw, the new bytes are too. `crates/mssb-core/src/edit.rs` does this.
  The encoder in `crates/mssb-core/src/lzss.rs` packs about 3% tighter than the game's own
  files and round-trips exactly.
- It writes the file in place when the result fits the entry's old slot. Files start every
  0x800 bytes, or every 32 bytes in the ARAM chunk. Otherwise it appends the file to ZZZZ.dat.
- It repoints every descriptor that references the entry. In main.dol it patches the
  descriptor directly, including the ARAM-relative master character table. Inside a REL, it
  decompresses the REL out of aaaa.dat, patches it, recompresses it, and updates the REL's own
  descriptor.
- Before the first change to an entry, it backs up the entry's bytes and descriptors, and the
  stock REL slot, under `<files>/_mssb_editor_backup/`. `overrides.json` there tells the index
  where replaced entries now live.
- DrSeil's cloning work proved in the game that repointed descriptors and appended data work with
  no code patches.
