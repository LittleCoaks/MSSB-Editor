//! A song packed for a music program: its MIDI file, the instruments as a SoundFont and as WAV
//! files, a recording, and a text that says how they belong together.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use anyhow::Result;

use crate::dsp;
use crate::instruments::{self, Instrument};
use crate::midi;
use crate::musyx::{self, Sample};
use crate::render::Bank;
use crate::sf2::{self, Voice};
use crate::song::{EventKind, Song, PPQ};

/// A file name without characters that some systems don't allow.
fn safe(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect()
}

/// An instrument's number and sound, as the page shows them.
pub fn title(i: Instrument) -> String {
    let kind = if i.drums { "Drum kit" } else { "Instrument" };
    match i.drums {
        true => format!("{kind} {}", i.number),
        false => format!("{kind} {} - {}", i.number, instruments::sound(i)),
    }
}

/// A sample as a WAV file that says which key plays it as it is and where it loops.
fn sample_wav(bank: &Bank, v: &Voice) -> Result<Vec<u8>> {
    let s: &Sample = &v.sample;
    let pcm = musyx::decode(&bank.data, bank.group(), s, None)?;
    let points = pcm.len() / 2;
    let mut wav = dsp::wav(&pcm, s.rate, 1)?;
    let looped = s.loop_length > 0 && (s.loop_start + s.loop_length) as usize <= points;
    // manufacturer, product, ns per point, unity note, pitch fraction, SMPTE format and offset,
    // number of loops, extra data
    let ns = 1_000_000_000 / s.rate.max(1);
    let mut smpl = vec![
        0,
        0,
        ns,
        v.note.clamp(0, 127) as u32,
        0,
        0,
        0,
        looped.into(),
        0,
    ];
    if looped {
        let last = s.loop_start + s.loop_length - 1;
        smpl.extend([0, 0, s.loop_start, last, 0, 0]);
    }
    wav.extend(b"smpl");
    wav.extend((smpl.len() as u32 * 4).to_le_bytes());
    wav.extend(smpl.iter().flat_map(|x| x.to_le_bytes()));
    let size = wav.len() as u32 - 8;
    wav[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(wav)
}

fn read_me(song: &Song, name: &str) -> String {
    let mut t = String::new();
    let mut line = |s: &str| {
        t.push_str(s);
        t.push_str("\r\n");
    };
    line(name);
    line("");
    line("What is here");
    line(&format!("  {name}.mid    the notes"));
    line(&format!("  {name}.wav    how it sounds in the game"));
    line("  Instruments.sf2    the game's instruments for songs, as a SoundFont");
    line("  Samples            the same instruments as WAV files");
    line("");
    line("The parts of this song");
    for c in 0..16u8 {
        let keys = song.events.iter();
        let keys = keys.filter(|e| e.channel == c && e.kind == EventKind::Note);
        let n = keys.count();
        if let Some(i) = instruments::of_channel(song, c).filter(|_| n > 0) {
            line(&format!("  Part {}: {}, {n} notes", c + 1, title(i)));
        }
    }
    let beats = |t: i64| t as f64 / f64::from(PPQ);
    line("");
    line(&format!("Tempo: {} bpm at the start", song.bpm));
    if song.tempo.len() > 1 {
        line("It changes during the song. The MIDI file has the changes.");
    }
    if let Some(r) = song.repeat {
        line(&format!(
            "The song repeats from beat {:.2} to beat {:.2}, counted from 0.",
            beats(r.start),
            beats(r.end)
        ));
    }
    line("The descriptions of the instruments are guesses. Listen to them on the page.");
    line("");
    line("The simplest way");
    line("  1. Open the MIDI file in your music program and give the parts any instruments.");
    line("  2. Change the notes, or write your own song.");
    line("  3. Save it as MIDI. If the program saves one part or clip at a time, save each");
    line("     from the very start of the song, and keep \"Part 3\" and so on in its name.");
    line("  4. In MSSB Editor, choose Import MIDI at the song, pick all the files, and press");
    line("     Listen. You hear it with the game's instruments.");
    line("  5. Pick other instruments, a tempo and a loop if you want, and save.");
    line("");
    line("To hear the game's instruments in your program");
    line("  With a SoundFont player: load Instruments.sf2. Instrument 13 is preset 13 in bank 0,");
    line("  and the drum kits are in bank 128.");
    line("  With a sampler: use the WAV files in Samples. The list there says which keys play");
    line("  each file. In Ableton Live, drop one on a MIDI track to get a Simpler, and set its");
    line("  Transpose to the number in the list.");
    line("");
    line("What the game can play");
    line("  15 parts and a drum kit on channel 10, with volume, pan, reverb, pitch bend,");
    line("  vibrato (the modulation wheel) and changes of tempo.");
    line("  Effects and sounds of your music program are not in a MIDI file.");
    t
}

/// The kit as a zip file. `wav` is the song as the game plays it.
pub fn build(song: &Song, name: &str, bank: &Bank, wav: &[u8]) -> Result<Vec<u8>> {
    let name = safe(name);
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut add = |path: String, data: &[u8]| -> Result<()> {
        z.start_file(path, opts)?;
        Ok(z.write_all(data)?)
    };
    add("Read me.txt".into(), read_me(song, &name).as_bytes())?;
    let mid = midi::write(song, &name, |c| instruments::part_name(song, c))?;
    add(format!("{name}.mid"), &mid)?;
    add(format!("{name}.wav"), wav)?;
    add(
        "Instruments.sf2".into(),
        &sf2::build_songs(bank, "MSSB songs")?,
    )?;
    let mut list = String::from(
        "Keys are MIDI note numbers. 60 is middle C, which Ableton Live calls C3.\r\n\
         Transpose is for a sampler that plays the file as it is at 60, such as Simpler.\r\n",
    );
    for i in bank.instruments() {
        let folder = safe(&title(i));
        write!(list, "\r\n{folder}\r\n")?;
        let mut names = HashMap::new();
        for v in sf2::voices(bank, i)? {
            let (lo, hi) = v.keys;
            let keys = if lo == hi {
                format!("key {lo}")
            } else {
                format!("keys {lo}-{hi}")
            };
            // several can sound together
            let layer = names.entry(keys.clone()).or_insert(0);
            *layer += 1;
            let file = match *layer {
                1 => format!("{keys}.wav"),
                k => format!("{keys}, layer {k}.wav"),
            };
            let transpose = if v.fixed { i64::from(lo) } else { 60 } - v.note;
            write!(list, "  {file}: transpose {transpose:+}")?;
            if v.cents != 0 {
                write!(list, ", {:+} cents", v.cents)?;
            }
            if v.quieter > 0 {
                write!(list, ", {:.1} dB", -v.quieter as f64 / 10.0)?;
            }
            if i.drums {
                write!(list, ", {}", instruments::drum(lo))?;
            }
            list.push_str("\r\n");
            add(format!("Samples/{folder}/{file}"), &sample_wav(bank, &v)?)?;
        }
    }
    add("Samples/List.txt".into(), list.as_bytes())?;
    Ok(z.finish()?.into_inner())
}
