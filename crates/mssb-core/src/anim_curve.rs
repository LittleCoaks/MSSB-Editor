//! What the game shows between the keys of an animation.
//!
//! A port of `animPipe.c` in the decomp's C3 library, in the same single precision. The game
//! smooths most rotations and translations with tangents stored beside the keys. [`Track::baked`]
//! turns a track into keys that look the same with straight steps between them, which is all that
//! glTF and COLLADA programs agree on.

use crate::anim::{Key, Track};

/// The angle, in radians, that a baked rotation may be off by.
pub const ANGLE: f64 = 0.001;
/// How far a baked translation or scale may be off, in the model's units.
pub const DISTANCE: f64 = 0.001;

/// How a value moves from one key to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    Hold,
    /// a straight step, or slerp for a rotation
    #[default]
    Linear,
    Bezier,
    /// with the times eased
    Hermite,
    Squad,
    SquadEase,
}

impl Mode {
    /// Two bits of the interpolation byte: how a translation or a scale moves.
    pub(crate) fn vector(bits: u8) -> Mode {
        match bits & 3 {
            0 => Mode::Hold,
            1 => Mode::Linear,
            2 => Mode::Bezier,
            _ => Mode::Hermite,
        }
    }

    /// Three bits of it: how a rotation moves. The game stops at any other number.
    pub(crate) fn rotation(bits: u8) -> Option<Mode> {
        match bits & 7 {
            0 => Some(Mode::Hold),
            4 => Some(Mode::Squad),
            5 => Some(Mode::SquadEase),
            6 => Some(Mode::Linear),
            _ => None,
        }
    }
}

/// The tangents of a vector at one key: towards the key before it and the one after.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tangents<const N: usize> {
    pub incoming: [f32; N],
    pub outgoing: [f32; N],
    pub ease_in: f32,
    pub ease_out: f32,
}

