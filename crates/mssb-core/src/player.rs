//! Plays a sequenced song the way the game's sound library, MusyX, does.
//!
//! The library runs once per millisecond: `seqHandle` hands out the song's events, `macHandle`
//! runs each voice's macro and `HandleVoices` works out pitch and volume. Every fifth
//! millisecond the console's sound chip mixes the 160 samples in between. This follows those
//! steps, with the formulas of the decomp's `libs/Musyx/src`:
//!
//! * `seq.c`: tempo, notes, controllers, the pitch bend and modulation streams, and loops;
//! * `synthmacros.c`: the macro commands in `KNOWN`, which are the ones that the game's
//!   instruments for songs use;
//! * `synth.c`: pitch every 15 ms (key, detune, bend, vibrato) and volume every 5 ms;
//! * `synth_adsr.c`: the envelope, which rises and falls in straight lines;
//! * `hw_volconv.c`: the volume curve and the pan law;
//! * `reverb.c`: the reverb, set up as the game's `initSoundHooksAndEffects` does.
//!
//! What it leaves out: the chorus and the filter (controllers 93 and 79) and glides between notes
//! (controller 65), which the game's songs keep off, the macro commands outside `KNOWN`, and the
//! limit of 48 voices, which the game's songs don't reach.

use std::sync::{Arc, LazyLock};

use anyhow::Result;

use crate::musyx::bytes_at;
use crate::render::{Bank, Part};
use crate::song::{Event, EventKind, Song, TEMPO_UNIT};

pub const RATE: u32 = 32000;
/// Samples in a millisecond, and milliseconds in a frame of the sound chip.
const MS: usize = 32;
const SUBS: usize = 5;
const FRAME: usize = MS * SUBS;
/// A looping song plays its loop this often, and then fades.
const PASSES: u32 = 2;
const FADE_FRAMES: usize = 400;
/// Longest sound after the last note, for a sample that loops and never gets a key-off.
const TAIL_FRAMES: usize = 2000;

/// The macro commands that the player carries out, or that only matter when voices run out
/// (0x30, 0x31 and 0x38). 0x46 picks the controller for the reverb; the game's macros pick the
/// one that it has anyway.
pub const KNOWN: [u8; 18] = [
    0x00, 0x07, 0x08, 0x0C, 0x10, 0x11, 0x12, 0x14, 0x17, 0x18, 0x19, 0x1C, 0x30, 0x31, 0x33, 0x38,
    0x46, 0x59,
];

const MODULATION: usize = 1;
const VOLUME: usize = 7;
const PAN: usize = 10;
const EXPRESSION: usize = 11;
const REVERB: usize = 91;
const CHORUS: usize = 93;
const BEND: usize = 0x80;

/// How the game starts a song.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    /// The channel setup in the sound file.
    pub setup: Option<u16>,
    /// 0..127, for the whole song.
    pub volume: u8,
}

/// `musyx_vol_tab`: a level of 0..1 as a gain. The library has a table with a value for each whole
/// level. This curve is within two steps of 1/32767 of it.
static VOLUMES: LazyLock<[f32; 129]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let x = (i as f64 / 127.0).min(1.0) - 1.0;
        let v = (1.0 + x).powf(2.004639) * (0.367440 * x + 0.061653 * x * x).exp();
        ((v * 32767.0).round() / 32767.0) as f32
    })
});

pub(crate) fn gain(level: f32) -> f32 {
    let x = level.clamp(0.0, 1.0) * 127.0;
    let i = x as usize;
    let f = x - i as f32;
    (1.0 - f) * VOLUMES[i] + f * VOLUMES[i + 1]
}

/// `CalcBus`: how much of a sound goes left and right, for a pan of 0..127.
fn sides(pan: f32) -> [f32; 2] {
    const LAW: [f32; 4] = [0.0, 0.7079, 1.0, 1.0];
    let side = |p: f32| {
        let i = p as usize;
        let f = p - i as f32;
        (1.0 - f) * LAW[i] + f * LAW[i + 1]
    };
    let p = ((pan - 1.0).max(0.0) / 63.0).min(2.0);
    [side(2.0 - p), side(p)]
}

