# MSSB Editor

MSSB Editor is a desktop app for looking inside the GameCube game Mario Superstar
Baseball and changing it. It shows the game's characters, stadiums, pictures, music,
sounds, text, movies and numbers, and lets you replace almost all of them.

It works with every release: the American, European and Japanese discs and both kiosk
demos. You need your own copy of the game. The editor contains none of it.

![The Game values page of MSSB Editor](docs/images/game-values.jpg)

## Install

Download the file for your computer from the
[newest release](https://github.com/ProjectRio/MSSB-Editor/releases/latest):

- **Windows:** `MSSB.Editor_..._x64-setup.exe`
- **macOS:** `MSSB.Editor_..._universal.dmg`
- **Linux:** the `.AppImage` or the `.deb`

These pages describe the newest code, which can be ahead of the last release.

## Choose your game

1. Start the editor. The first time, it opens **Game and settings**.
2. Pick your disc image (`.iso`, `.rvz` and other formats) or a folder extracted from one.
3. To change things, press the button that extracts the disc. Your disc image is never
   changed.

Press **Play** to start the changed game in Dolphin or Project Rio.
More: [Choosing the game](docs/game-files.md).

## What you can edit

- **Characters:** models, animations, colours, pictures, voices, stats and chemistry
- **Stadiums and objects:** models, animations, walls and ground, pictures
- **Pictures:** every texture, from a PNG of any size
- **Music:** the streamed music from any audio file, and the short songs through MIDI
- **Sounds and voices**
- **Text:** menus, messages and challenge mode lines
- **Game values:** speeds, bounces, timing and thousands of other tables
- **Files:** any file, in the game's own format

Changes can be undone, and every file can be put back to its original. The game's data
can also be exported: models as glTF, COLLADA or OBJ, pictures as PNG, sounds and music
as WAV, songs as MIDI, movies as MP4.

## Change the game's code

A **decomp folder** is a copy of [mssb-dtk](https://github.com/ProjectRio/mssb-dtk), the
game's C source. Under **Game and settings**, open **Start a code mod** to make one. The
editor then edits its assets, builds it and starts it, while you change the code. Building
needs [Python](https://www.python.org/) and ninja.
More: [Decomp folders](docs/decomp-folders.md) and
[adding files to the game](docs/added-assets.md).

## Build the editor

You need [Rust](https://rustup.rs/) and [Node.js](https://nodejs.org/).

```bash
cd frontend && npm ci && npm run build && cd ..
cargo run --release -p mssb-editor
```

More: [Working on the editor](docs/development.md).

## Documentation

[docs/](docs/README.md) has a page for each subject: how to use each part of the app, the
command line, and how the game stores its data. [TODO.md](TODO.md) lists what's left.

## Credits

- [mssb-dtk](https://github.com/ProjectRio/mssb-dtk), the decompilation of the game, is
  where the file names and most of what the editor knows about the game come from. The
  movie decoder is ported from it.
- roeming's [MssbAssetDecompressor](https://github.com/roeming/MssbAssetDecompressor) and
  [MSSB-Export-Models](https://github.com/roeming/MSSB-Export-Models) showed how to find
  the files and read the models, and gave many files their names.
- DrSeil worked out the character tables and
  [how to clone a character](https://github.com/DrSeil/mssb-dtk/tree/feat/character-cloning-texture-decoupling).
- [vgmstream](https://github.com/vgmstream/vgmstream) is the reference for decoding the
  disc's music.

The license is [MIT](LICENSE).
