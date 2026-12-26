//! A simulated call for the echo canceller: synthetic voices, a room, two
//! device clocks, buffered delivery, and the session's own call pattern
//! (tap from the speaker callback, `process` on each mic buffer).
//!
//! Everything is seeded, so every run gives the same numbers.

#![allow(dead_code)]

use likh_echo::echo::{self, EchoStats, LATENCY};
use std::f64::consts::PI;

pub const RATE: usize = 48_000;

/// xorshift64*: deterministic noise.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.uniform()
    }

    pub fn gaussian(&mut self) -> f64 {
        let u = self.uniform().max(1e-12);
        let v = self.uniform();
        (-2.0 * u.ln()).sqrt() * (2.0 * PI * v).cos()
    }
}

/// RBJ biquad.
#[derive(Clone, Copy)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn from(b: [f64; 3], a: [f64; 3]) -> Biquad {
        Biquad { b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]], a: [a[1] / a[0], a[2] / a[0]], x: [0.0; 2], y: [0.0; 2] }
    }

    pub fn lowpass(rate: f64, hz: f64, q: f64) -> Biquad {
        let w = 2.0 * PI * hz / rate;
        let alpha = w.sin() / (2.0 * q);
        let c = w.cos();
        Biquad::from([(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha])
    }

    pub fn highpass(rate: f64, hz: f64, q: f64) -> Biquad {
        let w = 2.0 * PI * hz / rate;
        let alpha = w.sin() / (2.0 * q);
        let c = w.cos();
        Biquad::from([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha])
    }

    /// Constant 0 dB peak gain band-pass.
    pub fn bandpass(rate: f64, hz: f64, q: f64) -> Biquad {
        let w = 2.0 * PI * hz / rate;
        let alpha = w.sin() / (2.0 * q);
        let c = w.cos();
        Biquad::from([alpha, 0.0, -alpha], [1.0 + alpha, -2.0 * c, 1.0 - alpha])
    }

    pub fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// A talker: pitch, vocal-tract size (formant scale) and pace.
#[derive(Clone, Copy, Debug)]
pub struct Voice {
    pub name: &'static str,
    pub f0: f64,
    pub formants: f64,
    pub syllables_per_second: f64,
}

pub const LOW: Voice = Voice { name: "low", f0: 105.0, formants: 1.0, syllables_per_second: 4.2 };
pub const HIGH: Voice = Voice { name: "high", f0: 210.0, formants: 1.17, syllables_per_second: 5.0 };
pub const CHILD: Voice = Voice { name: "child", f0: 290.0, formants: 1.32, syllables_per_second: 3.8 };

/// Vowel targets (F1, F2, F3) for an adult low voice.
const VOWELS: [[f64; 3]; 6] = [
    [730.0, 1090.0, 2440.0],
    [270.0, 2290.0, 3010.0],
    [300.0, 870.0, 2240.0],
    [530.0, 1840.0, 2480.0],
    [570.0, 840.0, 2410.0],
    [660.0, 1720.0, 2410.0],
];

/// Band-limited (80 Hz – 7 kHz) synthetic speech: a glottal pulse train with
/// pitch contour and jitter through three moving formants, fricatives, phrase
/// pauses. Normalised so the talking parts sit at `dbfs` RMS.
pub fn speech(voice: Voice, seconds: f64, rate: usize, dbfs: f64, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let total = (seconds * rate as f64) as usize;
    let fs = rate as f64;
    let mut out = vec![0.0f64; total];
    let mut voiced_mask = vec![false; total];
    let mut position = 0usize;
    let mut phase = 0.0f64;
    let mut tilt = 0.0f64;
    let mut formant = [VOWELS[0][0], VOWELS[0][1], VOWELS[0][2]];
    let mut resonators = [[0.0f64; 2]; 3];
    let mut fricative_filter = Biquad::bandpass(fs, 4_500.0 * voice.formants.min(1.3), 1.2);
    while position < total {
        let syllables = 3 + (rng.uniform() * 5.0) as usize;
        let phrase_length = syllables as f64 / voice.syllables_per_second;
        let mut phrase_time = 0.0;
        for _ in 0..syllables {
            // Optional fricative onset.
            if rng.uniform() < 0.4 {
                let length = (rng.range(0.05, 0.11) * fs) as usize;
                let gain = rng.range(0.08, 0.2);
                for i in 0..length {
                    if position >= total {
                        break;
                    }
                    let envelope = (PI * i as f64 / length as f64).sin();
                    out[position] = gain * envelope * fricative_filter.run(rng.gaussian());
                    voiced_mask[position] = true;
                    position += 1;
                }
            }
            let target = VOWELS[(rng.uniform() * VOWELS.len() as f64) as usize % VOWELS.len()];
            let length = (rng.range(0.7, 1.3) / voice.syllables_per_second * fs) as usize;
            let gain = 10f64.powf(rng.range(-4.0, 4.0) / 20.0);
            for i in 0..length {
                if position >= total {
                    break;
                }
                let t = i as f64 / fs;
                let envelope = (t / 0.02).min(1.0) * ((length - i) as f64 / fs / 0.04).min(1.0);
                // Pitch: phrase declination, a lilt, and jitter.
                let progress = (phrase_time + t) / phrase_length;
                let f0 = voice.f0
                    * (1.12 - 0.22 * progress)
                    * (1.0 + 0.05 * (2.0 * PI * 1.3 * (phrase_time + t)).sin())
                    * (1.0 + 0.01 * rng.gaussian());
                phase += f0 / fs;
                let pulse = if phase >= 1.0 {
                    phase -= 1.0;
                    1.0
                } else {
                    0.0
                };
                tilt = pulse + 0.97 * tilt;
                let mut sample = tilt + 0.02 * rng.gaussian();
                // Glide formants towards the target.
                for (f, &goal) in formant.iter_mut().zip(target.iter()) {
                    *f += (goal * voice.formants - *f) * 0.0015;
                }
                for (j, state) in resonators.iter_mut().enumerate() {
                    let bandwidth = [90.0, 110.0, 160.0][j] * voice.formants;
                    let r = (-PI * bandwidth / fs).exp();
                    let a1 = 2.0 * r * (2.0 * PI * formant[j] / fs).cos();
                    let a2 = -r * r;
                    let y = (1.0 - r) * sample + a1 * state[0] + a2 * state[1];
                    state[1] = state[0];
                    state[0] = y;
                    sample = y;
                }
                out[position] = gain * envelope * sample;
                voiced_mask[position] = true;
                position += 1;
            }
            phrase_time += length as f64 / fs;
        }
        // Pause between phrases.
        position += (rng.range(0.25, 0.7) * fs) as usize;
    }
    let mut high = Biquad::highpass(fs, 80.0, 0.707);
    let mut high2 = Biquad::highpass(fs, 80.0, 0.707);
    let mut low = Biquad::lowpass(fs, 7_000.0, 0.707);
    let mut low2 = Biquad::lowpass(fs, 7_000.0, 0.707);
    for sample in out.iter_mut() {
        *sample = low2.run(low.run(high2.run(high.run(*sample))));
    }
    let active: Vec<f64> = out.iter().zip(&voiced_mask).filter(|(_, v)| **v).map(|(s, _)| *s).collect();
    let rms = (active.iter().map(|s| s * s).sum::<f64>() / active.len().max(1) as f64).sqrt();
    let gain = 10f64.powf(dbfs / 20.0) / rms.max(1e-12);
    out.iter().map(|s| (s * gain) as f32).collect()
}

/// Pinkish noise (Paul Kellet's filter) at `dbfs` RMS.
pub fn noise(samples: usize, dbfs: f64, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut b = [0.0f64; 3];
    let raw: Vec<f64> = (0..samples)
        .map(|_| {
            let white = rng.gaussian();
            b[0] = 0.99765 * b[0] + white * 0.0990460;
            b[1] = 0.96300 * b[1] + white * 0.2965164;
            b[2] = 0.57000 * b[2] + white * 1.0526913;
            b[0] + b[1] + b[2] + white * 0.1848
        })
        .collect();
    let rms = (raw.iter().map(|s| s * s).sum::<f64>() / samples.max(1) as f64).sqrt();
    let gain = 10f64.powf(dbfs / 20.0) / rms.max(1e-12);
    raw.iter().map(|s| (s * gain) as f32).collect()
}

/// Something in the room that isn't the call: a chord of held tones with
/// on/off steps (music from another device, a notification), at `dbfs`.
pub fn room_sound(samples: usize, dbfs: f64) -> Vec<f32> {
    let fs = RATE as f64;
    let raw: Vec<f64> = (0..samples)
        .map(|i| {
            let t = i as f64 / fs;
            let gate = if (t * 1.5).fract() < 0.6 { 1.0 } else { 0.0 };
            gate * ((2.0 * PI * 330.0 * t).sin()
                + 0.6 * (2.0 * PI * 415.3 * t).sin()
                + 0.4 * (2.0 * PI * 1244.5 * t).sin())
        })
        .collect();
    let rms = (raw.iter().map(|s| s * s).sum::<f64>() / samples.max(1) as f64).sqrt();
    let gain = 10f64.powf(dbfs / 20.0) / rms.max(1e-12);
    raw.iter().map(|s| (s * gain) as f32).collect()
}

/// A small room heard from a laptop: direct path, early reflections, and an
/// exponential tail reaching -60 dB at `rt60` seconds. Unit direct path.
pub fn room(rate: usize, rt60: f64, seconds: f64, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let length = (seconds * rate as f64) as usize;
    let mut h = vec![0.0f64; length];
    h[0] = 1.0;
    for _ in 0..8 {
        let at = (rng.range(0.0015, 0.025) * rate as f64) as usize;
        if at < length {
            h[at] += rng.range(0.15, 0.5) * if rng.uniform() < 0.5 { -1.0 } else { 1.0 };
        }
    }
    let start = (0.004 * rate as f64) as usize;
    for (i, tap) in h.iter_mut().enumerate().skip(start) {
        let t = i as f64 / rate as f64;
        *tap += 0.12 * rng.gaussian() * (-6.91 * t / rt60).exp();
    }
    h.iter().map(|&v| v as f32).collect()
}

/// Scales an impulse response to `db` of total energy (0 dB: unit energy).
pub fn scaled(h: Vec<f32>, db: f64) -> Vec<f32> {
    let energy: f64 = h.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    let gain = (10f64.powf(db / 10.0) / energy.max(1e-12)).sqrt() as f32;
    h.into_iter().map(|v| v * gain).collect()
}

/// Linear convolution by overlap-add FFT (f64).
pub fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let size = (4 * h.len()).next_power_of_two().max(4096);
    let step = size - h.len() + 1;
    let mut hf: Vec<(f64, f64)> = (0..size).map(|i| (h.get(i).copied().unwrap_or(0.0) as f64, 0.0)).collect();
    fft(&mut hf, false);
    let mut out = vec![0.0f64; x.len() + h.len()];
    let mut buffer = vec![(0.0, 0.0); size];
    let mut start = 0;
    while start < x.len() {
        let end = (start + step).min(x.len());
        for (i, slot) in buffer.iter_mut().enumerate() {
            *slot = if start + i < end { (x[start + i] as f64, 0.0) } else { (0.0, 0.0) };
        }
        fft(&mut buffer, false);
        for (a, b) in buffer.iter_mut().zip(&hf) {
            *a = (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
        }
        fft(&mut buffer, true);
        for (i, value) in buffer.iter().enumerate() {
            if start + i < out.len() {
                out[start + i] += value.0 / size as f64;
            }
        }
        start = end;
    }
    out.truncate(x.len());
    out.iter().map(|&v| v as f32).collect()
}

fn fft(data: &mut [(f64, f64)], inverse: bool) {
    let n = data.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            data.swap(i, j);
        }
    }
    let mut length = 2;
    while length <= n {
        let angle = if inverse { 2.0 } else { -2.0 } * PI / length as f64;
        for start in (0..n).step_by(length) {
            for j in 0..length / 2 {
                let (s, c) = (angle * j as f64).sin_cos();
                let a = data[start + j];
                let b = data[start + j + length / 2];
                let t = (b.0 * c - b.1 * s, b.0 * s + b.1 * c);
                data[start + j] = (a.0 + t.0, a.1 + t.1);
                data[start + j + length / 2] = (a.0 - t.0, a.1 - t.1);
            }
        }
        length *= 2;
    }
}

