//! Encoding sound to Nintendo DSP-ADPCM, the inverse of [`crate::dsp`].
//!
//! Fourteen samples make a frame of 8 bytes: a predictor (one of 8 coefficient
//! pairs of the sound's own), a scale, and 14 four-bit steps. The encoder picks
//! the 8 pairs for the sound ([`coefficients`]), then for each frame the pair and
//! scale that come out closest, running the decoder's own arithmetic as it goes.

const FRAME: usize = 14;
const PAIRS: usize = 8;
const MAX_SCALE: u32 = 12;

/// An encoded sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Encoded {
    pub coefs: [i16; 16],
    /// 8-byte frames.
    pub frames: Vec<u8>,
    /// What the frames decode to, one value per input sample.
    pub decoded: Vec<i16>,
}

/// What a frame's prediction error depends on, for x(t) ≈ a·x(t-1) + b·x(t-2).
#[derive(Clone, Copy, Default)]
struct Stats {
    r00: f64,
    r01: f64,
    r02: f64,
    r11: f64,
    r12: f64,
    r22: f64,
}

impl Stats {
    fn add(&mut self, o: &Stats) {
        self.r00 += o.r00;
        self.r01 += o.r01;
        self.r02 += o.r02;
        self.r11 += o.r11;
        self.r12 += o.r12;
        self.r22 += o.r22;
    }

    fn error(&self, (a, b): (f64, f64)) -> f64 {
        self.r00 - 2.0 * (a * self.r01 + b * self.r02)
            + a * a * self.r11
            + 2.0 * a * b * self.r12
            + b * b * self.r22
    }

    /// The pair with the least error over these frames.
    fn best(&self) -> (f64, f64) {
        // a little added to the diagonal keeps silence and pure tones solvable
        let ridge = (self.r11 + self.r22) * 1e-6 + 1e-9;
        let (r11, r22) = (self.r11 + ridge, self.r22 + ridge);
        let det = r11 * r22 - self.r12 * self.r12;
        if det <= 0.0 {
            return (0.0, 0.0);
        }
        let a = (self.r01 * r22 - self.r02 * self.r12) / det;
        let b = (self.r02 * r11 - self.r01 * self.r12) / det;
        (a.clamp(-15.9, 15.9), b.clamp(-15.9, 15.9))
    }
}

/// The 8 coefficient pairs (in 1/2048ths) that predict the sound best: the frames
/// are sorted into 8 groups, each with the pair that suits its frames.
fn coefficients(pcm: &[i16]) -> [i16; 16] {
    let at = |i: usize, back: usize| i.checked_sub(back).map_or(0.0, |j| f64::from(pcm[j]));
    let frames: Vec<Stats> = (0..pcm.len())
        .step_by(FRAME)
        .map(|start| {
            let mut s = Stats::default();
            for i in start..(start + FRAME).min(pcm.len()) {
                let (x, p, q) = (at(i, 0), at(i, 1), at(i, 2));
                s.r00 += x * x;
                s.r01 += x * p;
                s.r02 += x * q;
                s.r11 += p * p;
                s.r12 += p * q;
                s.r22 += q * q;
            }
            // so that loud frames don't decide everything
            let w = 1.0 / (s.r00 + 1000.0).sqrt();
            Stats {
                r00: s.r00 * w,
                r01: s.r01 * w,
                r02: s.r02 * w,
                r11: s.r11 * w,
                r12: s.r12 * w,
                r22: s.r22 * w,
            }
        })
        .collect();
    let mut all = Stats::default();
    frames.iter().for_each(|f| all.add(f));
    let mut pairs = vec![all.best()];
    while pairs.len() < PAIRS {
        // split every group in two and let the frames sort themselves again
        pairs = pairs
            .iter()
            .flat_map(|&(a, b)| [(a * 0.98 - 0.01, b * 0.98), (a * 1.02 + 0.01, b * 1.02)])
            .collect();
        for _ in 0..10 {
            let mut groups = vec![(Stats::default(), 0usize); pairs.len()];
            for f in &frames {
                let mut best = (f64::INFINITY, 0);
                for (i, &p) in pairs.iter().enumerate() {
                    let e = f.error(p);
                    if e < best.0 {
                        best = (e, i);
                    }
                }
                groups[best.1].0.add(f);
                groups[best.1].1 += 1;
            }
            for (p, (s, n)) in pairs.iter_mut().zip(&groups) {
                if *n > 0 {
                    *p = s.best();
                }
            }
        }
    }
    let mut out = [0i16; 16];
    for (i, (a, b)) in pairs.into_iter().enumerate() {
        let fixed = |v: f64| (v * 2048.0).round().clamp(-32768.0, 32767.0) as i16;
        out[i * 2] = fixed(a);
        out[i * 2 + 1] = fixed(b);
    }
    out
}

/// One frame tried with one pair and scale.
struct Try {
    error: i64,
    head: u8,
    steps: [i64; FRAME],
    out: [i64; FRAME],
}

