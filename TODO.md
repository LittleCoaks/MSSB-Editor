# MSSB Editor — what's left

Ticked items are done; the rest is open, roughly in the order worth doing them.
Details of what already works are in the README.

## v1.0: everything can be edited

v1.0 is the release where music, characters, stadiums, sounds and the rest can
all be changed from the editor. It is the next release: nothing ships in
between. Any file can already be replaced with raw data, so this list is about
editing it as what it is.

| What | Today | Missing |
|---|---|---|
| Streamed music | replace with any audio file | |
| Pictures and textures | replace with a PNG, any size | |
| Character stats | edit | |
| Character slots | clone one onto another | |
| Game values | edit tables of numbers, text and structs, and pick names (`CHAR_ID_MARIO`) from a list | the European version |
| Text | edit, any length | the demos |
| Sound effects and voices | replace with any audio file | |
| Stadiums, props, collision | replace with a glTF file | hiding a park's own props |
| Character models | replace with a glTF file | |
| Animations | play, export | importing |
| Sequenced songs | listen, export for a music program, import MIDI |  |
| Movies | play, export | replacing (not planned for v1.0) |

In this order:

- [x] **1. Text.** `text::with_strings` writes a table from edited strings, with
      the control words as tags. The Text tab edits them with a preview in the
      game's font.
- [x] **2. Sound effects and voices.** `dspenc.rs` encodes DSP-ADPCM and
      `soundedit.rs` writes samples into their MusyX groups. The Sounds page
      replaces them, in every group that has the sample, and refuses one the
      game's audio memory has no room for.
  - [x] Hear a replaced sound, a looping one and a voice line in the running
        game, in a match.
- [x] **3. Bigger character files.** `aram.rs` makes the ARAM chunk longer, on a
      disc copy and in a decomp folder's build, and `buffers.rs` refuses files
      the game has too little memory for.
  - [x] Play a match, a minigame and practice with a larger character model
        (Dolphin only, 195 KB; the largest original is 153 KB).
  - [x] Colour variants: every colour's file is enlarged together (`together.rs`).
  - [x] Practice loads `model_lod.dat` files into fixed memory. Larger ones are
        refused.
- [x] **Open a built ISO with files that moved.** `places.rs` reads where each
      file is from the ISO's own records, also when added code moved them.
- [ ] **4. Stadiums and objects.** glTF into the game's model format, with its
      collision and props. The models and the collision are done (Model import
      below). Hiding a park's own props needs a change to the game's code.
- [x] **5. Character models.** The same importer plus the skeleton, the skin
      weights and the shapes of faces and hands (`rigged.rs`).
- [ ] **6. Animations and sequenced songs.** Songs from MIDI work, but a file from
      a real music program hasn't been tried. Tracks from
      glTF are next.
- [x] **Undo and Redo** for every kind of edit, for as long as the editor is open.
- [x] **Game values the source writes as names** are picked from a list.
- [ ] **The European version's game values.**
- [ ] **New assets in a decomp folder.** A mod adds a file to the game under a
      name, its C code loads it by that name, and Build packs it. Nothing the
      game already has moves.
  - [x] Stage 1: files already in the game's format, and copies of the game's files
        ([docs/added-assets.md](docs/added-assets.md)).
  - [x] Pages for added files in the editor.
  - [x] Stage 2, pictures: added files made of PNGs, and other pictures in a copy.
  - [x] Stage 2, streamed music: songs from WAV, MP3 and more, as new files on the disc.
  - [x] Stage 2, sounds: new sound effects from WAV, MP3 and more.
  - [ ] Stage 2, the rest: songs and animations from MIDI and glTF.

Small things:

- [ ] Undoing a cloned character leaves its copied files, about 3 MB, at the end
      of `ZZZZ.dat`. The game doesn't use them.

### After v1.0

- [ ] **New stadiums and characters** (stage 3 of new assets), beside the ones the
      game has. They need rows in many of the code's tables, places on the select
      screens, and for a character more room in the save. Replacing existing
      stadiums and characters is in v1.0, above.

## Rust and decomp folders

A decomp folder is the decomp's C source, rebuilt into an ISO, with the game's
data extracted into an `assets/` folder.

