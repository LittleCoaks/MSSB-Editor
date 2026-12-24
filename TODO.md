# What's left

What the editor already does is in the [README](README.md) and [docs/](docs/README.md).
Finished items are taken off this list.

## For v1.0

v1.0 is the next release. In it, the characters, stadiums, objects, pictures, music,
sounds, text and numbers of the game can all be changed. What it leaves out is under
[After v1.0](#after-v10).

- [ ] **Animations from glTF.** Replace an animation with one changed in Blender. The
      import is written and is being tested in the game.
- [ ] **Songs from a real music program.** The MIDI import works with test files. A song
      exported from Ableton Live still has to be tried in the game.
- [ ] **The European version.** mssb-dtk builds it (GYQP01). Give it an index, its game
      values, and decomp folders (`decomp::RELEASES`), as the Japanese version has.
- [ ] **Added songs and animations.** A mod can add pictures, streamed music and sounds
      of its own ([docs/added-assets.md](docs/added-assets.md)). Songs from MIDI and
      animations from glTF are missing.
- [ ] **An ISO from an extracted disc.** Play works without one. To share a mod or
      play it outside the app, `mssbtool build-disc` can make it, but the app has no
      button for it.
- [ ] **Nine animation files cut short by the scan** (748, 970, 1051, 1061, 1110, 1132,
      1239, 1294, 1434). The game never refers to them. `scan_unreferenced` takes a place
      inside the compressed file for the start of another, which is listed as the unknown
      file after it. Joining them changes the index, so it needs its own PR.
- [ ] Small things:
  - [ ] The 3D view on a character's page keeps the old picture after a texture is
        replaced, until the page is opened again.
  - [ ] Undoing a cloned character leaves its copied files, about 3 MB, at the end of
        `ZZZZ.dat`. The game doesn't use them.
  - [ ] Movie exports, song installs and update downloads have no Stop button.
  - [ ] *Restore* for one sound can be refused when the audio memory is full.
  - [ ] A song's WAV isn't made again after the `sequenceMix` table is changed.
  - [ ] "Blank texture 1–7" in `index/editor_names.json` are emblems.
- [ ] **A walk through the packaged app** as a new user, with a fresh settings folder:
      every page, import, undo, restore, build and play.
- [ ] **A test checklist** for people, with what couldn't be tested by script: the file
      dialogs, a music program, a console.

## After v1.0

- [ ] **New stadiums and characters**, beside the ones the game has. They need rows in
      many of the code's tables, places on the select screens, and for a character more
      room in the save.
- [ ] **Hiding a park's own props.** It needs a change to the game's code.
- [ ] **Movies:** replacing them.
- [ ] **The demos' text.** Both kiosk demos encode their strings as proportional-font
      cells (the US demo too, at cell ids from 0x154 up), and `Store::font` does not find
      their font pages, so they show as `<cell N>` with no "as drawn" view. Needs the
      cell -> glyph remap and the font pages located per build.
- [ ] **Hands that change grip in the 3D view.** The hands follow the arm, but their pose
      sets, chosen per frame by the 0x64xx event tracks, are never switched, so the bat
      never appears at contact.
- [ ] **Faces in the 3D view.** Which event channel picks an expression is not known
      (0x3c, 0x32, 0x28 or 0x1e).
- [ ] **Animations on the Objects page.** They play only on a file's own page. Show which
      bank belongs to which object.
- [ ] **Community names for the other versions.** `index/known_names.json` is a list of
      offsets in the American ZZZZ.dat. The same files could be matched by content.
- [ ] **Mario Stadium's props** are only recognised on the American disc, where the decomp
      names the `StadiumPropFiles` table. Find that table by its shape instead.
- [ ] **Files no record points at** in a decomp folder whose disc image is a .ciso or .rvz.
- [ ] Titles and row names for more of the game value tables
      (`crates/mssb-core/src/game_values.json`).
- [ ] Decide what a decomp folder's `assets/` holds: the game's own formats, as now, or
      PNG, glTF and WAV that the build converts.
- [ ] Code signing and notarisation. It needs an Apple developer account and a Windows
      certificate.
- [ ] Bundle ffmpeg, so that *Download MP4* gives H.264 for everyone.

## Data not understood yet

- [ ] What separates two daytime files of the same stadium (their skies match).
- [ ] **Line-up records.** Which menu reads the 48 filled 18-byte records after the stat
      rows, and what the nine 0x0A bytes per record are.
- [ ] **Camera sets** (`cameraDataFileDescriptor`, 461 KB). The stride guess says 48-byte
      records; the layout is unread.
- [ ] The animation event channels other than 0x64 (0x3c, 0x32, 0x28, 0x1e).
- [ ] **Names still open.** 17 table symbols are placeholders in
      `index/symbol_names.json` ("pending"), such as the three 54-entry menus.rel
      character tables (`clone.rs` knows they are per-slot captain-select packs), the
      five unplaced `MenuCommonTexFiles` copies, and `lbl_1_data_FB98`, a data pool base.
      Eight unreferenced animation banks, each followed by a small data file (entries
      970/971, 1051/1052...), sit inside characters' animation-source blocks and match
      nothing; they stay `unidentified/`.
- [ ] Bank 13's sixteen sequences have no names in the game data. Name them by hand from
      what they look like.
- [ ] Stadium files: label the third Bowser Castle file (a daylight practice field) and
      any other odd ones by hand.
