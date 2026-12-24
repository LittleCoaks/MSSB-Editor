# Instructions for agents

- **Keep out of the user's settings.** The app and `mssbtool editor` keep
  `config.json`, the cache and extracted files in the user's data folder
  (`%APPDATA%\MSSB Editor` on Windows, see [docs/development.md](docs/development.md)).
  Commands such as `editor game` and `editor dump` write there. Set
  `MSSB_EDITOR_HOME` to a temporary folder for every test, script and trial
  run of the app or of `mssbtool editor`, and name the game with `MSSB_GAME`.
- **Never edit the user's game.** Try edits on a copy in a temporary folder,
  and give extractions a temporary folder too.
- **Never commit game files** or anything taken from them.