/// Fades a signal in and out over `spans` (seconds), 20 ms ramps; silence elsewhere.
pub fn gate(signal: &[f32], spans: &[(f64, f64)]) -> Vec<f32> {
    gate_at(signal, RATE, spans)
}

/// `gate` for a signal at another rate.
pub fn gate_at(signal: &[f32], rate: usize, spans: &[(f64, f64)]) -> Vec<f32> {
    let fs = rate as f64;
    signal
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let t = i as f64 / fs;
            let mut g = 0.0f64;
            for &(a, b) in spans {
                if t >= a && t < b {
                    g = g.max(((t - a) / 0.02).min(1.0).min((b - t) / 0.02));
                }
            }
            s * g as f32
        })
        .collect()
}

/// One simulated call. Times in seconds.
pub struct Call {
    /// What the speaker plays, at `output_rate`.
    pub far: Vec<f32>,
    pub output_rate: usize,
    /// What the tap sees; `None` means the same as `far` (the normal case).
    pub tapped: Option<Vec<f32>>,
    /// Speaker-to-mic impulse response at `output_rate`; empty means no echo
    /// reaches the mic (headphones).
    pub room: Vec<f32>,
    /// Hardware volume over mic time: (from second, gain).
    pub echo_gain: Vec<(f64, f64)>,
    /// Mild loudspeaker distortion (tanh drive), 0 for none.
    pub distortion: f64,
    /// User and anything else in the room, at 48 kHz mic time.
    pub near: Vec<f32>,
    pub noise: Vec<f32>,
    /// Speaker device: callback size, and the time from callback to sound.
    pub output_buffer: usize,
    pub output_latency: f64,
    /// Mic device: buffer size and capture-to-delivery time, plus up to
    /// `jitter` of extra random delivery delay.
    pub input_buffer: usize,
    pub input_latency: f64,
    pub jitter: f64,
    /// Mic clock error, parts per million (positive runs fast).
    pub drift_ppm: f64,
    /// Mic starts this long after the speaker callback starts.
    pub mic_start: f64,
    /// The session thread stalls from this second for this long: mic buffers
    /// wait, the speaker keeps playing (and tapping).
    pub stall: Option<(f64, f64)>,
    pub seed: u64,
}

