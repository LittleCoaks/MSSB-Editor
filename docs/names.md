# What is in the archive, and how files are named

This page covers what is in `ZZZZ.dat`, the 450 MB archive that holds nearly all of the
game's data, and how each file gets its name.

The archive has no table of contents. Most files are described by a 16-byte descriptor in
`main.dol` or one of the RELs. The editor finds those descriptors and checks them against the
archive. It then fills the gaps with two scans taken from roeming's
[MssbAssetDecompressor](https://github.com/roeming/MssbAssetDecompressor), and keeps the
result as an index. Community file names come from that project and from
[MSSB-Export-Models](https://github.com/roeming/MSSB-Export-Models), which also documents the
C3 model format.

## What is indexed

`index/GYQE01.json`, the American disc's index, holds 2547 entries covering 448.6 MB of
the 450 MB archive (the rest is mostly the padding after each file). Other builds are indexed the same way, on
the machine that has them; the Japanese kiosk demo, for instance, comes out at 1854
entries covering 156.3 of its 157.5 MB. Where they come from:

| source (`refs`) | count | how |
| --- | --- | --- |
| `dol`, `menus`, `game`, `debug` | 1570 | 16-byte descriptors in the executables, each test-decoded |
| `scan:AdGCForm` | 345 | files tagged with an `AdGCForm` fingerprint: one 5 MB stored DSP-ADPCM bank at 0x8F2E800, plus 344 compressed files packed back to back at 0x19C86800-0x1A15E800 (163 section containers, 21 texture tables, 32 animation banks, 128 unknown) |
| `scan:lzss-probe` | 632 | every 0x800 boundary in the remaining gaps that decodes as LZSS; a stream is assumed to run to the next hit. Nine more hits were places inside an animation file, so their numbers aren't used. Their decompressed sizes are approximate (a little trailing junk decoded from padding is possible). |

## Names: tables and paths

The names shown are mssb-dtk's. The decompilation decides what each asset file is called:
its `config/<ID>/assets.txt` gives every file the game loads by a record a path such as
`aram/char/mario/model.dat` or `stadium/mario_stadium.dat`. The decomp's C source names the
file by a macro made from it, and a decomp folder extracts the files into an `assets/`
folder under the same paths.

The editor ships a copy for the American, European and Japanese releases (`index/assets_<ID>.txt`).
Refresh them with `mssbtool editor update-asset-list`, or pass a mssb-dtk checkout.
*All files* shows those paths as a folder tree. The streamed music keeps its disc path
(`snd/my_snd_h/...`). The demos borrow the American names wherever a file sits
in the same table slot.

What follows is the editor's own naming. It still covers what the list leaves out (the
unreferenced files), and it matches the list to every build.

The game has no file names, only descriptor tables, so names come in two layers.

The **tables** carry real symbol names in the decomp (`CharacterFiles[54][19]`,
`AramCharacterFiles`, `CharacterHandFiles`, `CommonUIFiles_inGame`, `StadiumPropFiles`...).
`index/symbol_names.json` records each one with what its index means, the code that reads
it and how sure that is. It also lists the symbols still waiting for better evidence.

Every **file** then gets a path built from its table slot
(`crates/mssb-core/src/names.rs`):

* `char/waluigi/model` is `CharacterFiles[11][0]`.
* `char/waluigi/anim_motb` is its batting bank. The track's development file name is `motb`.
* `char/mario/handpose_batting` is a hand-pose track.
* `char/shared/handpose_event_set_03` is a shared event set.

Files outside the character tables are named after the asset name embedded in them or
their community name (`stadium/...`, `prop/...`, `tex/...`, `audio/group_30`).
Unreferenced files take the name of the file they copy (`unreferenced/...`). A cloned
slot's own files are `displaced/...`. The few that nothing identifies are
`unidentified/<kind>_<offset>`.

The path shows in the details pane, the search box and `mssbtool editor list`.

## What the unreferenced files are

About 40% of the archive is never named by a descriptor. `crates/mssb-core/src/twins.rs`
works out what it is when the index is built (or with `mssbtool editor annotate`). The
catalog names and groups it accordingly.

The offsets below are the US build's. They are not written down anywhere. They were found
as the unbroken runs of unreferenced files, then told apart by what is in them. The run
that ends where the ARAM chunk begins is the mirror. The others are told apart by whether
their banks carry prototype or per-character sequence names. So the same analysis runs on
every build.

* **Animation sources** (0x0F12C800-0x186A1800, 157 MB, 540 banks): one bank per character
  and category with the sequence names still in them (`b00_wa_000`: category letter, base
  roster slot, action, take). The 17 shipped banks per character hold the same animations
  with the names stripped. Each source is matched to its shipped twin by sequence count,
  track count and durations. The viewer then shows the real names on the shipped bank (417
  of the shipped banks get names this way). They are listed under their character as
  "batting/running/pitching/fielding/catching/reaction animation source".
* **Prototype library** (0x0CE16800-0x0E581000, 25 MB): the same categories for a
  placeholder rig (`f_k_01`) plus test packs (`hitomi.gpc`, `s16.gpc`, `taiki.gpc`, a Koopa
  skin test), each stored twice.
* **Earlier copy of the character data** (0x19A6F800-0x1A15E800, 7 MB): the chunk the master
  table addresses at 0x1A15E800, mostly byte-identical. Bank 13 (`motrtoy`) names all
  sixteen of its sequences "other01", so those 32 sources carry no slot digits. They are
  placed by the character run they sit in. Three banks at the end of the run are a
  prototype Bowser batting set (`Kuppa_B_bant`, `_swing`, `_takeback`, ...). Two are test
  banks (`test`, `f_h_01`).
* **Leftovers**: small records next to those blocks.

Entries whose content is identical to a referenced file are shown as "copy of ..." with a
link to the original (`twin`). The remaining DOL-table entries (title screen, team logos,
help screens, loading tips, debug graphics, ...) are named by hand in
`index/editor_names.json`, which is loaded alongside the community names.

Index entries are classified by content:

| kind | count | notes |
| --- | --- | --- |
| `anim` | 1193 | ANIMBank animation banks: files starting with `00 7B 79 60`, large record tables pointed at by the per-character tables. See `crates/mssb-core/src/anim.rs`. |
| `container` | 941 | Table of u32 section offsets; sections hold textures, C3 geometry palettes, etc. |
| `textures` | 61 | A bare texture table |
| `hvqm4` | 3 | Nintendo HVQM4 1.3 movies (intro 82 MB, 23 MB, 3 MB) |
| `rel` | 3 | `menus.rel`, `game.rel`, `debug.rel` in `aaaa.dat` (listed for completeness) |
| `adgc` | 1 | the DSP-ADPCM sound bank |
| `songs` | 2 | MusyX song containers (19 + 1 sequenced songs), played with the game's own instruments and exported as MIDI |
| `text` | 6 | text string tables, decoded to strings (see [formats.md](formats.md)) |
| `roster` | 1 | the character stat table and preset line-ups |
| `musyx` | 48 | MusyX sound groups from the `audioFileTable` table: 47 sound-effect groups (875 effects, 1,300 samples) and one instrument bank |
| `unknown` | 297 | |
| `dtk-adpcm` | 17 | the disc's `.adp` music. It is outside the archive and not in the index file; the editor adds it as ids 10000+. |

The index records 11,601 texture records in 508 entries. Sixty entries carry a community
name (`index/known_names.json`: the three movies, the stadiums, and the "First Found
<character>" model files). The app and `list` show it in bold in the name column, and
`list --grep` searches it.

## Character tables

`crates/mssb-core/src/chars.rs` names the two DOL tables that define the 54 playable
character slots.

* The **sub-files table** at `0x800F1D78` has 54 slots x 19 tracks: model, low-detail model,
  and 17 animation banks. Colour variants point at the same files as their base slot.
* The **master descriptors** at `0x800EFD38` have 516 entries. Their offsets are relative to
  the 0x1A15E800 ARAM chunk. They hold the 33 distinct body models, 21 texture sets for the
  colour-variant slots, and then per slot the right and left hand, bat, alternate bat, three
  grip poses, and the rig.
* The **slot table** at `0x800F73B8` has 54 x u16, `model << 8 | textureSet`. 0xFF means the
  model's own textures. This table makes a colour variant: the same body model drawn with
  another texture set.

The slot order is the game's roster order. It is confirmed from the model names inside each
slot's pack and the community's "First Found" names. DrSeil's guide first documented the
tables, but it lists the slots in another order.

The **hand table** at `0x800F5D98` holds six descriptors per slot: hands with the batting
event track, gloves, and hands with the pitching track. It is reached through the per-slot
u16 table at `0x800EEAAC` (slot x 6).

The u16 table at `0x800EEB18` gives each character one of the 29 **hand-pose event sets**
(master items 486+, mirrored at `0x800F71D8`). The value is -1 for Boo, King Boo, Shy Guy
and Petey. Both those tables were once thought to be sound.

The per-slot sub-items 4..6 and the shared sets share one record layout: a count, then
entries of (total frames, key count, flags, (code, frame) pairs). A code's high byte is a
channel (0x64 = hand pose). The frame word's high byte marks the moment:

* 0x80 bat contact (mid-swing on nearly every swing)
* 0x50 pitch release
* 0x40 the catch
* 0x60 follow-through
* 0x20 the last frame

debug.rel keeps the development file names of every sub-file (`char/ninNN/model0.dat`,
`model1.dat`, `motb.dat` ... `motpm.dat`). The bank names in the UI come from these.

game.rel's two data tables are the preset team rosters (12 x 1440 bytes, copied to
`inMemRoster`) and 18 camera keyframe sets loaded into `g_Camera`.

The catalog uses these tables to name assets ("Toad (blue) - textures (ARAM)", "Bowser -
pitching hand-pose track") and groups every slot, variants included. A character model's
viewer has a colour-variant selector. It draws the model with a variant slot's texture set
(the `variant=` query of the `.glb` route).