/// The sound chip's filter between a sample's points, for a cutoff of 12.8 kHz: four points at
/// each of 128 places. A sinc in a Kaiser window gives its coefficients within 3/32768.
static FILTER: LazyLock<[[f32; 4]; 128]> = LazyLock::new(|| {
    fn bessel(x: f64) -> f64 {
        let (mut sum, mut term) = (1.0, 1.0);
        for k in 1..30 {
            term *= (x / 2.0 / f64::from(k)).powi(2);
            sum += term;
        }
        sum
    }
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            let y = j as f64 - 1.0 - (i as f64 + 0.5) / 128.0;
            let window = bessel(7.05904 * (1.0 - (y / 2.0).powi(2)).max(0.0).sqrt());
            let s = std::f64::consts::PI * 0.752777 * y;
            (0.802275 * s.sin() / s * window / bessel(7.05904)) as f32
        })
    })
});

/// `sndSin`: 4096 steps a turn, up to 4096.
fn sine(angle: u64) -> i64 {
    let turn = (angle & 0xFFF) as f64 / 4096.0;
    ((turn * std::f64::consts::TAU).sin() * 4096.0) as i64
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Stage {
    New,
    Attack,
    Decay,
    Sustain,
    Release,
    /// Asked for, and done in the next millisecond of the sound chip.
    LetGo,
    Cut,
}

/// `ADSR_VARS` in its linear mode, with times in ms. Levels are 16.16, from 0 to 0x7FFF.
#[derive(Clone)]
struct Envelope {
    attack: i64,
    decay: i64,
    sustain: i64,
    release: i64,
    stage: Stage,
    left: i64,
    level: i64,
    delta: i64,
}

impl Envelope {
    /// Without one of its own a sound is at full level, and stops at once when let go.
    const NONE: [u16; 4] = [0, 0, 0x1000, 0];

    fn new([attack, decay, sustain, release]: [u16; 4]) -> Envelope {
        Envelope {
            attack: attack.into(),
            decay: decay.into(),
            sustain: (i64::from(sustain) << 3).min(0x7FFF),
            release: release.into(),
            stage: Stage::New,
            left: 0,
            level: 0,
            delta: 0,
        }
    }

    /// `salChangeADSRState`: true when the sound is over.
    fn advance(&mut self) -> bool {
        const FULL: i64 = 0x7FFF_0000;
        if self.stage == Stage::New {
            self.stage = Stage::Attack;
            self.left = self.attack;
            if self.attack != 0 {
                self.level = 0;
                self.delta = FULL / self.attack;
                return false;
            }
        }
        if self.stage == Stage::Attack {
            self.stage = Stage::Decay;
            self.left = self.decay;
            if self.decay != 0 {
                self.level = FULL;
                self.delta = -((FULL - (self.sustain << 16)) / self.decay);
                return false;
            }
        }
        if self.stage == Stage::Decay && self.sustain != 0 {
            self.stage = Stage::Sustain;
            self.level = self.sustain << 16;
            self.delta = 0;
            return false;
        }
        self.level = 0;
        true
    }

    fn let_go(&mut self, ms: i64) {
        self.stage = Stage::Release;
        self.left = ms.max(1);
        self.delta = if ms == 0 { 0 } else { -(self.level / ms) };
    }

    /// One millisecond: the level it starts at, what each sample adds, and whether it is over.
    fn step(&mut self) -> (f32, f32, bool) {
        match self.stage {
            Stage::LetGo => self.let_go(self.release),
            Stage::Cut => self.let_go(10),
            _ => {}
        }
        let start = (self.level >> 16) as f32;
        if self.stage == Stage::Sustain {
            return (start, 0.0, false);
        }
        let delta = if self.delta >= 0 {
            self.delta >> 21
        } else {
            -(-self.delta >> 21)
        };
        self.level += self.delta;
        self.left -= 1;
        let over = self.left == 0 && self.advance();
        (start, delta as f32, over)
    }
}

/// A sample, decoded.
struct Sound {
    pcm: Arc<Vec<f32>>,
    /// Loop start and length, when it loops.
    repeat: Option<(u64, u64)>,
    base: i64,
    rate: f64,
}

impl Sound {
    fn at(&self, i: i64) -> f32 {
        let Ok(mut i) = u64::try_from(i) else {
            return 0.0;
        };
        if let Some((start, len)) = self.repeat {
            if i >= start + len {
                i = start + (i - start) % len;
            }
        }
        self.pcm.get(i as usize).copied().unwrap_or(0.0)
    }
}

/// What the sound chip does with a voice for one millisecond.
#[derive(Clone, Copy, Default)]
struct Sub {
    on: bool,
    step: u64,
    level: f32,
    delta: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Wait {
    Run,
    Until(u64),
    Forever,
}

struct Vibrato {
    /// In 1/256 ms.
    period: u64,
    /// In 1/256 of a key.
    range: i64,
    by_wheel: bool,
    time: u64,
}

impl Vibrato {
    /// `mcmdVibrato`: `keys` and `cents` up and down, once per `ms`.
    fn new(keys: i8, cents: i8, by_wheel: bool, ms: u64) -> Option<Vibrato> {
        if ms == 0 {
            return None;
        }
        let (k, c) = (i64::from(keys), i64::from(cents));
        let (k, c, down) = match (k < 0, c < 0) {
            (true, _) => (-k, c.abs(), true),
            (false, true) if k == 0 => (0, -c, true),
            (false, true) => (k - 1, 100 - c, false),
            (false, false) => (k, c, false),
        };
        let period = ms * 256;
        Some(Vibrato {
            period,
            range: k * 256 + c * 256 / 100,
            by_wheel,
            time: if down { period / 2 } else { 0 },
        })
    }
}

struct Voice {
    note: u32,
    channel: usize,
    /// The macro's next command, and where the macro ends. None once it is over.
    code: Option<(usize, usize)>,
    wait: Wait,
    waited: u64,
    wakes_on_key_off: bool,
    wakes_on_end: bool,
    began: u64,
    released: bool,
    group: u8,

    org_key: i64,
    key: i64,
    detune: i64,
    /// Keys down and up.
    bend_range: [i64; 2],
    bend: i64,
    vibrato: Option<Vibrato>,
    next_pitch: u64,
    last_pitch: u64,
    step: u64,

    /// 16.16, up to 127.
    volume: i64,
    /// What the volume goes to, and how much of the way in a ms.
    fade: Option<(i64, i64)>,
    last_volume: u64,
    pan: i64,
    curve: Option<[u16; 4]>,

    sound: Option<Sound>,
    playing: bool,
    fresh: bool,
    ended: bool,
    env: Envelope,
    /// In 1/65536 of a point.
    pos: u64,
    subs: [Sub; SUBS],
    /// Left and right, then the same for the reverb: at the end of the last frame, and wanted.
    was: [f32; 4],
    want: [f32; 4],
}

struct Channel {
    controls: [u8; 134],
    program: Option<u8>,
    bend_range: i64,
}

impl Channel {
    fn new() -> Channel {
        let mut ch = Channel {
            controls: [0; 134],
            program: None,
            bend_range: 2,
        };
        ch.set(&[
            (VOLUME, 127),
            (PAN, 64),
            (EXPRESSION, 127),
            (98, 127),
            (99, 127),
            (100, 127),
            (101, 127),
            (BEND, 64),
        ]);
        ch
    }

    fn set(&mut self, values: &[(usize, u8)]) {
        for &(c, v) in values {
            self.controls[c] = v & 0x7F;
        }
    }

    /// `inpGetMidiCtrl`: 14 bits.
    fn get(&self, c: usize) -> i64 {
        let v = |i: usize| i64::from(self.controls[i]);
        match c {
            0..0x40 => v(c & 31) << 7 | v((c & 31) + 32),
            BEND => v(BEND) << 7 | v(BEND + 1),
            _ => v(c) << 7,
        }
    }

    /// Volume and expression together, 0..1.
    fn level(&self) -> f32 {
        ((self.get(VOLUME) * self.get(EXPRESSION)) >> 14) as f32 / 16383.0
    }

    /// `inpWarmMIDIDefaults`, for controller 121.
    fn reset(&mut self) {
        self.set(&[
            (MODULATION, 0),
            (MODULATION + 32, 0),
            (EXPRESSION, 127),
            (EXPRESSION + 32, 127),
            (64, 0),
            (65, 0),
            (66, 0),
            (67, 0),
            (69, 0),
            (BEND, 64),
        ]);
    }
}

struct Line {
    data: Vec<f32>,
    at: usize,
    last: f32,
}

impl Line {
    fn new(len: usize) -> Line {
        Line {
            data: vec![0.0; len + 1],
            at: 0,
            last: 0.0,
        }
    }

    /// Stores `x`, and reads what was stored `len` samples ago for the next one.
    fn swap(&mut self, x: f32) {
        self.data[self.at] = x;
        self.at = (self.at + 1) % self.data.len();
        self.last = self.data[self.at];
    }
}

/// The reverb of `reverb.c` for one side.
struct Reverb {
    combs: [Line; 3],
    passes: [Line; 3],
    feedback: [f32; 3],
    low: f32,
    waiting: f32,
}

impl Reverb {
    const TIME: f32 = 2.0;
    const MIX: f32 = 0.8;
    const DAMPING: f32 = 0.5;
    const COLORATION: f32 = 1.0;

    fn new(side: usize) -> Reverb {
        let combs = [1789, 1999, 2333];
        Reverb {
            combs: combs.map(Line::new),
            passes: [433, 149, [47, 73][side]].map(Line::new),
            feedback: combs.map(|n| 10f32.powf(n as f32 * -3.0 / (RATE as f32 * Self::TIME))),
            low: 0.0,
            waiting: 0.0,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        // The game asks for 0.1 s before the reverb starts. The library never moves on in the line
        // that holds it back, because `HandleReverb` stores its place at the wrong address, so
        // the wait is one sample.
        let late = std::mem::replace(&mut self.waiting, x);
        let mut sum = 0.0;
        for (line, k) in self.combs.iter_mut().zip(self.feedback) {
            line.swap(late + k * line.last);
            sum += line.last;
        }
        let pass = |line: &mut Line, x: f32| {
            let old = line.last;
            let v = Self::COLORATION * old + x;
            line.swap(v);
            old - Self::COLORATION * v
        };
        let y = pass(&mut self.passes[0], sum);
        let y = pass(&mut self.passes[1], y);
        let damping = 1.0 - (Self::DAMPING * 0.8 + 0.05);
        self.low = damping * self.low + 0.3 * y;
        let y = pass(&mut self.passes[2], self.low);
        let wet = Self::MIX * 0.6;
        wet * y + (0.6 - wet) * x
    }
}

struct Player<'a> {
    bank: &'a mut Bank,
    volume: f32,
    /// In ms.
    now: u64,
    channels: [Channel; 16],
    voices: Vec<Voice>,
    random: u32,
}

/// The song at 32 kHz, left and right, at the level that the game mixes it.
pub fn play(song: &Song, bank: &mut Bank, start: Start) -> Result<Vec<[f32; 2]>> {
    let mut p = Player {
        bank,
        volume: f32::from(start.volume.min(127)) / 127.0,
        now: 0,
        channels: std::array::from_fn(|_| Channel::new()),
        voices: Vec::new(),
        random: 1,
    };
    if let Some(setup) = start
        .setup
        .and_then(|id| p.bank.midisetup.get(&id))
        .copied()
    {
        for (c, [program, volume, pan, reverb, chorus]) in setup.into_iter().enumerate() {
            p.program(c, program);
            p.channels[c].set(&[
                (VOLUME, volume),
                (PAN, pan),
                (REVERB, reverb),
                (CHORUS, chorus),
            ]);
        }
    }

    let repeat = song.repeat.as_ref().filter(|r| r.end > r.start);
    let again: Vec<&Event> = repeat.map_or_else(Vec::new, |r| {
        let on = |e: &&Event| e.time >= r.start && r.tracks >> e.track & 1 == 1;
        song.events.iter().filter(on).collect()
    });
    let mut events = song
        .events
        .iter()
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let mut tempo = song.tempo.iter().peekable();
    let beats = |t: u32| f64::from(t) / f64::from(TEMPO_UNIT);
    let mut bpm = beats(song.tempo.first().map_or(120 * TEMPO_UNIT, |t| t.1));
    // in 1/65536 of a tick: the place in the song, and how much has been played
    let (mut at, mut played) = (0i64, 0i64);
    let mut passes = 0;
    let mut notes: Vec<(i64, u32)> = Vec::new();
    let mut next_note = 0;

    let mut out: Vec<[f32; 2]> = Vec::new();
    let mut sent = [[[0f32; 2]; FRAME]; 2];
    let mut reverbs = [Reverb::new(0), Reverb::new(1)];
    let (mut tail, mut quiet, mut faded) = (0, 0, 0);
    loop {
        let mut over = false;
        for sub in 0..SUBS {
            loop {
                while let Some(t) = tempo.next_if(|t| i64::from(t.0) <= at >> 16) {
                    bpm = beats(t.1);
                }
                while let Some(e) = events.next_if(|e| e.time <= at >> 16) {
                    if e.kind == EventKind::Note {
                        next_note += 1;
                        if p.start_note(e, next_note)? {
                            let end = (played >> 16) - (at >> 16) + e.time + i64::from(e.length);
                            notes.push((end, next_note));
                        }
                    } else {
                        p.event(e, &mut notes);
                    }
                }
                match repeat {
                    Some(r) if r.end <= at >> 16 && events.peek().is_none() => {
                        at -= (r.end - r.start) << 16;
                        passes += 1;
                        events = again.clone().into_iter().peekable();
                        tempo = song.tempo.iter().peekable();
                    }
                    _ => break,
                }
            }
            notes.retain(|&(end, id)| {
                let over = end <= played >> 16;
                if over {
                    p.key_off(|v| v.note == id);
                }
                !over
            });
            p.run_macros()?;
            for i in 0..p.voices.len() {
                p.update(i, sub);
            }
            let ticks = (bpm * 0.0064 * 65536.0) as i64;
            at += ticks;
            played += ticks;
            p.now += 1;
            over = events.peek().is_none() && notes.is_empty() && repeat.is_none();
        }

        let mut frame = [[0f32; 4]; FRAME];
        for v in &mut p.voices {
            v.mix(&mut frame);
        }
        p.voices.retain(|v| v.playing || v.code.is_some());
        // what goes to the reverb comes back two frames later
        let n = out.len() / FRAME % 2;
        let mut peak = 0f32;
        for (i, x) in frame.iter().enumerate() {
            let old = std::mem::replace(&mut sent[n][i], [x[2], x[3]]);
            let y: [f32; 2] = std::array::from_fn(|c| x[c] + reverbs[c].next(old[c]));
            peak = peak.max(y[0].abs()).max(y[1].abs());
            out.push(y);
        }

        if passes >= PASSES {
            let from = out.len() - FRAME;
            for (i, y) in out[from..].iter_mut().enumerate() {
                let left = 1.0 - (faded * FRAME + i) as f32 / (FADE_FRAMES * FRAME) as f32;
                *y = y.map(|v| v * left);
            }
            faded += 1;
            if faded == FADE_FRAMES {
                break;
            }
        }
        if over {
            tail += 1;
            let silent = peak < 1e-4 && p.voices.iter().all(|v| !v.playing);
            quiet = if silent { quiet + 1 } else { 0 };
            if quiet == 20 || tail == TAIL_FRAMES {
                break;
            }
        }
    }
    Ok(out)
}

impl Player<'_> {
    /// `DoPrgChange`: a program that the bank doesn't have is ignored.
    fn program(&mut self, channel: usize, program: u8) {
        if self.bank.page(program, channel == 9).is_some() {
            self.channels[channel].program = Some(program);
        }
    }

    fn event(&mut self, e: &Event, notes: &mut Vec<(i64, u32)>) {
        let c = usize::from(e.channel) & 15;
        let ch = &mut self.channels[c];
        match e.kind {
            EventKind::Note => {}
            EventKind::Program => self.program(c, e.a),
            EventKind::Bend => ch.set(&[(BEND, e.a), (BEND + 1, e.b)]),
            EventKind::Modulation => ch.set(&[(MODULATION, e.a), (MODULATION + 32, e.b)]),
            EventKind::Control => match e.a {
                121 => ch.reset(),
                123 => {
                    notes.clear();
                    self.key_off(|_| true);
                }
                _ => {
                    // controllers 100 and 101 at 0 make 6 the range of the pitch bend
                    if e.a == 6 && ch.controls[100] == 0 && ch.controls[101] == 0 {
                        ch.bend_range = i64::from(e.b.min(24));
                        for v in self.voices.iter_mut().filter(|v| v.channel == c) {
                            v.bend_range = [ch.bend_range; 2];
                        }
                    }
                    ch.set(&[(usize::from(e.a & 0x7F), e.b)]);
                }
            },
        }
    }

    /// `synthStartSound`: true when the note has a voice.
    fn start_note(&mut self, e: &Event, note: u32) -> Result<bool> {
        let c = usize::from(e.channel) & 15;
        let program = self.channels[c].program;
        let Some(id) = program.and_then(|p| self.bank.page(p, c == 9)) else {
            return Ok(false);
        };
        let before = self.voices.len();
        self.start(id, note, c, e.a.into(), e.b.into(), 64)?;
        Ok(self.voices.len() > before)
    }

    fn start(
        &mut self,
        id: u16,
        note: u32,
        channel: usize,
        key: i64,
        volume: i64,
        pan: i64,
    ) -> Result<()> {
        let part = Part {
            code: (0, 0),
            key,
            volume,
            pan,
        };
        let mut parts = Vec::new();
        self.bank.parts(id, part, 0, &mut parts)?;
        let bend = self.channels[channel].bend_range;
        let now = self.now;
        let voices = parts
            .iter()
            .map(|p| Voice::new(note, channel, p, bend, now));
        self.voices.extend(voices);
        Ok(())
    }

    /// `macSetExternalKeyoff`: a macro that waits for the end of the note goes on.
    fn key_off(&mut self, which: impl Fn(&Voice) -> bool) {
        for v in self.voices.iter_mut().filter(|v| which(v)) {
            v.released = true;
            if v.wakes_on_key_off {
                v.wake(self.now);
            }
        }
    }

    fn run_macros(&mut self) -> Result<()> {
        let mut i = 0;
        // a macro can start another voice, which runs in the same millisecond
        while i < self.voices.len() {
            let v = &mut self.voices[i];
            if let Wait::Until(t) = v.wait {
                if t <= self.now {
                    v.wake(self.now);
                    v.waited = t;
                }
            }
            if v.ended && v.wakes_on_end {
                v.wake(self.now);
            }
            let mut steps = 0;
            while self.voices[i].wait == Wait::Run && self.voices[i].code.is_some() && steps < 32 {
                self.step(i)?;
                steps += 1;
            }
            i += 1;
        }
        Ok(())
    }

    /// One command of a voice's macro.
    fn step(&mut self, i: usize) -> Result<()> {
        let v = &mut self.voices[i];
        let Some((at, end)) = v.code else {
            return Ok(());
        };
        if at + 8 > end {
            v.code = None;
            return Ok(());
        }
        v.code = Some((at + 8, end));
        // the command's two words, highest byte first
        let [a3, a2, a1, op, b3, b2, b1, b0] = bytes_at::<8>(&self.bank.data, at)?;
        let id = u16::from_be_bytes([a2, a1]);
        let time = u64::from(u16::from_be_bytes([b3, b2]));
        match op & 0x7F {
            0x00 => v.code = None,
            // wait, for a time in ms, the end of the note or the end of the sample
            0x07 => {
                let (key_off, end) = (a1 & 1 != 0, a3 & 1 != 0);
                let over = v.sound.is_some() && !v.playing;
                if time == 0 || (key_off && v.released) || (end && over) {
                    return Ok(());
                }
                let from = if b0 & 1 != 0 { v.began } else { v.waited };
                v.wait = match from + time {
                    _ if time == 0xFFFF => Wait::Forever,
                    until if until > self.now => Wait::Until(until),
                    until => {
                        v.waited = until;
                        return Ok(());
                    }
                };
                v.wakes_on_key_off = key_off;
                v.wakes_on_end = end;
            }
            // play another macro
            0x08 => {
                let (note, channel, pan) = (v.note, v.channel, v.pan);
                let key = (v.org_key + i64::from(a3 as i8)).clamp(0, 127);
                let volume = v.volume >> 16;
                self.start(id & 0x3FFF, note, channel, key, volume, pan)?;
            }
            0x0C => {
                if let Some(&curve) = self.bank.curves.get(&id) {
                    v.curve = Some(curve);
                    v.env = Envelope::new(curve);
                }
            }
            0x10 => {
                let Some(s) = self.bank.samples.get(&id).cloned() else {
                    return Ok(());
                };
                let pcm = self.bank.pcm(&s)?;
                let (start, len) = (u64::from(s.loop_start), u64::from(s.loop_length));
                let loops = len > 0 && start + len <= pcm.len() as u64;
                v.sound = Some(Sound {
                    pcm,
                    repeat: loops.then_some((start, len)),
                    base: s.base_note.into(),
                    rate: s.rate.into(),
                });
                v.env = Envelope::new(v.curve.unwrap_or(Envelope::NONE));
                v.pos = 0;
                v.fresh = true;
                v.ended = false;
                v.playing = true;
                v.next_pitch = self.now;
            }
            0x11 => v.env.stage = Stage::Cut,
            0x12 => {
                if v.env.stage < Stage::LetGo {
                    v.env.stage = Stage::LetGo;
                }
            }
            // fade in to a part of the volume
            0x14 => {
                let target = ((v.volume * i64::from(a1)) >> 7) + (i64::from(a2) << 16);
                let target = target.min(0x7F_0000);
                v.fade = Some((target, target / time.max(1) as i64));
                v.volume = 0;
            }
            // a key at random between two, or around the note's
            0x17 => {
                let (low, high) = if b1 == 0 {
                    (i64::from(a1.min(a3)), i64::from(a1.max(a3)))
                } else {
                    let near = |k: i64| k.clamp(0, 127);
                    (near(v.key - i64::from(a1)), near(v.key + i64::from(a3)))
                };
                let mut random = |n: i64| {
                    self.random = self.random.wrapping_mul(0x41C6_4E6D).wrapping_add(12345);
                    i64::from(self.random >> 16) % n
                };
                v.key = low + random(high - low + 1);
                v.detune = if b0 != 0 {
                    random(201) - 100
                } else {
                    i64::from(a2 as i8)
                };
            }
            0x18 => {
                let from = if a3 == 0 { v.key } else { v.org_key };
                v.key = (from + i64::from(a1 as i8)).clamp(0, 127);
                v.detune = i64::from(a2 as i8);
            }
            0x19 => {
                v.key = i64::from(a1 & 0x7F);
                v.detune = i64::from(a2 as i8);
            }
            0x1C => v.vibrato = Vibrato::new(a1 as i8, a2 as i8, a3 & 3 != 0, time),
            0x33 => v.bend_range = [i64::from(a2), i64::from(a1)],
            // of the sounds in a group, only the last one plays on
            0x59 => {
                v.group = 0;
                if a1 != 0 {
                    let same = |v: &Voice| v.group == a1 && v.code.is_some();
                    if a2 == 0 {
                        self.key_off(same);
                    } else {
                        for o in self.voices.iter_mut().filter(|o| same(o)) {
                            o.code = None;
                            o.env.stage = Stage::Cut;
                        }
                    }
                    self.voices[i].group = a1;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// `HandleVoices` for one voice, and its millisecond of the sound chip's work.
    fn update(&mut self, i: usize, sub: usize) {
        let v = &mut self.voices[i];
        let ch = &self.channels[v.channel];
        if self.now >= v.next_pitch {
            v.pitch(ch, self.now);
        }
        if let Some((target, delta)) = v.fade {
            v.volume = (v.volume + delta * (self.now - v.last_volume) as i64).min(target);
            if v.volume == target {
                v.fade = None;
            }
        }
        v.last_volume = self.now;
        if !v.playing {
            return;
        }
        if sub == 0 || v.fresh {
            let pan = v.pan as f32 + (ch.get(PAN) - 0x2000) as f32 / 128.0;
            let level = v.volume as f32 / 8_323_072.0 * self.volume * ch.level();
            let reverb = 128.0 / 127.0 * level * ch.get(REVERB) as f32 / 16383.0;
            let [l, r] = sides(pan.clamp(0.0, 127.0));
            let (dry, wet) = (gain(level), gain(reverb));
            v.want = [dry * l, dry * r, wet * l, wet * r];
        }
        if std::mem::take(&mut v.fresh) {
            v.was = v.want;
            let asked = std::mem::replace(&mut v.env.stage, Stage::New);
            if v.env.advance() {
                v.playing = false;
                v.ended = true;
                return;
            }
            if asked >= Stage::LetGo {
                v.env.stage = asked;
            }
        }
        let (level, delta, over) = v.env.step();
        v.subs[sub] = Sub {
            on: true,
            step: v.step,
            level,
            delta,
        };
        if over {
            v.playing = false;
            v.ended = true;
        }
    }
}

impl Voice {
    fn new(note: u32, channel: usize, part: &Part, bend_range: i64, now: u64) -> Voice {
        Voice {
            note,
            channel,
            code: Some(part.code),
            wait: Wait::Run,
            waited: now,
            wakes_on_key_off: false,
            wakes_on_end: false,
            began: now,
            released: false,
            group: 0,
            org_key: part.key,
            key: part.key,
            detune: 0,
            bend_range: [bend_range; 2],
            bend: 0,
            vibrato: None,
            next_pitch: now,
            last_pitch: now,
            step: 0,
            volume: part.volume << 16,
            fade: None,
            last_volume: now,
            pan: part.pan,
            curve: None,
            sound: None,
            playing: false,
            fresh: false,
            ended: false,
            env: Envelope::new(Envelope::NONE),
            pos: 0,
            subs: [Sub::default(); SUBS],
            was: [0.0; 4],
            want: [0.0; 4],
        }
    }

    /// `UnYieldMacro`: the macro goes on, and the pitch is worked out anew.
    fn wake(&mut self, now: u64) {
        if self.wait != Wait::Run {
            self.wait = Wait::Run;
            self.waited = now;
            self.wakes_on_key_off = false;
            self.wakes_on_end = false;
            self.next_pitch = now;
        }
    }

    /// `LowPrecisionHandler`: the pitch, every 15 ms.
    fn pitch(&mut self, ch: &Channel, now: u64) {
        let Some(sound) = &self.sound else {
            return;
        };
        let mut cents = (self.key << 16) + (self.detune << 16) / 100;
        // the wheel no longer moves a note that has been let go
        if self.env.stage < Stage::Release {
            self.bend = ch.get(BEND) - 0x2000;
        }
        cents += self.bend_range[usize::from(self.bend >= 0)] * self.bend * 8;
        if let Some(vib) = &mut self.vibrato {
            vib.time += (now - self.last_pitch) * 256;
            let mut offset = sine(vib.time % vib.period * 16 / (vib.period / 256));
            if vib.by_wheel {
                offset = (offset * (ch.get(MODULATION) >> 7)) >> 7;
            }
            cents += (vib.range * offset) >> 4;
        }
        self.last_pitch = now;
        self.next_pitch = now + 15;

        // between two keys the library draws a straight line
        let key = (cents >> 16).clamp(0, 127);
        let speed = sound.rate * 2f64.powf((key - sound.base) as f64 / 12.0) * 4096.0;
        let speed = (speed / f64::from(RATE)).floor();
        let above = (speed * 1.059_463_1).floor() - speed;
        let speed = speed + (above * (cents & 0xFFFF) as f64 / 65536.0).floor();
        self.step = speed.min(16383.0) as u64 * 16;
    }

    /// The sound chip's part: 160 samples.
    fn mix(&mut self, frame: &mut [[f32; 4]; FRAME]) {
        let Some(sound) = &self.sound else {
            return;
        };
        let delta: [f32; 4] = std::array::from_fn(|i| (self.want[i] - self.was[i]) / FRAME as f32);
        let end = match sound.repeat {
            Some(_) => u64::MAX,
            None => sound.pcm.len() as u64,
        };
        for (n, sub) in self.subs.iter().enumerate().filter(|s| s.1.on) {
            for i in 0..MS {
                // the chip moves on first, and then uses the last four points that it has read
                self.pos += sub.step;
                let point = self.pos >> 16;
                if point > end {
                    self.playing = false;
                    self.ended = true;
                    break;
                }
                let taps = &FILTER[(self.pos >> 9 & 127) as usize];
                let x: f32 = (0..4)
                    .map(|j| taps[j] * sound.at(point as i64 - 4 + j as i64))
                    .sum();
                let x = x * (sub.level + sub.delta * i as f32) / 32768.0;
                let at = n * MS + i;
                for (k, out) in frame[at].iter_mut().enumerate() {
                    *out += x * (self.was[k] + delta[k] * at as f32);
                }
            }
        }
        self.was = self.want;
        self.subs = [Sub::default(); SUBS];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_and_pan() {
        assert_eq!(gain(0.0), 0.0);
        assert_eq!(gain(1.0), 1.0);
        assert!((gain(0.5) - 0.2106).abs() < 1e-3);
        assert_eq!(sides(64.0), [0.7079, 0.7079]);
        assert_eq!(sides(0.0), [1.0, 0.0]);
        assert_eq!(sides(127.0), [0.0, 1.0]);
    }

    #[test]
    fn the_filter_keeps_a_steady_level() {
        for taps in FILTER.iter() {
            assert!((taps.iter().sum::<f32>() - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn an_envelope_moves_in_straight_lines() {
        let mut e = Envelope::new([4, 2, 0x800, 4]);
        assert!(!e.advance());
        let levels: Vec<f32> = (0..8).map(|_| e.step().0).collect();
        assert_eq!(
            levels,
            [0.0, 8191.0, 16383.0, 24575.0, 32767.0, 24575.0, 16384.0, 16384.0]
        );
        e.stage = Stage::LetGo;
        let release: Vec<(f32, bool)> = (0..4).map(|_| e.step()).map(|s| (s.0, s.2)).collect();
        assert_eq!(
            release,
            [
                (16384.0, false),
                (12288.0, false),
                (8192.0, false),
                (4096.0, true)
            ]
        );
    }

    #[test]
    fn the_reverb_dies_away() {
        let mut r = Reverb::new(0);
        assert!((r.next(1.0) - 0.12).abs() < 1e-6);
        let tail: Vec<f32> = (0..RATE * 3).map(|_| r.next(0.0)).collect();
        let peak = |t: &[f32]| t.iter().fold(0f32, |a, b| a.max(b.abs()));
        assert_eq!(peak(&tail[..1700]), 0.0);
        assert!(peak(&tail[1700..4000]) > 0.01);
        assert!(peak(&tail[2 * RATE as usize..]) < 0.001);
    }
}