/// What came out, all at 48 kHz mic time and aligned so index i of `out`
/// is the cleaned version of index i of `mic`.
pub struct Outcome {
    pub mic: Vec<f32>,
    pub echo: Vec<f32>,
    pub near: Vec<f32>,
    pub out: Vec<f32>,
    pub stats: EchoStats,
    /// Stats sampled once a second.
    pub timeline: Vec<EchoStats>,
    /// Slowest single `process` call, seconds, and the number of calls.
    pub slowest_call: f64,
    pub calls: usize,
}

impl Call {
    pub fn standard(far: Vec<f32>, near: Vec<f32>, seed: u64) -> Call {
        let samples = near.len();
        Call {
            far,
            output_rate: RATE,
            tapped: None,
            room: scaled(room(RATE, 0.25, 0.15, seed ^ 0x51), -6.0),
            echo_gain: vec![(0.0, 1.0)],
            distortion: 0.0,
            near,
            noise: noise(samples, -65.0, seed ^ 0x77),
            output_buffer: 480,
            output_latency: 0.020,
            input_buffer: 480,
            input_latency: 0.012,
            jitter: 0.004,
            drift_ppm: 0.0,
            mic_start: 0.03,
            stall: None,
            seed,
        }
    }

    /// The echo as the mic hears it, at mic sample times.
    fn echo_at_mic(&self, samples: usize) -> Vec<f32> {
        if self.room.is_empty() {
            return vec![0.0; samples];
        }
        let mut played = self.far.clone();
        if self.distortion > 0.0 {
            let d = self.distortion;
            played.iter_mut().for_each(|s| *s = ((*s as f64 * d).tanh() / d) as f32);
        }
        let heard = convolve(&played, &self.room);
        let out_rate = self.output_rate as f64;
        let mic_rate = RATE as f64 * (1.0 + self.drift_ppm * 1e-6);
        (0..samples)
            .map(|j| {
                let captured = self.mic_start + j as f64 / mic_rate;
                // Sample i of `far` is tapped at i / rate and sounds output_latency later.
                let position = (captured - self.output_latency) * out_rate;
                if position < 0.0 {
                    return 0.0;
                }
                let index = position as usize;
                let fraction = (position - index as f64) as f32;
                let a = heard.get(index).copied().unwrap_or(0.0);
                let b = heard.get(index + 1).copied().unwrap_or(0.0);
                let gain = self.echo_gain.iter().rev().find(|(t, _)| captured >= *t).map_or(1.0, |(_, g)| *g) as f32;
                (a + (b - a) * fraction) * gain
            })
            .collect()
    }

