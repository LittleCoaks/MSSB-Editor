# Music, sounds and songs

This page covers the game's audio: streamed music, sound effects and voices, sequenced
songs, and the audio formats. It is for people who replace, change or export audio in
the editor.

## Replacing streamed music

The **Music** page has a player for every track, a place to drop a new audio file on, and
*Restore original* buttons. The game must be an extracted folder or a decomp folder (see
[Choosing the game](game-files.md)).

Any audio the built-in decoder (symphonia) can open is converted to 48 kHz 16-bit stereo and
encoded to DTK ADPCM. The original is backed up once, before the first change. A song can
have any length. The game's code has a table with a length for each track, but the game
doesn't read it and streams the whole file.

The same from a terminal:

```bash
mssbtool editor game "D:\games\Mario Superstar Baseball.iso"   # or an extracted folder
mssbtool editor dump --only snd/      # extracts snd/ and sys/ beside the ISO (~180 MB) and pairs them
mssbtool editor dump                  # or the whole disc (1.4 GB), the folder Dolphin can boot
mssbtool editor music list
mssbtool editor music install song.mp3 --track mario_01_h.adp
mssbtool editor music restore --track mario_01_h.adp
mssbtool editor music --root "D:\dumps\GYQE01\files" list   # another dump, for this command only
```

