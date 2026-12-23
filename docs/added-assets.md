# Adding files to the game

A mod in a [decomp folder](../README.md#a-decomp-folder) can add files to the
game. You give a file a name, your C code loads it by that name, and Build packs
it. The game's own files keep their places.

[samples/added-logo](../samples/added-logo) is a small mod that does this.

## Add a file

In the editor, **All files** has **Add a file…**, for a PNG picture, a song or a
file already in the game's format. **Make a copy…** on the page of one of the game's
files adds a second file like it, and you can replace the pictures in the copy.
Added files are in the `added` folder there. Each has a page with its C name, the
places your code uses it, and Rename and Remove. Commit the folder's `added/` with
your code.

The editor writes the files below, and you can also write them yourself.

### By hand

Put a description in the folder's `added/` and commit it. Its path is the file's
name: `added/tex/my_logo.toml` adds `tex/my_logo`. It says one of these:

```toml
pictures = ["my_logo.png"]           # beside the description
format = "CMPR"                      # how to store them; RGB5A3 without this line
```

```toml
stream = "my_song.adp"               # streamed music; see below
```

```toml
file = "my_logo.dat"                 # beside the description, already in the game's format
```

```toml
copy = "stadium/mario_stadium.dat"   # one of the game's files, by its path in assets/

[pictures]                           # only if you change any
12 = "sign.png"                      # a texture's number on the file's page, and a PNG
```

- `pictures` makes a texture table, as the game's own picture files are, with the
  PNGs in the order of the list. A side can be up to 1,024 pixels. The formats are
  RGB5A3, CMPR, RGBA8, RGB565, C8, C4, IA8, IA4, I8 and I4.
- A picture in a copy keeps the format of the one it replaces and takes the size
  of the PNG.

- A copy is taken from your disc image when you build, as the original has it.
  Your changes in `assets/` are not in it. Use `copy` for the game's own files, so
  that your mod doesn't hold the game's data. Build refuses a `file` that is the
  same as one of them.
- Names have letters, digits, `_` and `-`, with `/` between folders. Two names
  that would be the same in C, such as `my-logo` and `my_logo`, are refused.
- `compress = false` under `file` or `pictures` stores it uncompressed, for code that streams
  it from the disc.
- Both releases of the game use the same lines. A table such as `[GYQJ01]` holds
  different ones for that release.
- Git doesn't keep empty folders. If your code always includes the header below,
  put a README in `added/` so the folder, and with it the header, is always there.

## Use it in C

```c
#include "added_assets.h"

MatchFileDescriptor myLogoFile = { ADDED_ASSET_TEX_MY_LOGO };
```

The C name is `ADDED_ASSET_` and the file's name in capitals. It has the same four
words as the `ASSET_` names in mssb-dtk's `include/main/file/assets.h`, so it goes
wherever they do.

To load the file into memory:

```c
void* data = allocateAlignedMemoryBlock(0x20, myLogoFile.flagsAndSize & 0x0FFFFFFF);
ARAMTransfer(&myLogoFile, (s32)data, 0, 0);
```

The game loads one file at a time, and a second `ARAMTransfer` cancels the first.
Wait until `g_DiskLoader.loadStatus.bytes[1] == DISK_LOAD_NONE_RUNNING` before you
start a load, and again before you use the data.

A file no code uses is packed too, and Build says so.

## Streamed music

Stadium and menu music is streamed: the disc drive plays the file by itself, and
nothing is loaded into memory. **Add a file…** converts a WAV, MP3, FLAC or OGG
song to the game's format (`.adp`) and describes it with a `stream` line. It can
have any length. Build puts it on the disc as a file of its own,
`added/music/my_song.adp` for `music/my_song`.

Its C name starts with `ADDED_STREAM_` and has the four words of a
`StreamDescriptor`. To play it in place of one of the game's songs, change that
song's row of `streamDescriptors` in `src/main/team_management/character_tables.c`,
and include `added_assets.h` there:

```c
    { ADDED_STREAM_MUSIC_MY_SONG }, // was marioStreamPath
```

To play it beside them, for example in a menu:

```c
#include "main/sound/jukebox.h"
#include "added_assets.h"

static StreamDescriptor mySongStream = { ADDED_STREAM_MUSIC_MY_SONG };
static JukeboxTrack mySongTrack;

void playMySong(void) {
    jukeboxSetVolume(127, 127);
    jukeboxSetMode(JUKEBOX_MODE_REPEAT_TRACK);
    jukeboxQueueTrackUnchecked((char**)&mySongStream, &mySongTrack, 0, NULL);
    jukeboxCmd(JUKEBOX_CMD_NEXT);
    jukeboxCmd(JUKEBOX_CMD_PLAY);
}
```

These are the steps of the game's own `playStream`.

## When something goes wrong

**The file 'added_assets.h' cannot be opened.** The header is written into
`build/<ID>/include/` by Build in the editor and by `mssbtool decomp build`. If you
compile with ninja yourself, write it first:

```
mssbtool decomp header <folder>
```

There is no header when the folder has no `added/`. If the header is there and C
still can't find it, your copy of mssb-dtk is too old: update it.

**undefined identifier 'ADDED_ASSET_...'.** The file isn't in `added/`, or has
another name.

**The game crashes on a file you added.** ninja on its own makes code that can't
find added files. Build with the editor or `mssbtool decomp build`.

## How it works

- `ZZZZ.dat` has no list of its files. The game finds each by a 16-byte record in
  its code: how it is compressed, its size, its place, and its bytes on the disc.
  So a new file needs a record in C and nothing else.
- The macros in the header hold a marker made from the file's name. After linking,
  Build writes the real record over every marker. Changing a file compiles nothing
  again, and the header changes only when a file is added, removed or renamed.
- Added files go after the end of `ZZZZ.dat`, each at a multiple of 2,048 bytes.
  About 829 MB is free on the disc. One file can be up to 256 MB, but the
  GameCube's memory is 24 MB.
- The code is in `crates/mssb-core/src/added.rs`.

## Planned

- **The rest of stage 2:** make added sounds, songs and animations from WAV, MIDI
  and glTF.
- **Stage 3, after v1.0:** new stadiums and characters. They need new rows in many
  of the code's tables, and a new character changes the save's layout. mssb-dtk's
  [Getting started](https://github.com/ProjectRio/mssb-dtk/blob/main/docs/getting_started.md#adding-a-character-or-a-stadium-what-the-compiler-will-point-to)
  explains how the compiler finds the tables that miss a row.