    pub fn run(&self) -> Outcome {
        let samples = self.near.len();
        let echo = self.echo_at_mic(samples);
        let mic: Vec<f32> =
            (0..samples).map(|j| echo[j] + self.near[j] + self.noise.get(j).copied().unwrap_or(0.0)).collect();
        let tapped = self.tapped.as_ref().unwrap_or(&self.far);
        let (mut tap, mut canceller) = echo::pair(self.output_rate as u32);
        let mut rng = Rng::new(self.seed ^ 0xD1);
        let mic_rate = RATE as f64 * (1.0 + self.drift_ppm * 1e-6);
        let mut out = Vec::with_capacity(samples + LATENCY);
        let mut chunk = vec![0.0f32; 0];
        let mut next_output = 0.0f64;
        let mut tapped_so_far = 0usize;
        let mut delivered = 0usize;
        let mut timeline = Vec::new();
        let mut slowest = 0.0f64;
        let mut calls = 0;
        let mut last_delivery = 0.0f64;
        while delivered < samples {
            let end = (delivered + self.input_buffer).min(samples);
            let captured = self.mic_start + (end as f64) / mic_rate;
            let mut due = (captured + self.input_latency + rng.uniform() * self.jitter).max(last_delivery);
            if let Some((at, length)) = self.stall
                && due >= at
                && due < at + length
            {
                due = at + length;
            }
            last_delivery = due;
            // Speaker callbacks that ran before this mic buffer arrived.
            while next_output <= due {
                let from = tapped_so_far;
                let to = from + self.output_buffer;
                for i in from..to {
                    tap.push_sample(tapped.get(i).copied().unwrap_or(0.0));
                }
                tapped_so_far = to;
                next_output += self.output_buffer as f64 / self.output_rate as f64;
            }
            chunk.clear();
            chunk.extend_from_slice(&mic[delivered..end]);
            let started = std::time::Instant::now();
            canceller.process(&mut chunk);
            slowest = slowest.max(started.elapsed().as_secs_f64());
            calls += 1;
            out.extend_from_slice(&chunk);
            let second_before = delivered / RATE;
            delivered = end;
            if delivered / RATE != second_before {
                timeline.push(canceller.stats());
            }
        }
        // Undo the canceller's fixed latency so out[i] lines up with mic[i].
        let out: Vec<f32> = out.into_iter().skip(LATENCY).chain(std::iter::repeat_n(0.0, LATENCY)).collect();
        Outcome {
            mic,
            echo,
            near: self.near.iter().zip(&self.noise).map(|(a, b)| a + b).collect(),
            out,
            stats: canceller.stats(),
            timeline,
            slowest_call: slowest,
            calls,
        }
    }
}

