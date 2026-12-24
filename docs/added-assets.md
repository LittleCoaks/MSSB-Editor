# Adding files to the game

A mod in a [decomp folder](decomp-folders.md) can add files to the
game. You give a file a name, your C code loads it by that name, and Build packs
it. The game's own files keep their places.

[samples/added-logo](../samples/added-logo) is a small mod that does this.

## Add a file

In the editor, **All files** has **Add a file…**, for a PNG picture, a sound, a song or a
file already in the game's format. **Make a copy…** on the page of one of the game's
files adds a second file like it, and you can replace the pictures in the copy.
Songs from MIDI and animations are added [from the page of a song](#songs-from-midi) and
[from a 3D view](#animations). Added files are in the `added` folder there. Each has a page with its C name, the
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
sounds = ["boing.wav", "bell.wav"]   # sound effects; see below
```

```toml
stream = "my_song.adp"               # streamed music; see below
```

```toml
file = "my_logo.dat"                 # beside the description, already in the game's format
```

```toml
built = "my_font.dat"                # the same, made by your own build step; see below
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
- `compress = false` under `file`, `built` or `pictures` stores it uncompressed, for code that streams
  it from the disc.
- Both releases of the game use the same lines. A table such as `[GYQJ01]` holds
  different ones for that release.
- Git doesn't keep empty folders. If your code always includes the header below,
  put a README in `added/` so the folder, and with it the header, is always there.

### A file your build makes

`built` is for a file that a script of yours makes, such as one cut from the game's own
art, which you can't commit. The path starts in the release's build folder, so
`built = "my_font.dat"` is `build/GYQE01/my_font.dat`, and in `build/GYQP01/`
or `build/GYQJ01/` for the European and Japanese releases. It has to be in the game's format.

Make it with a ninja step in `configure.py`, which lists the script and everything it
reads as inputs:

```python
config.custom_build_rules = [
    {"name": "my_font", "command": "$python tools/my_font.py $out", "description": "FONT $out"},
]
config.custom_build_steps = {
    "pre-compile": [
        {
            "rule": "my_font",
            "outputs": config.build_dir / config.version / "my_font.dat",
            "implicit": ["tools/my_font.py"],
        },
    ],
}
```

Build runs the step when one of its inputs is newer than the file, and packs what it made.
It stops if no step makes the file, or if the step ran and the file isn't there.
Its C name is there from the first build on, because it doesn't depend on the contents.
In the editor, its page shows what is in it once a build has made it.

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

## Sounds

**Add a file…** with a WAV, MP3, FLAC or OGG can make a sound effect of it. The
folder keeps a mono WAV of at most 32,000 Hz, which is the rate the console plays.
One added file can hold many sounds, and they are loaded together. **Add sounds…** on
its page adds more. A sound repeats if its WAV has a loop in it, which most sound
editors can set.

The header has a name for the file, one for its group and one for each sound. For
`added/sfx/my_sounds.toml` with `boing.wav` in its list:

- `ADDED_ASSET_SFX_MY_SOUNDS`: the file's record
- `ADDED_GROUP_SFX_MY_SOUNDS`: the group's number
- `ADDED_SOUND_SFX_MY_SOUNDS_BOING`: the sound's number. When the WAV has the same
  name as the file, as in `added/sfx/boing.toml`, it is only `ADDED_SOUND_SFX_BOING`.

The game has to load the group before a sound can play. This loads it when the game
starts and keeps it loaded. It takes three changes:

1. At the end of `src/main/sound/sound_setup.c`, with `#include "added_assets.h"` at
   the top and `BOOL loadMySounds(void);` in `include/main/sound/sound_setup.h`:

   ```c
   // Returns TRUE once the sounds are ready.
   BOOL loadMySounds(void) {
       static MatchFileDescriptor file = { ADDED_ASSET_SFX_MY_SOUNDS };
       static AudioGroupHeader* sounds;

       if (sounds == NULL) {
           sounds = ARAMTransfer(&file, 0, DISK_LOAD_RAW, 0);
           return FALSE;
       }
       if (g_DiskLoader.loadStatus.bytes[1] != DISK_LOAD_NONE_RUNNING) {
           return FALSE;
       }
       relocateAudioGroupHeader(sounds);
       pushSoundGroup(ADDED_GROUP_SFX_MY_SOUNDS, sounds);
       trimAudioGroupToSamples(&sounds);
       return TRUE;
   }
   ```

2. In `popAllButCommonSoundGroup`, in the same file, change `i > 0` to `i > 1`. The
   game unloads every group but the first between scenes, and yours is the second.

3. In `src/main/system/rel_loader.c`, under `case REL_LOADER_RESIDENT_DONE:`, after
   the `if` that waits for `childResult`:

   ```c
   if (!loadMySounds()) {
       break;
   }
   ```

Then play a sound from anywhere:

```c
sndFXStart(ADDED_SOUND_SFX_MY_SOUNDS_BOING, 0x7F, SOUND_PAN_CENTER);
```

`0x7F` is the full volume. A sound that repeats plays until you stop it:

```c
u32 hum = sndFXStart(ADDED_SOUND_SFX_MY_SOUNDS_HUM, 0x7F, SOUND_PAN_CENTER);
sndFXKeyOff(hum);
```

All loaded sounds share 8 MB of audio memory. When it is full, the game plays wrong
sounds without an error. The file's page shows how much it takes and how much is free.

This adds code to the game, which moves the code after it. Rio's codes are written
for the original places, so a mod like this can crash in Project Rio with its codes
on. It works in plain Dolphin.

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

## Songs from MIDI

These are songs that the game's synthesizer plays, such as the short ones during a match.
They are much smaller than streamed music, and play beside it.

On the **Songs** tab of `audio/sequenced_songs.dat`, import your MIDI file into the song
whose instruments you want, as if to replace it. Then use *Add as a new song…* instead.
The song keeps the instruments of that one, so note its number.

This loads `added/song/my_tune.toml` for a match, in
`src/game/match_setup/match_loading.c`. Include `added_assets.h` at the top, and put this
above `loadMatchFiles`:

```c
static MatchFileDescriptor myTuneFile = { ADDED_ASSET_SONG_MY_TUNE };
u32* myTune;
```

In `loadMatchFiles`, add two steps above `default:`. The match starts after the last step.

```c
case MATCH_LOAD_STEP_WAIT_FOR_SONG_TABLES + 1:
    myTune = ARAMTransfer(&myTuneFile, 0, 0, 0);
    g_SimulationControl.loadStep++;
    break;
case MATCH_LOAD_STEP_WAIT_FOR_SONG_TABLES + 2:
    if (g_DiskLoader.loadStatus.bytes[1] == DISK_LOAD_NONE_RUNNING) {
        g_SimulationControl.loadStep++;
    }
    break;
```

To play it, add this to `src/game/sound/m_sound.c`, below `sound_playSequence`, and call
`playMyTune()` during the match:

```c
extern u32* myTune;
void playMyTune(void);

void playMyTune(void) {
    // 0 is the song it was made from: the first on the page
    SeqPlayEntry* like = (SeqPlayEntry*)crowdSequenceTable + 0;
    u32 playing = sndSeqPlayEx(like->sgid, like->sid, (u8*)myTune + myTune[0], NULL, 0);

    sndSeqVolume(127, 0, playing, SND_SEQVOL_CONTINUE);
}
```

127 is the full volume. `sndSeqVolume(0, 0, playing, SND_SEQVOL_STOP)` stops the song.

## Animations

In a model's 3D view, pick any of its animations and use *Add a new animation…* below it.
It takes a glTF file (`.glb`) made from the model's download, as for
[replacing an animation](models.md#replacing-an-animation). A new one can have any length.
It fits only models with the same skeleton. On another character it looks broken.

Load it as the song above, with two steps of its own. Include `C3/anim.h` too:

```c
static MatchFileDescriptor myWaveFile = { ADDED_ASSET_ANIM_MY_WAVE };
ANIMBank* myWave;
```

```c
case MATCH_LOAD_STEP_WAIT_FOR_SONG_TABLES + 3:
    myWave = ARAMTransfer(&myWaveFile, 0, 0, 0);
    g_SimulationControl.loadStep++;
    break;
case MATCH_LOAD_STEP_WAIT_FOR_SONG_TABLES + 4:
    if (g_DiskLoader.loadStatus.bytes[1] == DISK_LOAD_NONE_RUNNING) {
        ANIMGet(myWave);
        g_SimulationControl.loadStep++;
    }
    break;
```

`ANIMGet` prepares the file for use, and must run only once. Without the song, the steps
are `+ 1` and `+ 2`.

To play it, for example in `src/game/match_setup/match_main.c`, include
`main/model/actor_object.h` and add:

```c
extern ANIMBank* myWave;
void playMyWave(int slot);

void playMyWave(int slot) {
    ActorObjectEntry* actor = getAnimObjectActor(hugeAnimStruct.objects[slot]);

    actor->anim = myWave;
    actor->seqNum = 0;
    actor->frame = 0.0f;
    actor->speed = 1.0f;
    actor->blendTime = 0.0f;
    actor->animPending = actor->framePending = actor->speedPending = TRUE;
    actor->loopAnim = LOOP_ANIM_APPLY | LOOP_ANIM_LOOP;
}
```

`playMyWave(ACTOR_SLOT_BATTER)` plays it on the batter. The other slots are in
`include/HugeAnimStruct.h`. It repeats until the game starts another animation on that
character. For one that plays once, leave out `| LOOP_ANIM_LOOP`.

## When something goes wrong

**The file 'added_assets.h' cannot be opened.** The header is written into
`build/<ID>/include/` by Build in the editor and by `mssbtool decomp build`. If you
compile with ninja yourself, write it first:

```
mssbtool decomp header <folder>
```

There is no header when the folder has no `added/`. If the header is there and C
still can't find it, your copy of mssb-dtk is too old: update it.

**no step of the build makes build/....** A `built` line names a file that no ninja step
has as an output. Add the step to `configure.py`, or remove the description.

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

- **After v1.0:** new stadiums and characters. They need new rows in many
  of the code's tables, and a new character changes the save's layout. mssb-dtk's
  [Getting started](https://github.com/ProjectRio/mssb-dtk/blob/main/docs/getting_started.md#adding-a-character-or-a-stadium-what-the-compiler-will-point-to)
  explains how the compiler finds the tables that miss a row.