impl<const N: usize> Default for Tangents<N> {
    fn default() -> Self {
        Tangents {
            incoming: [0.0; N],
            outgoing: [0.0; N],
            ease_in: 0.0,
            ease_out: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Curve {
    pub quat: Tangents<4>,
    pub trans: Tangents<3>,
    pub scale: Tangents<3>,
}

fn narrow<const N: usize>(v: [f64; N]) -> [f32; N] {
    v.map(|x| x as f32)
}

fn wide<const N: usize>(v: [f32; N]) -> [f64; N] {
    v.map(f64::from)
}

fn sin(x: f32) -> f32 {
    f64::from(x).sin() as f32
}

fn blend(from: [f32; 4], to: [f32; 4], first: f32, second: f32) -> [f32; 4] {
    std::array::from_fn(|i| first * from[i] + second * to[i])
}

/// `SlerpQuat`. Unlike glTF's, it goes the long way round when the two are more than half a turn
/// apart.
pub fn slerp(from: [f32; 4], to: [f32; 4], time: f32) -> [f32; 4] {
    let cos = from[0] * to[0] + from[1] * to[1] + from[2] * to[2] + from[3] * to[3];
    if 1.0 + cos > 0.000001 {
        if 1.0 - cos > 0.000001 {
            let angle = f64::from(cos).acos() as f32;
            let part = time * angle;
            let r = 1.0 / sin(angle);
            blend(from, to, r * sin(angle - part), r * sin(part))
        } else {
            blend(from, to, 1.0 - time, time)
        }
    } else {
        let side = [-to[1], to[0], -to[3], to[2]];
        let part = std::f32::consts::FRAC_PI_2 * time;
        blend(
            from,
            side,
            sin(std::f32::consts::FRAC_PI_2 - part),
            sin(part),
        )
    }
}

/// `EaseTime`, with the mistake in it: its factor is far below zero for a small easing, which
/// throws the value a long way off between two keys. The disc eases one animation, a Goomba's
/// cutscene, whose keys are a frame apart. So [`Track::baked`] never runs into it.
fn ease(time: f32, mut out: f32, mut into: f32) -> f32 {
    let sum = out + into;
    if time == 0.0 || time == 1.0 || sum == 0.0 {
        return time;
    }
    let k = if sum > 1.0 {
        let r = 1.0 / sum;
        out *= r;
        into *= r;
        0.5 - r
    } else {
        0.5 - 1.0 / sum
    };
    if time < out {
        time * (time * (k / out))
    } else if time < 1.0 - into {
        k * (2.0 * time - out)
    } else {
        let left = 1.0 - time;
        -(left * (left * (k / into)) - 1.0)
    }
}

fn vector(
    mode: Mode,
    a: [f64; 3],
    b: [f64; 3],
    from: &Tangents<3>,
    to: &Tangents<3>,
    t: f32,
) -> [f64; 3] {
    let (a, b, o, i) = (narrow(a), narrow(b), from.outgoing, to.incoming);
    wide(match mode {
        Mode::Hold => a,
        Mode::Bezier => {
            let (sq, u) = (t * t, 1.0 - t);
            std::array::from_fn(|k| {
                let first = u * a[k] + 3.0 * t * (o[k] + a[k]);
                let second = 3.0 * sq * (i[k] + b[k]) + u * first;
                t * sq * b[k] + u * second
            })
        }
        Mode::Hermite => {
            let t = ease(t, from.ease_out, to.ease_in);
            let (sq, cube) = (t * t, t * t * t);
            let d = 2.0 * cube - 3.0 * sq;
            let (next, now) = (cube - sq, cube - (2.0 * sq - t));
            std::array::from_fn(|k| next * i[k] + (now * o[k] + ((1.0 + d) * a[k] - d * b[k])))
        }
        _ => std::array::from_fn(|k| t * b[k] + (1.0 - t) * a[k]),
    })
}

fn rotation(
    mode: Mode,
    a: [f64; 4],
    b: [f64; 4],
    from: &Tangents<4>,
    to: &Tangents<4>,
    t: f32,
) -> [f64; 4] {
    let (a, b) = (narrow(a), narrow(b));
    wide(match mode {
        Mode::Hold => a,
        Mode::Squad | Mode::SquadEase => {
            let t = if mode == Mode::SquadEase {
                ease(t, from.ease_out, to.ease_in)
            } else {
                t
            };
            let side = slerp(from.outgoing, to.incoming, t);
            slerp(slerp(a, b, t), side, 2.0 * (1.0 - t) * t)
        }
        _ => slerp(a, b, t),
    })
}

/// The angle between two rotations.
pub fn angle(a: [f64; 4], b: [f64; 4]) -> f64 {
    let len = |q: [f64; 4]| q.iter().map(|x| x * x).sum::<f64>().sqrt();
    let n = len(a) * len(b);
    if n == 0.0 {
        return 0.0;
    }
    // from the difference and not the cosine, which can't tell small angles apart
    let s = if a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>() < 0.0 {
        -1.0
    } else {
        1.0
    };
    let (la, lb) = (len(a), len(b));
    let half: [f64; 4] = std::array::from_fn(|i| a[i] / la - s * b[i] / lb);
    4.0 * (len(half) / 2.0).min(1.0).asin()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|i| (a[i] - b[i]) * (a[i] - b[i]))
        .sum::<f64>()
        .sqrt()
}

/// What a program shows between two keys: the short way round, and a value that holds stays.
fn plain(track: &Track, a: &Key, b: &Key, time: f64) -> Key {
    let t = (time - a.time) / (b.time - a.time);
    let line = |x: [f64; 3], y: [f64; 3], m: Mode| match m {
        Mode::Hold => x,
        _ => std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t),
    };
    Key {
        time,
        quat: a.quat.zip(b.quat).map(|(x, y)| {
            if track.quat_mode == Mode::Hold {
                return x;
            }
            let dot: f64 = x.iter().zip(y).map(|(p, q)| p * q).sum();
            let y = if dot < 0.0 { y.map(|v| -v) } else { y };
            wide(slerp(narrow(x), narrow(y), t as f32))
        }),
        trans: a
            .trans
            .zip(b.trans)
            .map(|(x, y)| line(x, y, track.trans_mode)),
        scale: a
            .scale
            .zip(b.scale)
            .map(|(x, y)| line(x, y, track.scale_mode)),
    }
}

/// The rotation that Blender shows between two keys. It moves the four numbers on their own, which
/// is off by a degree in the middle of a wide turn.
fn blended(track: &Track, a: &Key, b: &Key, time: f64) -> Option<[f64; 4]> {
    let (x, y) = a.quat.zip(b.quat)?;
    if track.quat_mode == Mode::Hold {
        return Some(x);
    }
    let t = (time - a.time) / (b.time - a.time);
    let dot: f64 = x.iter().zip(y).map(|(p, q)| p * q).sum();
    let y = if dot < 0.0 { y.map(|v| -v) } else { y };
    Some(std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t))
}