- [x] **Rewrite the backend in Rust.** The Python backend is gone. Disc
      reading, LZSS, the archive index, the format decoders and the editing
      layer are in `crates/mssb-core`, and the editor is a Tauri app in
      `crates/mssb-editor`. The shared crate lives in this repo, and a decomp
      folder's build depends on it.
  - [x] Reference check: `tests/reference/GYQE01.json` holds the hashes for
        every entry of the retail US disc. Run it with
        `MSSB_GAME=<iso> cargo test --release -p mssb-core --test reference`.
        `--test samples` does the same for exported models, songs and movies, and
        `-p mssb-editor --test edit_and_undo` makes every kind of edit and undoes it.
  - [x] Cargo workspace (`crates/`): `mssb-core` (mssbtool's library), the
        `mssbtool` command line and the `mssb-editor` app. Rust runs in CI on
        Windows, Linux and macOS.
  - [ ] Decomp folders build mssbtool from this repo and drop their own copy
        (once this branch is on main).
  - [x] Archive and index layer.
  - [x] Tauri app serving the `/api/...` routes through the `mssb` scheme.
  - [x] Decoders: GX textures, C3 models and animation (with the glTF and
        COLLADA export), audio (MusyX, DSP, DTK ADPCM), text, then editing and
        project mode. The index builders and the scans are ported too.
- [x] **Browse by the original source layout.** Names come from mssb-dtk's
      `config/GYQE01/assets.txt` (`crates/mssb-core/src/assetlist.rs`, a shipped copy
      refreshed by `mssbtool editor update-asset-list`), the same tree as a decomp folder's
      `assets/`, and All files has a folder tree beside the table. The
      catalog groups became the sidebar.
- [x] **Open a decomp folder as well as a disc.** The folder's root
      opens like a disc (`crates/mssb-core/src/project.rs`): files are read from `assets/`,
      replacements are written there with the original kept for Restore, and
      the folder's build packs them. The music page writes into
      `assets/snd/my_snd_h/` the same way (not tried yet with a real
      install). Still to do: listing the files no record points
      at when the disc image is a .ciso/.rvz.
- [x] **Build and Play.** Build (a decomp folder only) runs its `python build.py`
      as a job and shows the log; Play starts Dolphin or Rio on the game: a
      decomp folder's built ISO, a disc image, or an extracted folder through
      `sys/main.dol`, so a disc can be tested without a build
      (`crates/mssb-core/src/playtest.rs`). The emulator's path is set in Game and settings;
      Rio and Dolphin are found in their usual places until then.
- [ ] **Make ISO for a disc.** Build for an extracted folder: pack it into an
      image for sharing or a console. Use mssbtool's `build-disc`, which is
      tested.
- [ ] **Start a project from a disc.** Set up a decomp folder and run
      `build.py --disc` for someone who has only a disc. Needs the build's
      toolchain installed, so it comes after the rest.

### Building: the decomp and the editor

People make a mod by forking [mssb-dtk](https://github.com/ProjectRio/mssb-dtk).
The editor opens the fork and runs its build.

- The decomp's `main` always matches the original game. Mods live in forks.
- The decomp builds only the code: main.dol and the RELs, with `configure.py`
  and ninja. It needs nothing from the editor.
- The editor does the rest: it extracts the disc and the assets into the fork's
  folder, runs that build, packs the ISO and plays it.
- The decomp owns every file and symbol name. The editor keeps names only for
  what the decomp's list doesn't cover: unreferenced data and other versions.
- An extracted disc folder stays the way in for people who don't write code:
  no compiler, and the change is patched into the game.

What it takes:

- [x] In the decomp: the library lists have their own file (`objects.py`), and a
      mod's new `.c` files join the build by themselves.
- [x] **Open an mssb-dtk folder** and extract the disc into it from the editor.
- [x] **Build it**: compile with its `configure.py` and ninja, then pack the
      code, the assets and the ISO here (`decomp.rs`).
- [x] The game still runs with about 16 KB more code and data in main.dol and in
      each REL. The added code was never called.
- [x] The Japanese version, beside the American one in the same folder.
- [ ] The European version. The code takes any release in `decomp::RELEASES`;
      its text, sounds and file list still need checking.
- [x] *Start a code mod* in the editor: copy the decomp or a fork of it, open it,
      extract the disc into it.
- [ ] Decide what `assets/` holds: the game's own formats, as now, or PNG, glTF
      and WAV converted by the build. The second needs an encoder for every
      format, so it follows the v1.0 list.

## Layout: browse by what things are (v0.6)

Anyone can find every asset and view, download, replace or restore it, whether
they mod the game or only want a model, texture or song.

- [x] A sidebar of kinds (characters, stadiums, objects, pictures, music,
      sounds, text, movies, game values), with All files for the folder tree,
      the table and the archive map.
- [x] A page for every file: what it holds, Download, Replace, Restore, the
      code that uses it, and a Details section.
- [x] Search for anything (Ctrl+K), and a Changes page that restores one
      change or all of them.
- [x] View and edit the numbers in the game's code, and character stats.
- [x] Pictures across files with multi-select download, and all music as WAV.
- [ ] Titles and row names for more of the game value tables
      (`crates/mssb-core/src/game_values.json`).
- [ ] Game values for the other versions of the game.
- [ ] Animations on the Objects page's models play only on a file's own page;
      show which bank belongs to which object.

## Editing

- [x] **Model import.** Bring an edited glTF or OBJ back into a C3 GeoPalette
      section: quantised positions, normals, UVs and vertex colours, display
      lists, the texture table, and hand-pose vertex sets for hands. The
      section re-basing writer (`crates/mssb-core/src/rebase.rs`) already slides the rest
      of the container to fit. Done in the core (`geo.rs`, `surface.rs`, `glb.rs`,
      `remodel.rs`): reading a glTF file and writing the section. Objects and stadiums
      are replaced on the file's page (`model_import.rs`), and a stadium that is too
      large for the game is refused (`park_size.rs`). A stadium's collision comes from
      a glTF file whose materials are named after the surfaces, with warnings for what
      goes wrong only in a match (`park_collision.rs`). Characters keep their bones, and
      the shapes of their faces and hands (`rigged.rs`, `skin.rs`, `morph.rs`).
- [x] **ARAM chunk rebuilder.** Character files can grow (`crates/mssb-core/src/aram.rs`).
- [ ] **Song import** for the sequenced songs, from MIDI (`songimport.rs`). It works;
      a file exported from Ableton Live still has to be tried in the game.
- [ ] **Faster REL replacements.** Anything referenced from menus.rel takes
      about a minute because the module is recompressed each time; cache it.
- [x] Texture replacement at any size (re-basing writer).
- [x] Dolphin texture packs: textures export under Dolphin's dump names.

## Data still not understood

- [x] Collision surface tags: game.rel's `BALL_COLLISION_TYPE` (grass, wall,
      structure, foul pole, dirt, pit, water, Chain Chomp hazard...; 0x80 =
      foul territory); the overlay is coloured by type with a legend.
- [x] **Stadium prop placement** (`crates/mssb-core/src/placement.rs`): every park's
      static tables in game.rel are read - palms, Thwomps, star panels, Chain
      Chomps, bench plants, sand stars, Piranha Plants, Peach's blocks, DK's
      cannons and Klaptraps, Toy Field's floor panels - and the scene animates
      them. Not drawn, because the game only spawns them mid-play: rolling
      barrels, Wario Palace's sandstorms (types 3 and 6), Bowser's fireballs
      (`BowserStadFireSpawners`), Toy Field's HOMERUN letters.
- [x] Animation event keys: (code, frame) pairs; the frame's high byte marks
      bat contact (0x80), pitch release (0x50), the catch (0x40),
      follow-through (0x60), last frame (0x20). Inferred from where they fall
      across every character, not from code. Still open: the meaning of the
      code channels other than 0x64 (0x3c, 0x32, 0x28, 0x1e), and playing the
      bat pose at the contact frame in the viewer.
- [ ] What separates two daytime files of the same stadium (their skies match).
- [x] Text control words, confirmed against the decomp's DrawText; strings
      render with the game's font pages and metrics.
- [x] **Stat editing**, on each character's page.
- [ ] **Line-up records.** Which menu reads the 48 filled 18-byte records
      after the stat rows, and what the nine 0x0A bytes per record are.
- [ ] **Camera sets** (`cameraDataFileDescriptor`, 461 KB): the stride guess says
      48-byte records; the layout is still unread.
- [x] Whether an unused model's animations are simply the entries after it in
      the archive. **They are not**, so the viewer will not guess: see
      "Animations are not found by adjacency" below.
- [x] The bat (built into the batting hands, pulled out by a hand pose).
- [x] The hand tables, event-track sets, grip records, game.rel tables.
- [x] The 37 no-character animation source banks.
- [x] Entry 89's DSP-ADPCM stream ("Letters", Hikaru Utada).

- [ ] **Names still open.** 17 table symbols are left as placeholders in
      `index/symbol_names.json` ("pending"): the three 54-entry menus.rel
      character tables (`clone.rs` already knows they are per-slot captain-select
      packs, which may be the evidence the review wanted), the five unplaced
      `MenuCommonTexFiles` copies, and `lbl_1_data_FB98` (a data pool base).
      Eight unreferenced animation banks, each followed by a small data file
      (entries 970/971, 1051/1052...), sit inside characters' animation-source
      blocks and match nothing; they stay `unidentified/`.

## Other versions of the game

- [x] Load the European (GYQP01), Japanese (GYQJ01) and kiosk-demo discs as
      well as the American one. The build is named from the disc header
      (`crates/mssb-core/src/versions.rs`) and its descriptor tables are found in its own
      main.dol (`crates/mssb-core/src/layout.rs`), so nothing is written down per version;
      each build gets its own index, built on first use.
- [ ] **Community names for the other builds.** `index/known_names.json` is a
      list of offsets in the American ZZZZ.dat. The same files could be
      matched across builds by content, so the names carry over.
- [ ] **Mario Stadium's props** are only recognised on the American disc,
      where the decomp names the `StadiumPropFiles` table; find that table by
      shape instead.

## Viewer feedback from the v0.2 testers (2026-09-16)

- [x] **Hands are textureless.** Fixed 2026-09-16 (parts with no textures keep the body's indices; viewed alone, an equipment file borrows its character's body texture set via `Store.texture_donor`). Was: the hand and glove containers
      carry no texture table; their draws index the character's *body*
      texture set (Luigi's hands use body textures 4, 8 and 9). `export_model`
      offsets part texture indices past the body's, so they dangle. Fix: when
      a part has no textures of its own, keep its indices as they are.
- [ ] **Hand poses are not animated.** The hands hang on wrist bones 19/25 and
      follow the arm, but the finger/bat pose sets (0x40001 sections, chosen
      per frame by the 0x64xx event tracks) are never switched, so the bat
      never appears at contact. Same item as "animated hands+bat" above. If a
      tester sees the hands not following the arm at all, that is a separate
      bug still to reproduce.
- [x] **Per-hand equipment selector.** Done 2026-09-16: `parts` takes per-side
      mesh names (`L_glove,R_bat`); the viewer has a dropdown per hand.
- [x] **Default playback speed.** Viewer now starts at 1/2x (2026-09-16); the true step is still unconfirmed. Tracks are exported at 60 frames/s
      (`anim.FRAME_RATE`) and the viewer starts at 1x; a tester reports the
      game looks like half that. `ANIMTick` is a stub in the decomp, so the
      real step is unconfirmed: start at 1/2x for now and find the frame
      advance in the actor update code to settle it.
- [x] **Bat only for Mario.** Not reproduced on the US disc, but Donkey Kong
      had no bat: his fist closes as the bat unfolds, so the whole hand never
      grew. `bat_pose()` now finds the draw that unfolds from under 0.1 to
      over 0.9 units (2026-09-16); DK's pose sets also cover only 301 of his
      327 vertices, which `parse_poses` now fills from the rest mesh. Every
      character with hands gets the bat now.
- [ ] **Animation names blank for most characters.** Names come from the
      source-bank twins (`twins.sequence_names`, tag `names:` in the index).
      On the US index 13-15 of 17 banks per character are named (Boo 1/17).
      A fresh index without `annotate`, or an EU/JP build, has none: either
      ship the annotation in every build's index or run it on first use.
- [ ] **Facial animation.** The body is one mesh plus the cap; faces are
      textures (the two 128x128 pages in the body set), so expressions must
      be texture or UV swaps, probably the unidentified event channels
      (0x3c, 0x32, 0x28, 0x1e). Research item.

- [x] **Prop packs render** (2026-09-16). `ball.gpc` and `toy_ball.gpc` (the
      ball, its shadow, a loose 144-triangle bat, the meet marker, banana,
      egg, Bullet Bill, Koopa shells, mushroom, fire flower, star, "special"),
      and `ball_kage.gpc`, list their sections out of order and repeat shared
      ones, which `parse_container` refused; each object's draws also count
      textures from the table right after its GeoPalette (`Store.texture_base`).
      The same table layout in `teamstar.gpc` is global, told apart by the
      indices fitting. Index records refreshed in all five builds.

- [x] **Text tables on every build** (2026-09-16). The second header word is
      not a version (US 0x131/0x132, EU 0x10d/0x10e, JP 0x1c4, demos 0x1d8
      and 0x2ed..), so `text.is_table` now recognises the table by its shape;
      each of the five builds indexes exactly its six tables. The EU disc
      decodes and draws like the US one.
- [x] **Japanese text** shows as characters, draws as the game does, and can
      be edited.
- [ ] **The demos' text.** Both kiosk demos
      encode their strings as proportional-font cells (the US demo too, at
      cell ids from 0x154 up), and `Store.font` does not find their font
      pages, so they show as `<cell N>` with no "as drawn" view. Needs the
      cell -> glyph remap and the font pages located per build.

## Animation fidelity

- [x] Exports and the viewer show what the game does between keys
      (`anim_curve.rs`), and every track is read.
- [ ] **Animation files cut short by the scan.** Nine animation files that the game
      never refers to (748, 970, 1051, 1061, 1110, 1132, 1239, 1294, 1434) end too
      early: `scan_unreferenced` takes a place inside the compressed file for the
      start of another, which is listed as the unknown file after it. Joining them
      changes the index, so it needs its own PR.
- [ ] Bank 13's sixteen sequences have no names in the game data; name them by
      hand from what they look like.

### Animations are not found by adjacency

Measured on the retail disc (2,596 entries), after asking whether a model in
the asset browser could just be given the banks that follow it. It cannot, and
the idea is parked rather than open:

- The game does not resolve animations positionally. Character assets come out
  of the subfiles table at `0x800F1D78`, a 54x19 grid of 16-byte descriptors
  indexed `slot * 19 + track` (`chars.classify`). Archive order is a packing
  artefact of whatever built ZZZZ.dat, not a link the game reads.
- The packing convention is real but narrow. The 576 classified anim files are
  exactly 18 per character across the 32 characters, in a contiguous run after
  that character's model. Even so, only 32 of 141 classified model files are
  immediately followed by an anim - the other 109 are followed by containers
  (54 same slot, 54 not) or textures - and 32 of the 576 banks have a
  *different* character's model as their nearest preceding model file.
- For the unused models this was actually about, the pattern is mostly absent:
  of 405 unclassified entries holding a model, 15 have an anim next and 346
  have a container. The rule would fire for under 4% of them, and those are
  the ones with no table to check the answer against.
- A wrong bank fails silently, which is what settles it. Tracks name a bone by
  id (`by_id.get(tr.bone)` in `c3._rig` and `dae._animations`) and bone ids are
  small integers reused across every skeleton, so a foreign bank binds 74-100%
  of its bones: Mario's binds 100% of them to Peach's, Daisy's, Bowser's and
  Wario's rigs. The result is fully rigged, plausible and wrong.
- There is already a sounder signal doing this job: 138 of those 405 unused
  models carry ANIM sections inside their own file, which is real containment,
  and `Store.banks` offers them today.

If it is ever wanted, the shape is an opt-in group in the bank dropdown -
labelled as a guess, listed under the in-file and slot-matched banks, never
preselected - not an automatic association.

## Shipping

- [x] **First tagged release**: v0.1 and v0.2 are tagged and released.
- [x] A macOS job in CI, so Mac builds are tested in every pull request, not only at
      release.
- [ ] Code signing / notarisation (deferred; needs an Apple developer account
      and a Windows certificate).
- [x] Windows installer, macOS disk image, in-app update check.

## Polish

- [x] ~~The deferred "Menu music" layered-song presets.~~ Not needed: a tester
      confirmed (2026-09-16) the main menu music is the sampled stereo pair
      34+35 in sound group 32 (US entry 67, 0x84f1800), not a mix of the
      sequenced songs.
- [ ] Bundle ffmpeg with the release so *Download MP4* gives H.264 out of
      the box; without it the fallback muxes Motion JPEG, which is correct
      but large and will not play in a browser.
- [ ] Stadium file variants: label the third Bowser Castle file (a daylight
      practice field) and any other odd ones by hand.