pub fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&s| f64::from(s) * f64::from(s)).sum()
}

pub fn db(ratio: f64) -> f64 {
    10.0 * ratio.max(1e-30).log10()
}

pub fn span(x: &[f32], from: f64, to: f64) -> &[f32] {
    let a = ((from * RATE as f64) as usize).min(x.len());
    let b = ((to * RATE as f64) as usize).min(x.len());
    &x[a..b]
}

impl Outcome {
    /// The second the canceller first reported a lock.
    pub fn locked_at(&self) -> Option<usize> {
        self.timeline.iter().position(|s| s.locked).map(|i| i + 1)
    }

    /// Echo return loss enhancement over a far-end-only span: mic over
    /// output, counting only 20 ms frames where the echo is above -50 dBFS.
    pub fn erle(&self, from: f64, to: f64) -> f64 {
        let floor = 960.0 * 10f64.powf(-50.0 / 10.0);
        let mut mic = 0.0;
        let mut out = 0.0;
        for ((echo, m), o) in span(&self.echo, from, to)
            .chunks(960)
            .zip(span(&self.mic, from, to).chunks(960))
            .zip(span(&self.out, from, to).chunks(960))
        {
            if energy(echo) > floor {
                mic += energy(m);
                out += energy(o);
            }
        }
        db(mic / out)
    }