/// How far apart two poses are, where 1 is as much as [`ANGLE`] and [`DISTANCE`] allow.
pub fn apart(a: &Key, b: &Key) -> f64 {
    let q = a.quat.zip(b.quat).map_or(0.0, |(x, y)| angle(x, y) / ANGLE);
    let v = |x: Option<[f64; 3]>, y: Option<[f64; 3]>| {
        x.zip(y).map_or(0.0, |(x, y)| distance(x, y) / DISTANCE)
    };
    q.max(v(a.trans, b.trans)).max(v(a.scale, b.scale))
}

impl Track {
    /// The pose that the game shows at a time in frames, within the track.
    pub fn at(&self, time: f64) -> Option<Key> {
        let i = self
            .keys
            .partition_point(|k| k.time <= time)
            .saturating_sub(1);
        Some(match self.keys.get(i + 1) {
            Some(_) => self.between(i, time),
            None => Key {
                time,
                ..self.keys.get(i)?.clone()
            },
        })
    }

    /// The pose between key `i` and the next.
    fn between(&self, i: usize, time: f64) -> Key {
        let (a, b) = (&self.keys[i], &self.keys[i + 1]);
        let t = if b.time > a.time {
            (time as f32 - a.time as f32) / (b.time as f32 - a.time as f32)
        } else {
            0.0
        };
        let none = Curve::default();
        let from = self.curves.get(i).unwrap_or(&none);
        let to = self.curves.get(i + 1).unwrap_or(&none);
        Key {
            time,
            quat: a
                .quat
                .zip(b.quat)
                .map(|(x, y)| rotation(self.quat_mode, x, y, &from.quat, &to.quat, t)),
            trans: a
                .trans
                .zip(b.trans)
                .map(|(x, y)| vector(self.trans_mode, x, y, &from.trans, &to.trans, t)),
            scale: a
                .scale
                .zip(b.scale)
                .map(|(x, y)| vector(self.scale_mode, x, y, &from.scale, &to.scale, t)),
        }
    }

    /// The track with enough keys that straight steps between them show what the game does, in
    /// programs that turn evenly and in those that blend a rotation's four numbers. Its
    /// own keys stay, and others are put on whole frames between them where they are needed.
    pub fn baked(&self) -> Vec<Key> {
        let mut out: Vec<Key> = Vec::with_capacity(self.keys.len());
        for i in 0..self.keys.len() {
            // of two keys at one time the game shows the second, and glTF allows only one
            let time = |i: usize| self.keys.get(i).map(|k: &Key| k.time);
            if time(i + 1) == time(i) {
                continue;
            }
            out.push(self.keys[i].clone());
            let Some(next) = self.keys.get(i + 1) else {
                break;
            };
            let first = self.keys[i].time.floor() as i64 + 1;
            let frames: Vec<Key> = (first..next.time.ceil() as i64)
                .map(|f| self.between(i, f as f64))
                .collect();
            let later = self.keys[i + 1..]
                .iter()
                .take_while(|k| k.time == next.time);
            let next = later.last().unwrap_or(next);
            self.fill(&self.keys[i], next, &frames, &mut out);
        }
        out
    }

