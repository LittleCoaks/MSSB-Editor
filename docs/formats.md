# File formats

This page describes the layouts the editor reads and writes: movies, text, character
stats, and the archive and section formats underneath them.

## Movies

The three cutscenes are HVQM4 1.3 (Hudson's codec, 640x448 at 30 fps with 32 kHz ADPCM
audio). They are decoded in Rust (`crates/mssb-core/src/hvqm4.rs`), ported from the decoder
in mssb-dtk, so no compiler or helper program is needed. The decoded movie goes into the
cache (`crates/mssb-core/src/movie.rs`) as JPEG frames with an index, plus the audio as WAV.
The Movie tab then plays it with the audio element as the clock and frames drawn on a
canvas.

*Export MP4* turns the decoded movie into one file and saves it to your Downloads folder.
With ffmpeg installed that is H.264 and AAC, which plays anywhere. The editor looks for
ffmpeg on PATH, and on a Mac also where Homebrew and MacPorts put it. The frame rate goes
in as the exact ratio the decoder reported (`1000000/33333`, not a rounded 30.0), so a
three-minute intro does not drift out of sync. The audio is resampled to 48 kHz because AAC
will not take the game's 32028 Hz.

Without ffmpeg the frames are muxed as they are into a Motion JPEG MP4. Nothing is
re-encoded, so it is lossless and quick. The file is as big as the frames, up to
300 KB each, so the intro is about 1.5 GB. VLC opens it, but most other players don't. The
Movie tab says so when that is what you will get.

The app writes the file itself. A download through the page has to be in memory whole,
several times over, and the intro's closed the app that way.

*Export frames + WAV* still writes numbered JPEGs for a manual encode
(`ffmpeg -framerate 30 -i frame_%05d.jpg -i audio.wav movie.mp4`) or for an editor.

## Text strings

*Edit* changes a string, with control words as tags such as `<A>` or `<red>`. A preview
shows the string in the game's font. A string can be any length: the table is written again
around it, and the game gives each table the memory its size asks for.

Many strings are stored twice, so an edit offers to change the same text in the other
places too. The strings the engine reads its own numbers from are locked and show "not
text".

The Japanese version writes each full-width character as a cell number of its font page.
The editor shows and takes the characters themselves: the kana, full-width letters, digits
and signs, and the kanji the page has. A plain letter or digit is a half-width one. A
character the page lacks is refused with a message.

The kiosk demos' text can't be edited yet.

Inserted values draw as 0 and inserted strings are left out, since a menu supplies those at
run time.

The Text tab shows every string decoded, with the control words as tags or drawn as the game
draws them in any of the four styles. It searches this table or all of them, and downloads a
.txt (`/api/entry/<id>/text`, `/text/<n>.png`, `/text.txt`, `/api/text/search?q=`).

Six files are the game's string tables: a u16 count, then a version word of 0x131, then
offsets to strings of 16-bit words ended by 0x4000. They hold 790 menu strings (bank 0, the
one the text engine also keeps its own data in), the 954 challenge-mode lines and 599 more
from menus.rel, 168 from game.rel and two small ones from main.dol.

The decomp's text engine (`src/text/text_draw.c`) settles what the words mean. Bit 14 marks
a control word: line break, space, wide space, colour 1-9 from a table in the DOL, inserted
numbers and strings, the nine controller icons, large-font and grid-font switches, typing
speed, and challenge-mode sound cues. Anything else is a glyph.

With the grid font on, which nearly every string switches on first, a word is a place in an
11-px grid in ASCII order without the backslash (`glyph` in `text.rs`). With the
proportional font, words go through bank 0's remap table (its string 7). At 0x8000 and above
a word names a 22-px cell directly.

`crates/mssb-core/src/text.rs` decodes them. `crates/mssb-core/src/textrender.rs` draws them
with the game's own font pages (the four textures of entry 78, once mislabelled a title-screen
pack), the icon pack after bank 0, and the width, offset and colour tables found in main.dol
by their contents.

## Character stats and line-ups

The first file game.rel loads (`rosterFileDescriptorGame`, 18,144 bytes) is the master stat
table. It has 54 `CharacterStats` rows of 0xA0 bytes in roster order. That is the struct the
decomp gives for `inMemRoster`: pitching speeds and curve, fielding-ability flags, batting
contact and power, trajectory, speed, arm, class, weight, captain and star flags, the four
menu stat bars, then a 54-byte chemistry table, one byte per teammate.

After the rows come 528 18-byte line-up records. Each has nine character ids, 0xFF for an
empty slot, then nine 0x0A bytes. 48 are filled, in groups of four per captain in
challenge-mode order: the full nine, shorter squads, the captain alone, an empty one.

`crates/mssb-core/src/presets.rs` parses both. The Stats tab shows the stat table, the
chemistry grid and the line-ups (`/api/entry/<id>/roster`).

## Entry descriptor (in main.dol / *.rel)

```
u16 pad            always 0
u8  repeat_bits    LZSS length field width   (0 when stored)
u8  lookback_bits  LZSS distance field width (0 when stored)
u32 flags_size     bits 28..31: 4 = compressed, 0 = stored;  bits 0..27: decompressed size
u32 offset         byte offset in ZZZZ.dat, always 0x800-aligned
u32 disc_size      bytes to read from the archive
```

