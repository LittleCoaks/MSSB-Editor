# Sample: a picture added to the game

This mod adds one picture to the American release and shows it in place of the
second logo when the game starts. [Adding files to the game](../../docs/added-assets.md)
explains each step.

- `added/tex/my_logo.toml` gives the file its name and says what it is made of.
- `added/tex/my_logo.png` is the picture, 256 by 128 pixels. Build turns it into
  one RGB5A3 texture.
- `boot_scenes.patch` is the C code that loads and draws it.

To try it, in a decomp folder with your disc extracted:

1. Copy `added/` into the folder.
2. Run `git apply <path to>/boot_scenes.patch` there.
3. Press **Build**, then **Play**. Press A at the health warning.

The patch was made for mssb-dtk at `30f58699`. If it no longer applies, make the
same changes by hand.