    /// How much of the user's speech is kept: the least-squares gain of the
    /// output onto the near-end signal, in dB (0 = untouched).
    pub fn near_kept(&self, from: f64, to: f64) -> f64 {
        let near = span(&self.near, from, to);
        let out = span(&self.out, from, to);
        let cross: f64 = near.iter().zip(out).map(|(&a, &b)| f64::from(a) * f64::from(b)).sum();
        20.0 * (cross / energy(near)).max(1e-9).log10()
    }

    /// Everything in the output that isn't the near end, relative to the near end.
    pub fn residual(&self, from: f64, to: f64) -> f64 {
        let near = span(&self.near, from, to);
        let out = span(&self.out, from, to);
        let error: f64 = near.iter().zip(out).map(|(&a, &b)| (f64::from(b) - f64::from(a)).powi(2)).sum();
        db(error / energy(near))
    }

    /// Echo still in the output relative to the echo in the mic, in dB:
    /// everything that isn't the near end, over the echo (works with noise
    /// and room sound, unlike ERLE).
    pub fn echo_left(&self, from: f64, to: f64) -> f64 {
        let near = span(&self.near, from, to);
        let out = span(&self.out, from, to);
        let error: f64 = near.iter().zip(out).map(|(&a, &b)| (f64::from(b) - f64::from(a)).powi(2)).sum();
        db(error / energy(span(&self.echo, from, to)))
    }

    /// The echo-to-near ratio in the mic itself over a span.
    pub fn echo_to_near(&self, from: f64, to: f64) -> f64 {
        db(energy(span(&self.echo, from, to)) / energy(span(&self.near, from, to)))
    }

    /// Fraction of 20 ms frames the session's own loudness check
    /// (`audio::audible`: any sample over 450 of 32767) would call voice.
    pub fn audible_frames(signal: &[f32], from: f64, to: f64) -> f64 {
        let frames: Vec<bool> = span(signal, from, to)
            .chunks(960)
            .map(|frame| frame.iter().any(|&s| (s.clamp(-1.0, 1.0) * 32767.0).abs() > 450.0))
            .collect();
        frames.iter().filter(|&&a| a).count() as f64 / frames.len().max(1) as f64
    }
}