Descriptors are passed to `ARAMTransfer` (`0x800A70DC`). The three entries at `0x800E8AA8`
describe the RELs inside `aaaa.dat`. Every other one is ZZZZ.dat. Movies are streamed through
`MovStreamThread` with the same descriptor shape.

## LZSS

Big-endian 32-bit words, with fields pulled from the low end of a bit buffer. `1` + 8 bits is
a literal. `0` + `lookback_bits` distance + `repeat_bits` length copies `length + 2` bytes
from `out[-1 - distance]`. When a field straddles a word boundary, the leftover bits form the
*high* part of the value.

This is the same scheme as the decomp repo's LZSS decompressor. `crates/mssb-core/src/lzss.rs`
implements it. Two parameter sets occur: `0x040B` (R=4, L=11) and `0x050E` (R=5, L=14).

## AdGCForm fingerprint

`u32 flags|size, u32 params` (both **little**-endian, same meaning as the descriptor fields),
immediately followed by the ASCII magic `AdGCForm`. For compressed files the LZSS stream
starts right after the magic. The fingerprint is found by scanning the archive for the magic.

Despite the name, most of the files tagged this way are compressed section containers or
texture tables: 184 of the 345 (163 containers and 21 texture tables). The one stored file is
a DSP-ADPCM bank: the magic, 0x20 bytes of zero form header, a standard DSPADPCM header at
0x28, and frames from 0x88.

## Section container

A header of u32 offsets. The first is the header size (0x20, 0x40, 0x60, ...). Unused slots
are 0. Each section starts with a 32-bit type word:

| word | section |
| --- | --- |
| `0x005BBC61` | Nintendo CharPipeline (C3) **GeoPalette**: `version, userDataSize, pUserData, numGeoDescriptors, pGeoDescriptorArray`, descriptors `{pDisplayObject, pName}`; ends with the `name.tpl` it textures from and `GroupNN` strings. roeming's MSSB-Export-Models parses these all the way to OBJ. |
| `0x007B7960` | record table; as a small section it holds transform floats and ends with the object's `name.gpc`. A large one is an ANIMBank animation bank (`crates/mssb-core/src/anim.rs`). |
| `0x00184300`, `0x00014300` | collision tables: the stadium's fence, wall, ground and dugout meshes. The middle byte is the group count (0x18 is 24 groups, 0x01 is one). `crates/mssb-core/src/collision.rs` decodes them, and `park_collision.rs` finds them. |
| `count, 0, ...` | texture table (first halfword is the texture count) |

Three more section kinds have no type word. Their layout identifies them:

* **Skin** (`crates/mssb-core/src/skin.rs`): which bones move each point of a character's
  body, and how much. The header starts with u16 counts of single, double and added lists.
* **Morph** (`crates/mssb-core/src/morph.rs`): the shapes a model changes between, such as a
  mouth or eyelid points and the texture coordinates of the eyes. The header starts with
  `00 04`.
* **Hand poses** (`crates/mssb-core/src/handpose.rs`): the vertex sets a hand model switches
  between. The version word is 0x00040001, and the section sits after the GeoPalette in every
  hand container.

## Collision

Each stadium file has a collision mesh (`crates/mssb-core/src/collision.rs`): a `00 NN 43 00`
section of NN records. Each record is a run of GX-style primitives:

- u16 kind, u16 n. Kind 1 is a triangle strip of n triangles, and kind 0 a list of n triangles.
- The points: x, y, z, u16 surface tag, u16 0.

The surfaces are game.rel's `BALL_COLLISION_TYPE` (`collision_primitives.h` in the decomp):

| tag | surface | tag | surface |
| --- | --- | --- | --- |
| 1 | grass | 7 | pit wall |
| 2 | wall | 8 | pit |
| 3 | structure | 9 | rough terrain |
| 4 | foul line | 10 | water |
| 5 | unclimbable wall | 11 | Chain Chomp hazard |
| 6 | dirt | | |

Bit 0x80 marks foul territory. The game reads the type from the newest vertex of the triangle
the ball hit.

## Texture table

0x20-byte records, with data offsets relative to the table start:

```
u16 count (record 0 only)   u16 pad
u32 data offset             u32 TLUT offset
u16 height u16 width        u8 flags[4] (wrap S/T, filter, ?)   (height first, as in the SDK's TEXHeader)
f32 LOD bias                u16 pad  u8 mip levels  u8 GX format
u16 TLUT entries            u8 TLUT format  u8 pad
```

All GX formats (I4, I8, IA4, IA8, RGB565, RGB5A3, RGBA8, C4, C8, C14X2, CMPR) are decoded and
encoded by `crates/mssb-core/src/gx.rs`. Mip levels follow the base level contiguously, each
at the block-rounded size of its dimensions. So a record with `mip levels = n` owns `n + 1`
levels. A few tables reserve fewer bytes than the block-rounded size: the last block row of
an odd-sized C8 image runs into the next texture. Some records share pixel data.