    /// Adds the frames that a straight step from `a` to `b` misses.
    fn fill(&self, a: &Key, b: &Key, frames: &[Key], out: &mut Vec<Key>) {
        let miss = |f: &Key| {
            let blended = blended(self, a, b, f.time);
            let turn = f
                .quat
                .zip(blended)
                .map_or(0.0, |(x, y)| angle(x, y) / ANGLE);
            apart(f, &plain(self, a, b, f.time)).max(turn)
        };
        if frames.iter().all(|f| miss(f) <= 1.0) {
            return;
        }
        let m = frames.len() / 2;
        self.fill(a, &frames[m], &frames[..m], out);
        out.push(frames[m].clone());
        self.fill(&frames[m], b, &frames[m + 1..], out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(time: f64, x: f64) -> Key {
        Key {
            time,
            quat: None,
            trans: Some([x, 0.0, 0.0]),
            scale: None,
        }
    }

    fn turn(time: f64, about_z: f64) -> Key {
        let (s, c) = (about_z / 2.0).sin_cos();
        Key {
            time,
            quat: Some([0.0, 0.0, s, c]),
            trans: None,
            scale: None,
        }
    }

    fn x(k: &Key) -> f64 {
        k.trans.unwrap()[0]
    }

    #[test]
    fn a_straight_track_keeps_its_keys() {
        let t = Track {
            keys: vec![key(0.0, 0.0), key(10.0, 1.0)],
            ..Track::default()
        };
        assert!((x(&t.at(2.5).unwrap()) - 0.25).abs() < 1e-6);
        assert_eq!(t.baked(), t.keys);
        assert_eq!(x(&t.at(10.0).unwrap()), 1.0);
    }

    #[test]
    fn a_held_value_stays_until_the_next_key() {
        let t = Track {
            keys: vec![key(0.0, 0.0), key(10.0, 1.0)],
            trans_mode: Mode::Hold,
            ..Track::default()
        };
        assert_eq!(x(&t.at(9.0).unwrap()), 0.0);
        assert_eq!(t.baked(), t.keys);
    }

    #[test]
    fn a_smooth_track_gets_the_frames_it_needs() {
        // flat tangents: slow, fast, slow
        for mode in [Mode::Bezier, Mode::Hermite] {
            let t = Track {
                keys: vec![key(0.0, 0.0), key(10.0, 1.0)],
                curves: vec![Curve::default(); 2],
                trans_mode: mode,
                ..Track::default()
            };
            assert!((x(&t.at(5.0).unwrap()) - 0.5).abs() < 1e-6);
            assert!((x(&t.at(2.0).unwrap()) - 0.104).abs() < 1e-6, "{mode:?}");
            let baked = t.baked();
            assert!(baked.len() > 6, "{mode:?}: {}", baked.len());
            assert!(baked.windows(2).all(|w| w[0].time < w[1].time));
        }
    }

    #[test]
    fn a_turn_goes_the_way_the_game_turns_it() {
        // the same end written both ways: the game goes a quarter one way or three the other
        let quarter = std::f64::consts::FRAC_PI_2;
        let mut t = Track {
            keys: vec![turn(0.0, 0.0), turn(10.0, quarter)],
            ..Track::default()
        };
        // Blender's own way would be off by a degree in between
        let short = t.baked().len();
        assert!((3..=6).contains(&short), "{short}");
        let q = t.at(5.0).unwrap().quat.unwrap();
        assert!(angle(q, turn(0.0, quarter / 2.0).quat.unwrap()) < 1e-6);
        t.keys[1].quat = t.keys[1].quat.map(|q| q.map(|v| -v));
        let q = t.at(5.0).unwrap().quat.unwrap();
        assert!(angle(q, turn(0.0, -1.5 * quarter).quat.unwrap()) < 1e-6);
        assert!(t.baked().len() > short);
        // a small turn is the same either way
        t.keys[1] = turn(10.0, 0.1);
        assert_eq!(t.baked().len(), 2);
    }

    #[test]
    fn two_keys_at_one_time_become_one() {
        let t = Track {
            keys: vec![key(0.0, 0.0), key(4.0, 1.0), key(4.0, 9.0), key(8.0, 9.0)],
            ..Track::default()
        };
        assert_eq!(x(&t.at(4.0).unwrap()), 9.0);
        let baked = t.baked();
        assert!(baked.windows(2).all(|w| w[0].time < w[1].time));
        for k in &baked {
            assert_eq!(x(k), x(&t.at(k.time).unwrap()), "at {}", k.time);
        }
        // the jump is after the frame before it
        assert_eq!(baked[baked.len() - 3].time, 3.0);
    }

    #[test]
    fn easing_leaves_the_keys_alone() {
        for (out, into) in [(0.0, 0.0), (0.002, 0.0), (0.5, 0.5)] {
            assert_eq!(ease(0.0, out, into), 0.0);
            assert_eq!(ease(1.0, out, into), 1.0);
        }
        assert_eq!(ease(0.3, 0.0, 0.0), 0.3);
    }
}