/// Runs the decoder's arithmetic with the closest step at every sample.
fn try_frame(x: &[i16], (c1, c2): (i64, i64), pair: usize, scale: u32, h: (i64, i64)) -> Try {
    let mut t = Try {
        error: 0,
        head: (pair as u8) << 4 | scale as u8,
        steps: [0; FRAME],
        out: [0; FRAME],
    };
    let (mut h1, mut h2) = h;
    let unit = 2048i64 << scale;
    for i in 0..FRAME {
        let predicted = c1 * h1 + c2 * h2;
        let step = match x.get(i) {
            Some(&v) => (i64::from(v) * 2048 - predicted + unit / 2)
                .div_euclid(unit)
                .clamp(-8, 7),
            None => 0,
        };
        let s = ((step * unit + predicted + 1024) >> 11).clamp(-32768, 32767);
        if let Some(&v) = x.get(i) {
            let d = i64::from(v) - s;
            t.error += d * d;
        }
        t.steps[i] = step;
        t.out[i] = s;
        h2 = h1;
        h1 = s;
    }
    t
}

/// Encodes a mono sound.
pub fn encode(pcm: &[i16]) -> Encoded {
    let coefs = coefficients(pcm);
    let mut frames = Vec::with_capacity(pcm.len().div_ceil(FRAME) * 8);
    let mut decoded = Vec::with_capacity(pcm.len());
    let (mut h1, mut h2) = (0i64, 0i64);
    for x in pcm.chunks(FRAME) {
        let mut best: Option<Try> = None;
        for pair in 0..PAIRS {
            let c = (i64::from(coefs[pair * 2]), i64::from(coefs[pair * 2 + 1]));
            // the scale the largest miss of the prediction asks for, and those beside it
            let (mut p1, mut p2) = (h1, h2);
            let mut miss = 0i64;
            for &v in x {
                let v = i64::from(v);
                miss = miss.max((v - ((c.0 * p1 + c.1 * p2) >> 11)).abs());
                p2 = p1;
                p1 = v;
            }
            let mut scale = 0;
            while scale < MAX_SCALE && (7i64 << scale) < miss {
                scale += 1;
            }
            for s in scale.saturating_sub(1)..=(scale + 1).min(MAX_SCALE) {
                let t = try_frame(x, c, pair, s, (h1, h2));
                if best.as_ref().is_none_or(|b| t.error < b.error) {
                    best = Some(t);
                }
            }
        }
        let Some(t) = best else { continue };
        frames.push(t.head);
        for two in t.steps.chunks(2) {
            frames.push(((two[0] & 0xF) << 4 | (two[1] & 0xF)) as u8);
        }
        decoded.extend(t.out.iter().take(x.len()).map(|&v| v as i16));
        h1 = t.out[FRAME - 1];
        h2 = t.out[FRAME - 2];
    }
    Encoded {
        coefs,
        frames,
        decoded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp;

    fn decode(e: &Encoded, n: usize) -> Vec<i16> {
        let hdr = dsp::DspHeader {
            sample_count: n as u32,
            nibble_count: 0,
            sample_rate: 32000,
            loop_flag: 0,
            format: 0,
            loop_start: 0,
            loop_end: 0,
            coefs: e.coefs,
            pred_scale: 0,
            hist1: 0,
            hist2: 0,
        };
        dsp::decode(&hdr, &e.frames, None)
            .unwrap()
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect()
    }

    /// Signal over noise, in dB.
    fn snr(x: &[i16], y: &[i16]) -> f64 {
        let sq = |v: f64| v * v;
        let signal: f64 = x.iter().map(|&a| sq(f64::from(a))).sum();
        let noise: f64 = x
            .iter()
            .zip(y)
            .map(|(&a, &b)| sq(f64::from(a) - f64::from(b)))
            .sum();
        10.0 * (signal / noise.max(1.0)).log10()
    }

    #[test]
    fn decodes_to_what_the_encoder_said() {
        let pcm: Vec<i16> = (0..5003)
            .map(|i| {
                let t = f64::from(i) / 32000.0;
                let f = 300.0 + 2000.0 * t;
                ((t * f * std::f64::consts::TAU).sin() * 9000.0
                    + (t * 3100.0 * std::f64::consts::TAU).sin() * 3000.0) as i16
            })
            .collect();
        let e = encode(&pcm);
        assert_eq!(e.frames.len(), pcm.len().div_ceil(14) * 8);
        let back = decode(&e, pcm.len());
        assert_eq!(back, e.decoded);
        assert!(snr(&pcm, &back) > 35.0, "{}", snr(&pcm, &back));
    }

    #[test]
    fn silence_noise_and_full_scale_encode() {
        assert_eq!(encode(&[]).frames.len(), 0);
        let e = encode(&[0; 30]);
        assert!(decode(&e, 30).iter().all(|&v| v == 0));
        // the loudest square wave and noise neither wrap around nor go astray
        let mut seed = 1u32;
        let square: Vec<i16> = (0..2000)
            .map(|i| if i / 40 % 2 == 0 { 32767 } else { -32768 })
            .collect();
        let noise: Vec<i16> = (0..2000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16) as i16
            })
            .collect();
        for (pcm, least) in [(square, 15.0), (noise, 10.0)] {
            let e = encode(&pcm);
            let back = decode(&e, pcm.len());
            assert_eq!(back, e.decoded);
            assert!(snr(&pcm, &back) > least, "{}", snr(&pcm, &back));
        }
    }
}