The code is a port of [MSSB-Custom-Music](https://github.com/LittleCoaks/MSSB-Custom-Music)
in `crates/mssb-core/src/music/`: its encoder, resampler and installer. Decoding is
bit-exact, and the encoder is within 0.03 dB of Nintendo's `trkmake`. Its tests run with
`cargo test -p mssb-core`.

## Replacing sounds and voices

Replace a sound with *Replace…* beside it on the Sounds page, or on a sound group's Audio
tab. It takes a WAV, MP3, FLAC or other audio file. The file is resampled to the
original's rate, or to a rate you pick, and encoded to DSP-ADPCM
(`crates/mssb-core/src/dspenc.rs`). A looping sound uses the loop points saved in the
WAV, or else repeats from its start. A lower rate takes less of the game's audio memory.

176 of the samples are in more than one group. The game plays whichever copy it loaded
first, so the editor changes all of them. *Restore* puts one sound back.

Voices work the same way. Each character's voice clips are on the Voice tab of the
character's page, on the Characters page. *Replace…* beside a clip replaces it, a WAV link
downloads it, and *Restore* appears once it has changed.

Thirty-four of the groups are character voice sets, with 13 lines each. The editor maps
each of the 32 characters to its voice group with `ID_VOICE_GROUP` in
`crates/mssb-core/src/chars.rs`. The Sounds page links each voice group to its character's
page.

MusyX has 8 MB of audio memory for every group loaded at once. A match loads the voices of
all 18 players and comes within 416 KB of filling it in the unmodified game. Past the end
the engine plays the wrong data without an error. The editor adds up the largest
combination of groups for a match, a minigame, practice and the menus, and refuses a sound
that wouldn't fit (`crates/mssb-core/src/soundedit.rs`). A group can also grow by no more
than 512 KB, since how much main memory is free while it loads isn't known.

## Changing sequenced songs with MIDI

A sound group's Songs tab lists its songs. Each song has *Kit*, *MIDI* and *WAV* links and
an *Import MIDI…* button.

To change a song in a music program such as Ableton Live or FL Studio, download its Kit
and bring the result back with *Import MIDI*. The kit has the MIDI file, a recording, a
Read me, and the game's instruments twice: as a SoundFont, and as WAV files whose `smpl`
chunk has the base note and the loop.

- The import takes one MIDI file, or several with a part in each, since some programs
  export one clip at a time. The page lists the parts, and you pick an instrument, volume,
  pan, reverb and starting place for each. *Listen* plays the song or one part with the
  game's instruments, before anything is saved.
- What a file leaves out is filled in. A part whose name still says *Part 3* gets the
  instrument and levels of part 3 of the original. Others get a suggestion from their name
  or General MIDI number. The tempo and the loop can come from the file, from the original
  or from you, with the loop in bars and beats.
- A song has room for 15 parts and one drum kit. Notes or drums that an instrument can't
  play are listed. The sustain pedal becomes longer notes. Glides between notes and chorus
  are left out, because the game's player doesn't do them.
- The game's own names for the instruments aren't known. The names on the page describe
  how they sound, and are guesses.
- The game fades a song out when the next scene starts, so a longer song is cut off there.
  In a test, the home run song got about five seconds. The star chance cutscene is the
  exception: no other music starts until its song has ended, so it can't have a loop.
- All songs of a file share 128 KB, which a match had room for in a test. The original
  file is 39 KB, and a long song takes about 100 KB for 16,000 notes.

All 20 songs come back from their own MIDI files with the same notes, controllers, tempo
and loop. Three of them were played in Dolphin after that, and the recordings are the same
sample for sample. `songimport.rs` reads the parts and `songmake.rs` writes the game's
format.

## Exporting

Each song downloads as MIDI or WAV from the Songs tab.

A sound group downloads as a SoundFont 2 bank, from its file page (*Soundfont (.sf2)*) or
from the `.sf2` link beside the group on the Sounds page. The bank is written by
`crates/mssb-core/src/sf2.rs` at `/api/entry/<id>/soundfont.sf2`. The samples become the
`smpl` chunk. The macro, layer and keymap graph becomes preset and instrument zones, so the
game's instruments open in any sampler.

- A song group's normal pages land in bank 0 and its drum pages in bank 128. An sfx group
  gets one preset per FX-table entry. A file that has both, such as `group_28.dat`, gets
  the instruments in those banks and the effects from bank 1 on.
- Pitch follows what the game plays. The sample's base note is the root key, `ADD_KEY` and
  layer/keymap transposes become `coarseTune`, and cents become `fineTune`. A macro whose
  `SET_KEY` pins the pitch gets `scaleTuning` 0. The macro's curve table becomes the volume
  envelope.
- The format has no place for the game's reverb. Its envelopes fall in dB where the game's
  fall in a straight line, so a sampler comes close but isn't the same.

Each sample downloads as a WAV from the Sounds page or a sound group's Audio tab. A stereo
pair downloads as one stereo WAV at `/api/entry/<id>/audio/<n>/stereo.wav`. Each voice clip
downloads as a WAV from the character's Voice tab, and *Export all clips as WAV* writes
every clip of the character.

## How the player works

The Songs tab plays a song. `crates/mssb-core/src/player.rs` does what MusyX and the
console's sound chip do, step by step from the decomp's source: the macros, envelopes,
vibrato, volume curve, pan law, sample filter and reverb. It starts a song as the game
does, with the volume from the game's `sequenceMix` table.

All 19 songs of a match and the one of practice were recorded from the game in Dolphin,
with the crowd and the effects silenced, and laid over the player's output. They match in
notes, timing, pitch, balance and reverb. What is left over is 23 to 61 dB quieter than the
song.

Two things differ on purpose. The loudest point of a WAV is always at 90%. The four songs
that repeat until the game stops them play their loop twice and then fade.

Not modelled, because no song of the game uses them: the chorus, glides between notes, and
the limit of 48 music voices.

## How sound groups are stored

The game's sound effects run on Factor 5's MusyX engine (the decomp has its source under
`src/Musyx`). The 48 files of the `audioFileTable` table are group files. Each has four
sections: project, sample directory, pool and sample data. `sndPushGroup` takes them as
they are. `crates/mssb-core/src/musyx.rs` documents the layout.

In short, the project's FX table maps a sound-effect id to a macro. The macro's
`START_SAMPLE` steps name the samples. The sample directory gives each sample's offset,
rate, base note, loop and DSP-ADPCM coefficients.

The Sounds page lists the groups under Game sounds, Stadiums and Character voices. It
shows every sample of a group with the effects that use it. A button per effect plays its
sample.

Three MusyX groups carry music as plain samples rather than sequences, stored as separate
left and right samples of equal length. Group 0 is the Dictionary music (a 34.7 s loop).
Group 32 holds the main menu music (a 76.6 s loop, samples 34 and 35). Group 53 has a 20.7 s
pair plus a 4 s jingle pair. The file's Audio tab shows such a pair as one stereo player
with a stereo WAV download.

The jingles of a match, such as those for a home run or the end of the game, are not
recordings. They are MusyX sequences in two files that game.rel names. One has the 19
songs of a match and its minigames. The other has the single song of practice. A match
plays them with the instruments of sound group 29, in `group_28.dat`. Practice uses those
of group 54, in `group_28_practice.dat`. The names come from `MUSIC_TRACK` in the decomp.

`crates/mssb-core/src/song.rs` documents the arrangement layout, decodes the notes,
controllers, pitch bend and loops, and writes standard MIDI files. The tempo track and one
track per channel are written at 384 ticks per quarter. Program numbers are the group's
instrument slots, so a General MIDI player substitutes its own sounds. A loop is a pair of
markers, `loopStart` and `loopEnd`.

## Audio formats

Two ADPCM flavours are decoded to WAV on the fly (`crates/mssb-core/src/dsp.rs`):

- **Disc music**: the 17 `snd/my_snd_h/*.adp` files are GameCube DTK streams (48 kHz
  stereo, 32-byte frames, XA coefficients, arithmetic as in vgmstream's
  `ngc_dtk_decoder.c`). They are listed as entries 10000+ with archive `disc`, read
  straight from the ISO.
- **DSP-ADPCM**: any standard 0x60-byte DSPADPCM header found inside an entry becomes an
  audio stream. So far exactly one exists: the 288 s, 32 kHz mono stream inside the
  `AdGCForm` file at 0x8F2E808 (entry 89). It is not a sound bank. It is a complete,
  unlooped, fade-out master of "Letters" by Hikaru Utada (Deep River, 2002), identified by
  ear. Nothing in the game references it. It sits between two referenced files
  (`p_machine00.gpc` and `chain.gpc`), so it was packed by the build like any other asset,
  presumably a placeholder or test stream someone forgot to remove. The sound effects and
  voice lines are in the MusyX groups of the `audioFileTable` series (see
  [How sound groups are stored](#how-sound-groups-are-stored)).
