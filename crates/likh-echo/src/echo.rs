//! Speaker echo control for Live. Takes the assistant's own voice back out of
//! the mic, so a call through speakers stays two-way: the user can talk over
//! the reply (barge-in) and the reply never interrupts itself.
//!
//! [`pair`] makes two halves:
//! - [`RenderTap`] goes into the speaker's callback and records every sample
//!   the device is handed (silence included). Lock-free, never allocates.
//! - [`EchoCanceller`] stays on the session thread and cleans 48 kHz mono mic
//!   audio in place. Nothing runs in the mic's callback.
//!
//! How it works:
//! 1. The reference is tapped where it is really played, so queue depth,
//!    underruns and interrupts never break its timeline. Mic and reference are
//!    each counted in samples from their start.
//! 2. A GCC-PHAT delay estimate on 8 kHz copies finds which reference sample
//!    each mic sample hears (up to [`MAX_DELAY_MS`]); it locks once three
//!    estimates in a row agree. A line fitted through the estimates gives the
//!    clock drift between the two devices, and the reference is read that much
//!    faster or slower (cubic interpolation) so the echo holds still in the
//!    filter. What drift is left, the filter's own taps show; past 1 ms the
//!    filter is shifted, not reset.
//! 3. A partitioned-block frequency-domain adaptive filter (MDF, as in Speex)
//!    removes the linear echo. Its learning rate comes from a running estimate
//!    of the residual echo (Valin 2007), so it slows down by itself while the
//!    user talks; a foreground/background filter pair backs out any divergence.
//!    A sudden speaker volume change is followed by scaling the filter, and
//!    blocks whose reference was lost to a stall teach it nothing.
//! 4. A mild spectral post-filter takes down what the filter misses (room tail,
//!    misadjustment), floored at [`POST_FILTER_FLOOR_DB`].
//!
//! Sound that isn't in the reference (the user, a door, music in the room)
//! passes through. Until the speaker is found in the mic, and again if what
//! it locked on never behaves like an echo, the mic passes through untouched,
//! only delayed by [`LATENCY`]. Never a half-duplex gate.

use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

/// The rate the canceller runs at: the session's mic rate.
pub const RATE: u32 = 48_000;
/// Samples the cleaned mic lags its input: one block to fill and one for the
/// post-filter's overlap (10.6 ms at 48 kHz).
pub const LATENCY: usize = 2 * BLOCK - 1;
/// The longest speaker-to-mic delay searched, tap to cleaned mic.
pub const MAX_DELAY_MS: u32 = 500;
/// The post-filter never turns a frequency down by more than this.
pub const POST_FILTER_FLOOR_DB: f32 = -20.0;

/// Adaptive-filter block: 5.3 ms.
const BLOCK: usize = 256;
const WINDOW: usize = 2 * BLOCK;
const BINS: usize = BLOCK + 1;
/// Filter length in blocks: 22 × 5.3 ms = 117 ms, 107 ms of it after the
/// direct path.
const PARTITIONS: usize = 22;
const TAPS: usize = BLOCK * PARTITIONS;
/// Taps kept ahead of the estimated direct path (10 ms), so estimate error
/// and drift stay inside the filter.
const LEAD_TAPS: i64 = 480;
/// The filter's echo moving this far (1 ms) from where it settled moves the
/// filter back: how clock drift is followed.
const SHIFT_TOLERANCE: f32 = 48.0;
/// Taps compared to see the echo slide: the direct path and early reflections.
const CENTRE_TAPS: usize = 2048;
/// Blocks between drift checks (0.5 s).
const CENTRE_EVERY: usize = 94;
/// A filter that hasn't converged after this many blocks (3 s) of the
/// speaker playing, taking out under 6 dB, lets go (or re-locks).
const FAILING_BLOCKS: u32 = 560;
/// The filter counts as converged (drift can be read off it) above this.
const CONVERGED_DB: f32 = 8.0;
/// Largest slide looked for between two drift checks (0.5 s apart).
const SLIDE_RANGE: usize = 24;
/// Volume following: smoothing per block (about 0.1 s), how clearly the mic
/// must be the filter's echo, and the smallest gain change acted on (2.5 dB).
const VOLUME_SMOOTHING: f64 = 0.05;
const VOLUME_CORRELATION: f64 = 0.75;
/// ... for this many blocks in a row (53 ms): a real volume change stays,
/// a chance match during double-talk doesn't.
const VOLUME_VOTES: u32 = 10;
const VOLUME_STEP: f64 = 1.33;
/// Drift fit over delay estimates (about 15 a second while the speaker
/// plays): weight kept per estimate (about 13 s of speech), how far (3 ms)
/// one may sit off the line before it's set aside, and how many, spread over
/// how long (variance of 4 s²: about 7 s), before the slope is used.
const DRIFT_MEMORY: f64 = 0.995;
const DRIFT_OUTLIER: f64 = 144.0;
const DRIFT_POINTS: u32 = 40;
const DRIFT_SPREAD: f64 = 4.0;
/// 1000 ppm: far beyond any real pair of audio clocks.
const MAX_DRIFT: f64 = 0.001;
/// The math runs at 16-bit scale, which the Speex constants below expect.
const SCALE: f32 = 32_768.0;
const PREEMPHASIS: f32 = 0.9;
/// Reference kept at 48 kHz: 1.37 s, covering the longest delay plus the filter.
const REFERENCE_HISTORY: usize = 1 << 16;
/// Reference samples read from the tap per pass.
const TAP_CHUNK: usize = 1024;
const OUT_FIFO: usize = 1024;

// Speex MDF constants (float build).
const MIN_LEAK: f32 = 0.005;
/// Learning-rate mix between the per-bin leak estimate and the block's
/// residual-to-error ratio. Speex uses 0.7; 0.4 converged about twice as
/// fast on the simulated calls for a few dB less final echo reduction.
const RER_WEIGHT_LEAK: f32 = 0.4;
const VAR1_SMOOTH: f64 = 0.36;
const VAR2_SMOOTH: f64 = 0.7225;
const VAR1_UPDATE: f64 = 0.5;
const VAR2_UPDATE: f64 = 0.25;
const VAR_BACKTRACK: f64 = 4.0;

/// Post-filter: residual echo is over-estimated by this much, and gains never
/// go below the floor, so the user's words survive double-talk.
const POST_FILTER_OVER: f32 = 2.0;
const POST_FILTER_FLOOR: f32 = 0.1;

// Delay estimate at 8 kHz.
const DECIMATION: usize = 6;
const DECIMATION_TAPS: usize = 64;
const ESTIMATE_FFT: usize = 8192;
const ESTIMATE_WINDOW: usize = 2048;
const ESTIMATE_HOP: i64 = 512;
const MAX_DELAY_D: i64 = (MAX_DELAY_MS as i64) * 8;
/// Slack on either side for how unevenly the two streams arrive (50 ms).
const JITTER_D: i64 = 400;
const RANGE_D: i64 = MAX_DELAY_D + 2 * JITTER_D;
const MIC_D_HISTORY: usize = 1 << 13;
const REFERENCE_D_HISTORY: usize = 1 << 14;
/// 100 Hz to 3.4 kHz of the 8 kHz copies carries the correlation.
const ESTIMATE_LOW_BIN: usize = 102;
const ESTIMATE_HIGH_BIN: usize = 3481;
/// Correlation peak over its RMS below this is not a delay.
const ESTIMATE_PEAK_RATIO: f32 = 10.0;
/// A later peak at least this strong is taken as the direct path.
const ESTIMATE_FIRST_ARRIVAL: f32 = 0.6;
/// Weight of past windows in the averaged cross-spectrum.
const ESTIMATE_SMOOTHING: f32 = 0.7;
/// Reference quieter than -60 dBFS in a window teaches nothing about delay.
const ESTIMATE_MIN_POWER: f32 = 1_070.0;

/// Makes the speaker tap and the canceller for one call. `output_rate` is the
/// speaker device's rate (the tap's samples are at that rate, mono).
pub fn pair(output_rate: u32) -> (RenderTap, EchoCanceller) {
    let output_rate = output_rate.max(8_000);
    let capacity = (output_rate as usize).next_power_of_two();
    let ring = Arc::new(TapRing {
        slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
        written: AtomicU64::new(0),
        claimed: AtomicU64::new(0),
    });
    let tap = RenderTap { ring: ring.clone(), count: 0, mask: capacity - 1 };
    (tap, EchoCanceller::new(ring, output_rate))
}

struct TapRing {
    slots: Box<[AtomicU32]>,
    /// Samples written and in place.
    written: AtomicU64,
    /// Samples the writer may be writing; ahead of `written` during a push.
    /// A reader that raced it can tell which of its samples were overwritten.
    claimed: AtomicU64,
}

/// The speaker side: record what the device is handed, in order, mono at the
/// device's rate, silence included. Holds 1 s; the canceller drains it on
/// every [`EchoCanceller::process`].
pub struct RenderTap {
    ring: Arc<TapRing>,
    count: u64,
    mask: usize,
}

impl RenderTap {
    /// From the speaker's callback. Wait-free, no allocation, O(len).
    pub fn push(&mut self, samples: &[f32]) {
        let end = self.count + samples.len() as u64;
        self.ring.claimed.store(end, Ordering::Relaxed);
        fence(Ordering::Release);
        for (offset, sample) in samples.iter().enumerate() {
            let slot = (self.count as usize).wrapping_add(offset) & self.mask;
            self.ring.slots[slot].store(sample.to_bits(), Ordering::Relaxed);
        }
        self.count = end;
        self.ring.written.store(end, Ordering::Release);
    }

    /// One sample; for callbacks that produce them one frame at a time.
    pub fn push_sample(&mut self, sample: f32) {
        self.push(std::slice::from_ref(&sample));
    }
}

/// What the canceller is doing, for diagnostics. Cheap to read every frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EchoStats {
    /// The speaker was found in the mic and is being taken out.
    pub locked: bool,
    /// Speaker tap to mic delay, when locked.
    pub delay_ms: f32,
    /// Mic clock against speaker clock, parts per million (0 until about 8 s
    /// of audio; positive when the speaker's clock runs fast).
    pub drift_ppm: f32,
    /// What the adaptive filter alone takes out while the speaker plays (mic
    /// over filtered mic, smoothed, before the post-filter); 0 until locked.
    pub erle_db: f32,
    /// How much of the remaining echo the filter thinks it is missing (0..1).
    pub leak: f32,
    /// Times the filter moved to follow a new delay (clock drift, device change).
    pub realignments: u32,
    /// Times the filter blew up and started over.
    pub resets: u32,
    /// Times the filter followed a sudden change in speaker volume.
    pub rescales: u32,
    /// Reference samples the tap overwrote before they were read (session stalls).
    pub reference_lost: u64,
    /// Reference samples needed before the speaker had played them.
    pub reference_late: u64,
}

/// The mic side: cleans the mic in place on the session thread.
pub struct EchoCanceller {
    tap: Arc<TapRing>,
    tap_read: u64,
    tap_chunk: Box<[f32]>,
    resampler: ReferenceResampler,
    /// Reference at 48 kHz and 16-bit scale, by absolute index.
    reference: Box<[f32]>,
    reference_count: u64,
    mic_count: u64,
    estimator: DelayEstimator,
    /// Candidate delays in a row that agree.
    agreeing: u32,
    last_candidate: Option<i64>,
    pending: Option<i64>,
    /// Blocks in a row the speaker played and the filter did little.
    failing: u32,
    /// The filter has converged at least once since it locked.
    anchored: bool,
    /// How far the filter's echo has slid since it settled, in taps.
    slid: f32,
    /// Reference samples gained per mic sample (clock drift), and the part of
    /// a sample it has added up to so far.
    drift: f64,
    fraction: f64,
    /// Delay estimates against mic time, fitted to a line
    /// (weighted sums n, x, y, xx, xy): the slope is the drift.
    fit: [f64; 5],
    fit_points: u32,
    fit_misses: u32,
    fit_origin: u64,
    blocks: usize,
    /// Reference samples before this index (48 kHz) went missing in a
    /// session stall; blocks that look at them don't learn from them.
    lost_until: i64,
    /// Reference index heard by mic index 0 plus [`LEAD_TAPS`]; None until found.
    offset: Option<i64>,
    filter: Filter,
    post: PostFilter,
    // Mic pre-emphasis and blocks.
    emphasis: f32,
    block: Box<[f32]>,
    filled: usize,
    output: Box<[f32]>,
    output_read: usize,
    output_len: usize,
    deemphasis: f32,
    // Echo return loss, smoothed over blocks where the speaker plays.
    power_in: f64,
    power_out: f64,
    stats: EchoStats,
}

impl EchoCanceller {
    fn new(tap: Arc<TapRing>, output_rate: u32) -> EchoCanceller {
        let mut output = vec![0.0; OUT_FIFO].into_boxed_slice();
        output[..BLOCK - 1].fill(0.0);
        EchoCanceller {
            tap,
            tap_read: 0,
            tap_chunk: vec![0.0; TAP_CHUNK].into_boxed_slice(),
            resampler: ReferenceResampler::new(output_rate),
            reference: vec![0.0; REFERENCE_HISTORY].into_boxed_slice(),
            reference_count: 0,
            mic_count: 0,
            estimator: DelayEstimator::new(),
            agreeing: 0,
            last_candidate: None,
            pending: None,
            failing: 0,
            anchored: false,
            slid: 0.0,
            drift: 0.0,
            fraction: 0.0,
            fit: [0.0; 5],
            fit_points: 0,
            fit_misses: 0,
            fit_origin: 0,
            blocks: 0,
            lost_until: 0,
            offset: None,
            filter: Filter::new(),
            post: PostFilter::new(),
            emphasis: 0.0,
            block: vec![0.0; BLOCK].into_boxed_slice(),
            filled: 0,
            output,
            output_read: 0,
            output_len: BLOCK - 1,
            deemphasis: 0.0,
            power_in: 0.0,
            power_out: 0.0,
            stats: EchoStats::default(),
        }
    }

    /// Cleans 48 kHz mono mic samples in place, any length, in the order they
    /// were captured. Every captured sample must pass through exactly once
    /// (before any queue drops or pads them). The output lags by [`LATENCY`].
    ///
    /// Never allocates or locks. Cost is linear in `mic.len()` plus at most one
    /// delay estimate (three 8192-point FFTs) and, rarely, one filter move.
    pub fn process(&mut self, mic: &mut [f32]) {
        self.read_tap();
        self.estimator.decimate_reference(&self.reference, self.reference_count);
        if self.reference_count > 0 {
            let mic_end = self.mic_count + mic.len() as u64;
            self.estimator.observe_lead(self.reference_count as i64 - mic_end as i64);
        }
        for sample in mic.iter_mut() {
            let raw = if sample.is_finite() { *sample * SCALE } else { 0.0 };
            self.estimator.push_mic(raw);
            self.block[self.filled] = raw - PREEMPHASIS * self.emphasis;
            self.emphasis = raw;
            self.filled += 1;
            self.mic_count += 1;
            if self.filled == BLOCK {
                self.run_block();
                self.filled = 0;
            }
            *sample = self.output[self.output_read];
            self.output_read = (self.output_read + 1) % OUT_FIFO;
            self.output_len -= 1;
        }
        if let Some(candidate) = self.estimator.estimate() {
            self.consider(candidate);
            self.fit_delay(candidate);
        }
        self.stats.locked = self.offset.is_some();
        self.stats.delay_ms = match self.offset {
            Some(offset) => (self.estimator.lead() - (offset - LEAD_TAPS) as f64) as f32 * 1000.0 / RATE as f32,
            None => 0.0,
        };
        self.stats.leak = self.filter.leak;
        self.stats.drift_ppm = (self.drift * 1e6) as f32;
    }

    pub fn stats(&self) -> EchoStats {
        self.stats
    }

    /// Moves everything the speaker played since last time into the reference.
    fn read_tap(&mut self) {
        let written = self.tap.written.load(Ordering::Acquire);
        let capacity = self.tap.slots.len() as u64;
        let mask = self.tap.slots.len() - 1;
        if written.saturating_sub(self.tap_read) > capacity {
            let lost = written - capacity - self.tap_read;
            self.stats.reference_lost += lost;
            self.resampler.skip(lost, &mut self.reference, &mut self.reference_count);
            self.lost_until = self.reference_count as i64;
            self.tap_read = written - capacity;
        }
        while self.tap_read < written {
            let count = (written - self.tap_read).min(TAP_CHUNK as u64) as usize;
            for (offset, slot) in self.tap_chunk[..count].iter_mut().enumerate() {
                let index = (self.tap_read as usize).wrapping_add(offset) & mask;
                *slot = f32::from_bits(self.tap.slots[index].load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            // Anything the writer had claimed a full ring ahead of may be torn.
            let first_whole = self.tap.claimed.load(Ordering::Relaxed).saturating_sub(capacity);
            let mut torn = false;
            for (offset, slot) in self.tap_chunk[..count].iter_mut().enumerate() {
                if self.tap_read + (offset as u64) < first_whole || !slot.is_finite() {
                    *slot = 0.0;
                    self.stats.reference_lost += 1;
                    torn = true;
                }
            }
            self.resampler.push(&self.tap_chunk[..count], &mut self.reference, &mut self.reference_count);
            if torn {
                self.lost_until = self.reference_count as i64;
            }
            self.tap_read += count as u64;
        }
    }

    /// A delay from the estimator. Locks once three in a row agree. Once
    /// locked, the filter itself follows drift; the estimator only moves it
    /// when the echo has left the filter (another device, a big jump).
    fn consider(&mut self, candidate: i64) {
        let agrees = self.last_candidate.is_some_and(|last| (candidate - last).abs() <= 2 * DECIMATION as i64);
        self.agreeing = if agrees { self.agreeing + 1 } else { 1 };
        self.last_candidate = Some(candidate);
        if self.agreeing < 3 {
            return;
        }
        let target = candidate + LEAD_TAPS;
        match self.offset {
            None => self.pending = Some(target),
            Some(offset) => {
                // Where the candidate's direct path would sit in the filter.
                let tap = offset - candidate;
                let covered = (0..(TAPS / 2) as i64).contains(&tap);
                if !covered && self.failing >= FAILING_BLOCKS {
                    self.pending = Some(target);
                }
            }
        }
    }

    /// Keeps the echo where it settled in the filter. The drift rate itself
    /// comes from the stream counters; this catches what that misses.
    fn follow_drift(&mut self, start: i64) {
        let Some(offset) = self.offset else { return };
        if !self.filter.adapted || self.stats.erle_db < CONVERGED_DB {
            self.filter.has_snapshot = false;
            return;
        }
        self.anchored = true;
        let Some(slide) = self.filter.slide() else { return };
        self.slid += slide;
        if self.slid.abs() > SHIFT_TOLERANCE {
            let by = -(self.slid.round() as i64);
            self.slid += by as f32;
            self.filter.shift(by);
            self.filter.has_snapshot = false;
            self.offset = Some(offset + by);
            let played = Played { history: &self.reference, count: self.reference_count };
            self.filter.reload(start, offset + by, self.fraction, played, &mut self.stats.reference_late);
            self.stats.realignments += 1;
        }
    }

    /// Adds a delay estimate to the drift fit and updates the drift.
    fn fit_delay(&mut self, candidate: i64) {
        if self.fit_points == 0 {
            self.fit_origin = self.mic_count;
        }
        let x = (self.mic_count - self.fit_origin) as f64 / f64::from(RATE);
        let y = candidate as f64;
        let line = fit_line(&self.fit);
        if self.fit_points >= 5
            && let Some((intercept, slope)) = line
            && (y - (intercept + slope * x)).abs() > DRIFT_OUTLIER
        {
            // A reflection or double-talk; after many in a row, the delay
            // really moved: start over.
            self.fit_misses += 1;
            if self.fit_misses > 20 {
                self.fit = [0.0; 5];
                self.fit_points = 0;
                self.fit_misses = 0;
            }
            return;
        }
        self.fit_misses = 0;
        let keep = DRIFT_MEMORY;
        let [n, sx, sy, sxx, sxy] = self.fit;
        self.fit = [keep * n + 1.0, keep * sx + x, keep * sy + y, keep * sxx + x * x, keep * sxy + x * y];
        self.fit_points += 1;
        let spread = self.fit[3] / self.fit[0] - (self.fit[1] / self.fit[0]).powi(2);
        if self.fit_points >= DRIFT_POINTS
            && spread >= DRIFT_SPREAD
            && let Some((_, slope)) = fit_line(&self.fit)
        {
            self.drift = (slope / f64::from(RATE)).clamp(-MAX_DRIFT, MAX_DRIFT);
        }
    }

    /// Back to pass-through: what was locked on never behaved like an echo.
    fn unlock(&mut self) {
        self.offset = None;
        self.filter.clear();
        self.agreeing = 0;
        self.last_candidate = None;
        self.failing = 0;
        self.fraction = 0.0;
        self.slid = 0.0;
        self.anchored = false;
        self.stats.erle_db = 0.0;
        self.power_in = 0.0;
        self.power_out = 0.0;
    }

    fn run_block(&mut self) {
        let start = self.mic_count as i64 - BLOCK as i64;

        if let Some(target) = self.pending.take() {
            match self.offset {
                Some(old) => {
                    self.filter.shift(target - old);
                    self.stats.realignments += 1;
                }
                None => self.filter.clear(),
            }
            self.offset = Some(target);
            self.anchored = false;
            self.slid = 0.0;
            self.failing = 0;
            let played = Played { history: &self.reference, count: self.reference_count };
            self.filter.reload(start, target, self.fraction, played, &mut self.stats.reference_late);
        }
        self.blocks += 1;
        if self.blocks.is_multiple_of(CENTRE_EVERY) {
            self.follow_drift(start);
        }
        if self.offset.is_some() && !self.anchored && self.failing >= FAILING_BLOCKS {
            self.unlock();
        }
        // Read the reference a little faster or slower to match the mic's clock.
        if let Some(offset) = self.offset.as_mut() {
            self.fraction += self.drift * BLOCK as f64;
            let whole = self.fraction.floor();
            *offset += whole as i64;
            self.fraction -= whole;
        }
        match self.offset {
            Some(offset) => {
                // Learn only from blocks whose whole reference span was played
                // and kept: a gap there would teach the filter nonsense.
                let oldest = start - (TAPS + BLOCK) as i64 + offset;
                let newest = start + BLOCK as i64 + offset + 2;
                let frozen = oldest < self.lost_until || newest >= self.reference_count as i64;
                let played = Played { history: &self.reference, count: self.reference_count };
                let playing =
                    self.filter.cancel(&self.block, start, (offset, self.fraction), frozen, played, &mut self.stats);
                if playing {
                    let power_in: f64 = self.block.iter().map(|&s| f64::from(s * s)).sum();
                    let power_out: f64 = self.filter.out.iter().map(|&s| f64::from(s * s)).sum();
                    self.power_in = 0.98 * self.power_in + 0.02 * power_in;
                    self.power_out = 0.98 * self.power_out + 0.02 * power_out;
                    self.stats.erle_db = (10.0 * ((self.power_in + 1.0) / (self.power_out + 1.0)).log10()) as f32;
                    self.failing = if self.stats.erle_db < 6.0 { self.failing + 1 } else { 0 };
                }
                self.post.run(&self.filter.out, &self.filter.echo, self.filter.leak);
            }
            None => {
                self.filter.out.copy_from_slice(&self.block);
                self.filter.echo.fill(0.0);
                self.post.run(&self.filter.out, &self.filter.echo, 0.0);
            }
        }
        for &sample in self.post.out.iter() {
            let restored = sample + PREEMPHASIS * self.deemphasis;
            self.deemphasis = restored;
            let write = (self.output_read + self.output_len) % OUT_FIFO;
            self.output[write] = restored / SCALE;
            self.output_len += 1;
        }
    }
}

/// Linear resampling of the tap to 48 kHz, exact in sample counts so the
/// timeline never slips. Matches the session's own mic resampler.
struct ReferenceResampler {
    rate: u64,
    /// Input samples seen.
    taken: u64,
    /// Output samples made.
    made: u64,
    last: f32,
}

impl ReferenceResampler {
    fn new(rate: u32) -> ReferenceResampler {
        ReferenceResampler { rate: u64::from(rate), taken: 0, made: 0, last: 0.0 }
    }

    fn push(&mut self, input: &[f32], history: &mut [f32], count: &mut u64) {
        let mask = history.len() - 1;
        if self.rate == u64::from(RATE) {
            for &sample in input {
                history[(*count as usize) & mask] = sample * SCALE;
                *count += 1;
            }
            self.taken += input.len() as u64;
            self.made = self.taken;
            return;
        }
        let first = self.taken;
        self.taken += input.len() as u64;
        // Output j sits at input position j * rate / 48000; it needs the
        // samples either side of it.
        loop {
            let position = self.made * self.rate;
            let index = position / u64::from(RATE);
            if index + 1 >= self.taken {
                break;
            }
            let fraction = (position % u64::from(RATE)) as f32 / RATE as f32;
            let at = |i: u64| if i < first { self.last } else { input[(i - first) as usize] };
            let (a, b) = (at(index), at(index + 1));
            history[(*count as usize) & mask] = (a + (b - a) * fraction) * SCALE;
            *count += 1;
            self.made += 1;
        }
        if let Some(&last) = input.last() {
            self.last = last;
        }
    }

    /// The tap overflowed: `lost` input samples are gone. Advances the
    /// timeline by exactly as much, as silence.
    fn skip(&mut self, lost: u64, history: &mut [f32], count: &mut u64) {
        self.taken += lost;
        self.last = 0.0;
        let target = if self.rate == u64::from(RATE) {
            self.taken
        } else {
            // Outputs whose right-hand neighbour now exists.
            (self.taken.saturating_sub(1) * u64::from(RATE)).div_ceil(self.rate)
        };
        let silent = target.saturating_sub(self.made);
        let mask = history.len() - 1;
        if silent as usize >= history.len() {
            history.fill(0.0);
        } else {
            for i in 0..silent {
                history[((*count + i) as usize) & mask] = 0.0;
            }
        }
        *count += silent;
        self.made += silent;
    }
}

/// The reference at 48 kHz by absolute index, and how much of it exists.
#[derive(Clone, Copy)]
struct Played<'a> {
    history: &'a [f32],
    count: u64,
}

/// Intercept and slope of the weighted least-squares line in `fit`.
fn fit_line(fit: &[f64; 5]) -> Option<(f64, f64)> {
    let [n, sx, sy, sxx, sxy] = *fit;
    let denominator = n * sxx - sx * sx;
    if n <= 0.0 || denominator <= 1e-9 {
        return None;
    }
    let slope = (n * sxy - sx * sy) / denominator;
    Some(((sy - slope * sx) / n, slope))
}

/// Reference sample `index`, or silence if it isn't there; counts samples
/// asked for before the speaker played them.
fn reference_at(history: &[f32], count: u64, index: i64, late: &mut u64) -> f32 {
    if index < 0 {
        return 0.0;
    }
    let index = index as u64;
    if index >= count {
        *late += 1;
        return 0.0;
    }
    if count - index > history.len() as u64 {
        return 0.0;
    }
    history[(index as usize) & (history.len() - 1)]
}

/// The adaptive filter: Speex's MDF with a foreground and background copy.
struct Filter {
    fft: Fft,
    scratch: Box<[Complex]>,
    time: Box<[f32]>,
    /// Spectra of the last [`PARTITIONS`] reference blocks, newest at `head`.
    x: Box<[Complex]>,
    head: usize,
    /// Background (adapting) and foreground (used) filters.
    w: Box<[Complex]>,
    f: Box<[Complex]>,
    taps: Box<[f32]>,
    reference: Box<[f32]>,
    echo_bg: Box<[f32]>,
    echo_fg: Box<[f32]>,
    error: Box<[Complex]>,
    echo_spectrum: Box<[Complex]>,
    power: Box<[f32]>,
    step: Box<[f32]>,
    eh: Box<[f32]>,
    yh: Box<[f32]>,
    prop: [f32; PARTITIONS],
    rise: Box<[f32]>,
    pey: f32,
    pyy: f32,
    leak: f32,
    adapted: bool,
    sum_adapt: f32,
    davg1: f64,
    davg2: f64,
    dvar1: f64,
    dvar2: f64,
    blocks: usize,
    /// No reference power seen yet since the last clear.
    fresh: bool,
    /// The foreground filter's first taps at the last drift check.
    snapshot: Box<[f32]>,
    has_snapshot: bool,
    /// Smoothed mic·echo, echo² and mic² while the speaker plays: the gain
    /// that best maps the filter's echo onto the mic.
    gain_dy: f64,
    gain_yy: f64,
    gain_dd: f64,
    /// Blocks in a row the volume looked changed.
    volume_votes: u32,
    /// This block's cleaned mic and the echo taken out of it.
    out: Box<[f32]>,
    echo: Box<[f32]>,
}

impl Filter {
    fn new() -> Filter {
        let decay = (-2.4 / PARTITIONS as f64).exp();
        let mut prop = [0.0f32; PARTITIONS];
        let mut value = 0.7;
        for slot in prop.iter_mut() {
            *slot = value as f32;
            value *= decay;
        }
        let sum: f32 = prop.iter().sum();
        prop.iter_mut().for_each(|p| *p = 0.8 * *p / sum);
        Filter {
            fft: Fft::new(WINDOW),
            scratch: vec![Complex::ZERO; WINDOW].into_boxed_slice(),
            time: vec![0.0; WINDOW].into_boxed_slice(),
            x: vec![Complex::ZERO; PARTITIONS * BINS].into_boxed_slice(),
            head: 0,
            w: vec![Complex::ZERO; PARTITIONS * BINS].into_boxed_slice(),
            f: vec![Complex::ZERO; PARTITIONS * BINS].into_boxed_slice(),
            taps: vec![0.0; TAPS].into_boxed_slice(),
            reference: vec![0.0; WINDOW].into_boxed_slice(),
            echo_bg: vec![0.0; BLOCK].into_boxed_slice(),
            echo_fg: vec![0.0; BLOCK].into_boxed_slice(),
            error: vec![Complex::ZERO; BINS].into_boxed_slice(),
            echo_spectrum: vec![Complex::ZERO; BINS].into_boxed_slice(),
            power: vec![0.0; BINS].into_boxed_slice(),
            step: vec![0.0; BINS].into_boxed_slice(),
            eh: vec![0.0; BINS].into_boxed_slice(),
            yh: vec![0.0; BINS].into_boxed_slice(),
            prop,
            rise: (0..BLOCK).map(|i| (0.5 - 0.5 * (PI * i as f64 / BLOCK as f64).cos()) as f32).collect(),
            pey: 1.0,
            pyy: 1.0,
            leak: 1.0,
            adapted: false,
            sum_adapt: 0.0,
            davg1: 0.0,
            davg2: 0.0,
            dvar1: 0.0,
            dvar2: 0.0,
            blocks: 0,
            fresh: true,
            snapshot: vec![0.0; CENTRE_TAPS].into_boxed_slice(),
            has_snapshot: false,
            gain_dy: 0.0,
            gain_yy: 0.0,
            gain_dd: 0.0,
            volume_votes: 0,
            out: vec![0.0; BLOCK].into_boxed_slice(),
            echo: vec![0.0; BLOCK].into_boxed_slice(),
        }
    }

    /// Back to a filter that knows nothing.
    fn clear(&mut self) {
        self.w.fill(Complex::ZERO);
        self.f.fill(Complex::ZERO);
        self.power.fill(0.0);
        self.fresh = true;
        self.has_snapshot = false;
        self.gain_dy = 0.0;
        self.gain_yy = 0.0;
        self.gain_dd = 0.0;
        self.eh.fill(0.0);
        self.yh.fill(0.0);
        self.pey = 1.0;
        self.pyy = 1.0;
        self.leak = 1.0;
        self.adapted = false;
        self.sum_adapt = 0.0;
        self.davg1 = 0.0;
        self.davg2 = 0.0;
        self.dvar1 = 0.0;
        self.dvar2 = 0.0;
    }

    /// The delay moved by `by` samples: move both filters' impulse responses
    /// with it, so nothing has to be learned again.
    fn shift(&mut self, by: i64) {
        if by.unsigned_abs() as usize >= TAPS {
            self.clear();
            return;
        }
        for which in 0..2 {
            let spectra = if which == 0 { &mut self.w } else { &mut self.f };
            for (partition, taps) in self.taps.chunks_mut(BLOCK).enumerate() {
                let spectrum = &spectra[partition * BINS..(partition + 1) * BINS];
                self.fft.inverse_real(spectrum, &mut self.scratch, &mut self.time);
                taps.copy_from_slice(&self.time[..BLOCK]);
            }
            let by = by as isize;
            if by > 0 {
                self.taps.copy_within(..TAPS - by as usize, by as usize);
                self.taps[..by as usize].fill(0.0);
            } else if by < 0 {
                let by = (-by) as usize;
                self.taps.copy_within(by.., 0);
                self.taps[TAPS - by..].fill(0.0);
            }
            for (partition, taps) in self.taps.chunks(BLOCK).enumerate() {
                self.time[..BLOCK].copy_from_slice(taps);
                self.time[BLOCK..].fill(0.0);
                let spectrum = &mut spectra[partition * BINS..(partition + 1) * BINS];
                self.fft.forward_real(&self.time, &mut self.scratch, spectrum);
            }
        }
    }

    /// How far the foreground filter's echo has slid since the last call
    /// (in taps, sub-sample), from the correlation of its first
    /// [`CENTRE_TAPS`] with the previous snapshot. None the first time.
    fn slide(&mut self) -> Option<f32> {
        for partition in 0..CENTRE_TAPS / BLOCK {
            let spectrum = &self.f[partition * BINS..(partition + 1) * BINS];
            self.fft.inverse_real(spectrum, &mut self.scratch, &mut self.time);
            self.taps[partition * BLOCK..(partition + 1) * BLOCK].copy_from_slice(&self.time[..BLOCK]);
        }
        let had = self.has_snapshot;
        let mut scores = [0.0f32; 2 * SLIDE_RANGE + 1];
        if had {
            for (slot, score) in scores.iter_mut().enumerate() {
                let lag = slot as isize - SLIDE_RANGE as isize;
                let mut sum = 0.0;
                for j in SLIDE_RANGE..CENTRE_TAPS - SLIDE_RANGE {
                    sum += self.snapshot[j] * self.taps[(j as isize + lag) as usize];
                }
                *score = sum;
            }
        }
        self.snapshot.copy_from_slice(&self.taps[..CENTRE_TAPS]);
        self.has_snapshot = true;
        if !had {
            return None;
        }
        let (best, &peak) = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        if peak <= 0.0 {
            return None;
        }
        let mut fraction = 0.0;
        if best > 0 && best + 1 < scores.len() {
            let (l, r) = (scores[best - 1], scores[best + 1]);
            let denominator = l - 2.0 * peak + r;
            if denominator.abs() > f32::EPSILON {
                fraction = (0.5 * (l - r) / denominator).clamp(-0.5, 0.5);
            }
        }
        Some(best as f32 - SLIDE_RANGE as f32 + fraction)
    }

    /// Fills the reference spectra for the blocks before `start` at `offset`.
    fn reload(&mut self, start: i64, offset: i64, fraction: f64, played: Played, late: &mut u64) {
        for back in 0..PARTITIONS - 1 {
            let block_start = start - ((back + 1) * BLOCK) as i64;
            let slot = (self.head + PARTITIONS - back) % PARTITIONS;
            self.load_reference(block_start, offset, fraction, played, late);
            let spectrum = &mut self.x[slot * BINS..(slot + 1) * BINS];
            self.fft.forward_real(&self.reference, &mut self.scratch, spectrum);
        }
    }

    /// The reference as the mic hears it for the block at `start` and the one
    /// before, pre-emphasised: `self.reference`. `fraction` (0..1) of a
    /// sample further on, by cubic interpolation, when following drift.
    fn load_reference(&mut self, start: i64, offset: i64, fraction: f64, played: Played, late: &mut u64) {
        let Played { history, count } = played;
        let first = start - BLOCK as i64 + offset;
        let at = |index: i64, late: &mut u64| {
            if fraction == 0.0 {
                return reference_at(history, count, index, late);
            }
            let t = fraction as f32;
            let p0 = reference_at(history, count, index - 1, &mut 0);
            let p1 = reference_at(history, count, index, &mut 0);
            let p2 = reference_at(history, count, index + 1, late);
            let p3 = reference_at(history, count, index + 2, &mut 0);
            p1 + 0.5 * t * (p2 - p0 + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + t * (3.0 * (p1 - p2) + p3 - p0)))
        };
        let mut previous = at(first - 1, &mut 0);
        for (i, slot) in self.reference.iter_mut().enumerate() {
            let sample = at(first + i as i64, late);
            *slot = sample - PREEMPHASIS * previous;
            previous = sample;
        }
    }

    /// One block. Leaves the cleaned block in `out` and the echo removed in
    /// `echo`. Returns whether the speaker was playing.
    fn cancel(
        &mut self,
        mic: &[f32],
        start: i64,
        (offset, fraction): (i64, f64),
        frozen: bool,
        played: Played,
        stats: &mut EchoStats,
    ) -> bool {
        self.head = (self.head + 1) % PARTITIONS;
        self.load_reference(start, offset, fraction, played, &mut stats.reference_late);
        let head = self.head;
        self.fft.forward_real(&self.reference, &mut self.scratch, &mut self.x[head * BINS..(head + 1) * BINS]);
        let sxx: f32 = self.reference[BLOCK..].iter().map(|s| s * s).sum();

        // Echo as each filter sees it.
        respond(&self.fft, &self.w, &self.x, head, &mut self.scratch, &mut self.time, &mut self.echo_bg);
        respond(&self.fft, &self.f, &self.x, head, &mut self.scratch, &mut self.time, &mut self.echo_fg);
        let mut sff = 0.0f64;
        let mut see = 0.0f64;
        let mut dbf = 10.0f64;
        for ((&d, &fg), &bg) in mic.iter().zip(self.echo_fg.iter()).zip(self.echo_bg.iter()) {
            let e_fg = f64::from(d - fg);
            let e_bg = f64::from(d - bg);
            sff += e_fg * e_fg;
            see += e_bg * e_bg;
            dbf += (e_fg - e_bg) * (e_fg - e_bg);
        }

        if frozen {
            self.use_foreground(mic);
            return sxx > WINDOW as f32 * 1000.0;
        }
        // Keep whichever filter is doing better (Speex's two-path logic).
        let gap = sff - see;
        self.davg1 = 0.6 * self.davg1 + 0.4 * gap;
        self.davg2 = 0.85 * self.davg2 + 0.15 * gap;
        self.dvar1 = VAR1_SMOOTH * self.dvar1 + 0.16 * sff * dbf;
        self.dvar2 = VAR2_SMOOTH * self.dvar2 + 0.0225 * sff * dbf;
        let promote = gap * gap.abs() > sff * dbf
            || self.davg1 * self.davg1.abs() > VAR1_UPDATE * self.dvar1
            || self.davg2 * self.davg2.abs() > VAR2_UPDATE * self.dvar2;
        let mut adapt_from_foreground = false;
        if promote {
            self.davg1 = 0.0;
            self.davg2 = 0.0;
            self.dvar1 = 0.0;
            self.dvar2 = 0.0;
            self.f.copy_from_slice(&self.w);
            // Fade from the old foreground to the new one across the block.
            let faded = self.rise.iter().zip(self.echo_fg.iter()).zip(self.echo_bg.iter());
            for (((echo, out), &d), ((&rise, &fg), &bg)) in
                self.echo.iter_mut().zip(self.out.iter_mut()).zip(mic).zip(faded)
            {
                *echo = (1.0 - rise) * fg + rise * bg;
                *out = d - *echo;
            }
        } else {
            let backtrack = -gap * gap.abs() > VAR_BACKTRACK * sff * dbf
                || -self.davg1 * self.davg1.abs() > VAR_BACKTRACK * self.dvar1
                || -self.davg2 * self.davg2.abs() > VAR_BACKTRACK * self.dvar2;
            if backtrack {
                self.w.copy_from_slice(&self.f);
                self.davg1 = 0.0;
                self.davg2 = 0.0;
                self.dvar1 = 0.0;
                self.dvar2 = 0.0;
                adapt_from_foreground = true;
            }
            self.use_foreground(mic);
        }
        if adapt_from_foreground {
            self.echo_bg.copy_from_slice(&self.echo_fg);
        }

        // Background error and echo, in frequency for the update.
        let mut see = 0.0f32;
        let mut syy = 0.0f32;
        let mut sey = 0.0f32;
        self.time[..BLOCK].fill(0.0);
        for ((slot, &d), &y) in self.time[BLOCK..].iter_mut().zip(mic).zip(self.echo_bg.iter()) {
            let e = d - y;
            *slot = e;
            see += e * e;
            syy += y * y;
            sey += e * y;
        }
        self.fft.forward_real(&self.time, &mut self.scratch, &mut self.error);
        self.time[BLOCK..].copy_from_slice(&self.echo_bg);
        self.fft.forward_real(&self.time, &mut self.scratch, &mut self.echo_spectrum);

        let n = WINDOW as f32;
        if !(syy >= 0.0 && sxx >= 0.0 && see >= 0.0) || !(sff < f64::from(n) * 1e9 && syy < n * 1e9 && sxx < n * 1e9) {
            self.clear();
            stats.resets += 1;
            return sxx > n * 1000.0;
        }
        let see = see.max(n * 100.0);

        // How much echo the filter still misses: the leak (Valin 2007).
        let frame = BLOCK as f32 / RATE as f32;
        let spec_average = frame;
        let beta0 = 2.0 * frame;
        let beta_max = 0.5 * frame;
        let ss = 0.35 / PARTITIONS as f32;
        let x_now = &self.x[head * BINS..(head + 1) * BINS];
        // Start the far-end power at the first real block, not at zero: from
        // zero the first steps are far too large.
        if self.fresh && sxx > n * 1000.0 {
            for (power, x) in self.power.iter_mut().zip(x_now) {
                *power = x.norm() + 1.0 / ss;
            }
            self.fresh = false;
        }
        let mut pey = 0.0f32;
        let mut pyy = 0.0f32;
        for (k, x) in x_now.iter().enumerate() {
            let rf = self.error[k].norm();
            let yf = self.echo_spectrum[k].norm();
            self.power[k] = (1.0 - ss) * self.power[k] + 1.0 + ss * x.norm();
            let eh = rf - self.eh[k];
            let yh = yf - self.yh[k];
            pey += eh * yh;
            pyy += yh * yh;
            self.eh[k] = (1.0 - spec_average) * self.eh[k] + spec_average * rf;
            self.yh[k] = (1.0 - spec_average) * self.yh[k] + spec_average * yf;
        }
        let pyy = pyy.sqrt();
        let pey = if pyy > 0.0 { pey / pyy } else { 0.0 };
        let alpha = (beta0 * syy).min(beta_max * see) / see;
        self.pey = (1.0 - alpha) * self.pey + alpha * pey;
        self.pyy = ((1.0 - alpha) * self.pyy + alpha * pyy).max(1.0);
        self.pey = self.pey.clamp(MIN_LEAK * self.pyy, self.pyy);
        self.leak = self.pey / self.pyy;

        let mut rer = (0.0001 * sxx + 3.0 * self.leak * syy) / see;
        let floor = sey * sey / (1.0 + see * syy);
        if rer < floor {
            rer = floor;
        }
        let rer = rer.min(0.5);
        if !self.adapted && self.sum_adapt > 4.0 * PARTITIONS as f32 && self.leak > 0.03 {
            self.adapted = true;
        }
        if self.adapted {
            for k in 0..BINS {
                let e = self.error[k].norm() + 1.0;
                let r = (self.leak * self.echo_spectrum[k].norm()).min(0.5 * e);
                let r = RER_WEIGHT_LEAK * r + (1.0 - RER_WEIGHT_LEAK) * rer * e;
                self.step[k] = r / (e * (self.power[k] + 10.0));
            }
        } else {
            let mut rate = 0.0;
            if sxx > n * 1000.0 {
                rate = (0.25 * sxx).min(see) / see;
            }
            for k in 0..BINS {
                self.step[k] = rate / (self.power[k] + 10.0);
            }
            self.sum_adapt += rate;
        }

        // Proportionate step across partitions, then the update.
        let mut largest = 1.0f32;
        let mut sizes = [0.0f32; PARTITIONS];
        for (p, size) in sizes.iter_mut().enumerate() {
            let energy: f32 = self.w[p * BINS..(p + 1) * BINS].iter().map(|c| c.norm()).sum();
            *size = (1.0 + energy).sqrt();
            largest = largest.max(*size);
        }
        let total: f32 = sizes.iter().map(|s| s + 0.1 * largest).sum();
        for (p, size) in sizes.iter().enumerate() {
            self.prop[p] = 0.99 * (size + 0.1 * largest) / total;
        }
        self.blocks += 1;
        let rotating = 1 + self.blocks % (PARTITIONS - 1);
        for p in 0..PARTITIONS {
            let slot = (head + PARTITIONS - p) % PARTITIONS;
            let x = &self.x[slot * BINS..(slot + 1) * BINS];
            let w = &mut self.w[p * BINS..(p + 1) * BINS];
            let prop = self.prop[p];
            for k in 0..BINS {
                w[k] = w[k].add(x[k].conj().mul(self.error[k]).scale(prop * self.step[k]));
            }
            // Constrain partition 0 and one other each block (Speex's AUMDF).
            if p == 0 || p == rotating {
                self.fft.inverse_real(w, &mut self.scratch, &mut self.time);
                self.time[BLOCK..].fill(0.0);
                self.fft.forward_real(&self.time, &mut self.scratch, w);
            }
        }
        let playing = sxx > n * 1000.0;
        if playing && self.adapted {
            self.follow_volume(mic, stats);
        }
        playing
    }

    /// Output the mic less the foreground filter's echo.
    fn use_foreground(&mut self, mic: &[f32]) {
        for ((echo, out), (&d, &fg)) in
            self.echo.iter_mut().zip(self.out.iter_mut()).zip(mic.iter().zip(self.echo_fg.iter()))
        {
            *echo = fg;
            *out = d - fg;
        }
    }

    /// Someone turned the speaker up or down: the echo is the filter's echo
    /// times a gain. NLMS would take seconds to relearn that; when the mic is
    /// clearly the filter's echo scaled (not the user talking over it),
    /// scale the filters at once.
    fn follow_volume(&mut self, mic: &[f32], stats: &mut EchoStats) {
        let mut dy = 0.0f64;
        let mut yy = 0.0f64;
        let mut dd = 0.0f64;
        for (&d, &y) in mic.iter().zip(self.echo_fg.iter()) {
            dy += f64::from(d) * f64::from(y);
            yy += f64::from(y) * f64::from(y);
            dd += f64::from(d) * f64::from(d);
        }
        self.gain_dy = (1.0 - VOLUME_SMOOTHING) * self.gain_dy + VOLUME_SMOOTHING * dy;
        self.gain_yy = (1.0 - VOLUME_SMOOTHING) * self.gain_yy + VOLUME_SMOOTHING * yy;
        self.gain_dd = (1.0 - VOLUME_SMOOTHING) * self.gain_dd + VOLUME_SMOOTHING * dd;
        if self.gain_yy <= 0.0 || self.gain_dd <= 0.0 {
            return;
        }
        let gain = self.gain_dy / self.gain_yy;
        let correlation = self.gain_dy * self.gain_dy / (self.gain_yy * self.gain_dd);
        let off = correlation > VOLUME_CORRELATION && !(1.0 / VOLUME_STEP..=VOLUME_STEP).contains(&gain);
        self.volume_votes = if off { self.volume_votes + 1 } else { 0 };
        if self.volume_votes >= VOLUME_VOTES {
            self.volume_votes = 0;
            let gain = gain as f32;
            self.w.iter_mut().for_each(|c| *c = c.scale(gain));
            self.f.iter_mut().for_each(|c| *c = c.scale(gain));
            self.gain_dy = 0.0;
            self.gain_yy = 0.0;
            self.gain_dd = 0.0;
            stats.rescales += 1;
        }
    }
}

/// `out` = the echo `filter` predicts for the newest block.
fn respond(
    fft: &Fft,
    filter: &[Complex],
    x: &[Complex],
    head: usize,
    scratch: &mut [Complex],
    time: &mut [f32],
    out: &mut [f32],
) {
    let mut sum = [Complex::ZERO; BINS];
    for p in 0..PARTITIONS {
        let slot = (head + PARTITIONS - p) % PARTITIONS;
        let x = &x[slot * BINS..(slot + 1) * BINS];
        let w = &filter[p * BINS..(p + 1) * BINS];
        for k in 0..BINS {
            sum[k] = sum[k].add(w[k].mul(x[k]));
        }
    }
    fft.inverse_real(&sum, scratch, time);
    out.copy_from_slice(&time[BLOCK..]);
}

/// Residual echo suppression: weighted overlap-add with sqrt-Hann windows, a
/// Wiener-style gain per bin from the filter's echo estimate and its leak.
struct PostFilter {
    fft: Fft,
    window: Box<[f32]>,
    error: Box<[f32]>,
    echo: Box<[f32]>,
    time: Box<[f32]>,
    scratch: Box<[Complex]>,
    error_spectrum: Box<[Complex]>,
    echo_spectrum: Box<[Complex]>,
    overlap: Box<[f32]>,
    out: Box<[f32]>,
}

impl PostFilter {
    fn new() -> PostFilter {
        PostFilter {
            fft: Fft::new(WINDOW),
            window: (0..WINDOW)
                .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / WINDOW as f64).cos()).sqrt() as f32)
                .collect(),
            error: vec![0.0; WINDOW].into_boxed_slice(),
            echo: vec![0.0; WINDOW].into_boxed_slice(),
            time: vec![0.0; WINDOW].into_boxed_slice(),
            scratch: vec![Complex::ZERO; WINDOW].into_boxed_slice(),
            error_spectrum: vec![Complex::ZERO; BINS].into_boxed_slice(),
            echo_spectrum: vec![Complex::ZERO; BINS].into_boxed_slice(),
            overlap: vec![0.0; BLOCK].into_boxed_slice(),
            out: vec![0.0; BLOCK].into_boxed_slice(),
        }
    }

    /// Takes one block of cleaned mic and its echo estimate; leaves the block
    /// before it, post-filtered, in `out`.
    fn run(&mut self, error: &[f32], echo: &[f32], leak: f32) {
        self.error.copy_within(BLOCK.., 0);
        self.error[BLOCK..].copy_from_slice(error);
        self.echo.copy_within(BLOCK.., 0);
        self.echo[BLOCK..].copy_from_slice(echo);
        for i in 0..WINDOW {
            self.time[i] = self.error[i] * self.window[i];
        }
        self.fft.forward_real(&self.time, &mut self.scratch, &mut self.error_spectrum);
        if leak > 0.0 {
            for i in 0..WINDOW {
                self.time[i] = self.echo[i] * self.window[i];
            }
            self.fft.forward_real(&self.time, &mut self.scratch, &mut self.echo_spectrum);
            let over = POST_FILTER_OVER * leak.min(1.0);
            for k in 0..BINS {
                let error = self.error_spectrum[k].norm();
                let residual = over * self.echo_spectrum[k].norm();
                let gain = if error > residual { 1.0 - residual / error } else { 0.0 };
                self.error_spectrum[k] = self.error_spectrum[k].scale(gain.max(POST_FILTER_FLOOR));
            }
        }
        self.fft.inverse_real(&self.error_spectrum, &mut self.scratch, &mut self.time);
        for i in 0..BLOCK {
            self.out[i] = self.overlap[i] + self.time[i] * self.window[i];
            self.overlap[i] = self.time[BLOCK + i] * self.window[BLOCK + i];
        }
    }
}

/// The delay between speaker and mic, from GCC-PHAT on 8 kHz copies of both.
struct DelayEstimator {
    fft: Fft,
    taps: [f32; DECIMATION_TAPS],
    mic_raw: [f32; DECIMATION_TAPS],
    mic_raw_count: u64,
    mic: Box<[f32]>,
    mic_count: i64,
    reference: Box<[f32]>,
    reference_count: i64,
    lead: Option<f64>,
    /// Top of the searched range of (reference − mic) index offsets, 8 kHz.
    high: Option<i64>,
    last_end: i64,
    hann: Box<[f32]>,
    a: Box<[Complex]>,
    b: Box<[Complex]>,
    cross: Box<[Complex]>,
    windows: u32,
}

impl DelayEstimator {
    fn new() -> DelayEstimator {
        // Windowed-sinc low-pass at 3 kHz, unity gain at DC.
        let mut taps = [0.0f32; DECIMATION_TAPS];
        let middle = (DECIMATION_TAPS - 1) as f64 / 2.0;
        let cutoff = 3_000.0 / f64::from(RATE);
        for (i, tap) in taps.iter_mut().enumerate() {
            let t = i as f64 - middle;
            let sinc = if t == 0.0 { 2.0 * cutoff } else { (2.0 * PI * cutoff * t).sin() / (PI * t) };
            let hann = 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / DECIMATION_TAPS as f64).cos();
            *tap = (sinc * hann) as f32;
        }
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        DelayEstimator {
            fft: Fft::new(ESTIMATE_FFT),
            taps,
            mic_raw: [0.0; DECIMATION_TAPS],
            mic_raw_count: 0,
            mic: vec![0.0; MIC_D_HISTORY].into_boxed_slice(),
            mic_count: 0,
            reference: vec![0.0; REFERENCE_D_HISTORY].into_boxed_slice(),
            reference_count: 0,
            lead: None,
            high: None,
            last_end: i64::MIN,
            hann: (0..ESTIMATE_WINDOW)
                .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / ESTIMATE_WINDOW as f64).cos()) as f32)
                .collect(),
            a: vec![Complex::ZERO; ESTIMATE_FFT].into_boxed_slice(),
            b: vec![Complex::ZERO; ESTIMATE_FFT].into_boxed_slice(),
            cross: vec![Complex::ZERO; ESTIMATE_FFT / 2 + 1].into_boxed_slice(),
            windows: 0,
        }
    }

    /// Smoothed (newest reference − newest mic) index, 48 kHz.
    fn lead(&self) -> f64 {
        self.lead.unwrap_or(0.0)
    }

    fn observe_lead(&mut self, lead: i64) {
        let lead = lead as f64;
        let smoothed = match self.lead {
            Some(previous) => 0.99 * previous + 0.01 * lead,
            None => lead,
        };
        self.lead = Some(smoothed);
        let center = (smoothed / DECIMATION as f64).round() as i64;
        let moved = self.high.is_none_or(|high| (center + JITTER_D - high).abs() > JITTER_D / 2);
        if moved {
            self.high = Some(center + JITTER_D);
            self.cross.fill(Complex::ZERO);
            self.windows = 0;
        }
    }

    fn push_mic(&mut self, raw: f32) {
        let index = self.mic_raw_count;
        self.mic_raw[(index as usize) % DECIMATION_TAPS] = raw;
        self.mic_raw_count += 1;
        if index.is_multiple_of(DECIMATION as u64) {
            let mut sum = 0.0;
            for (t, tap) in self.taps.iter().enumerate() {
                if (t as u64) <= index {
                    sum += tap * self.mic_raw[((index - t as u64) as usize) % DECIMATION_TAPS];
                }
            }
            self.mic[(self.mic_count as usize) & (MIC_D_HISTORY - 1)] = sum;
            self.mic_count += 1;
        }
    }

    fn decimate_reference(&mut self, history: &[f32], count: u64) {
        let mask = history.len() - 1;
        while (self.reference_count as u64) * (DECIMATION as u64) < count {
            let index = self.reference_count as u64 * DECIMATION as u64;
            let mut sum = 0.0;
            for (t, tap) in self.taps.iter().enumerate() {
                if (t as u64) <= index && count - (index - t as u64) <= history.len() as u64 {
                    sum += tap * history[((index - t as u64) as usize) & mask];
                }
            }
            self.reference[(self.reference_count as usize) & (REFERENCE_D_HISTORY - 1)] = sum;
            self.reference_count += 1;
        }
    }

    /// At most one new window per call. Returns a delay (reference − mic
    /// index offset, 48 kHz) once the averaged correlation has a clear peak.
    fn estimate(&mut self) -> Option<i64> {
        let high = self.high?;
        let low = high - RANGE_D;
        let end = self.mic_count.min(self.reference_count - high);
        let window = ESTIMATE_WINDOW as i64;
        if end < self.last_end + ESTIMATE_HOP {
            return None;
        }
        self.last_end = end;
        let start = end - window;
        let reference_start = start + low;
        let reference_end = end + high;
        if start < 0
            || start < self.mic_count - MIC_D_HISTORY as i64
            || reference_start < 0
            || reference_start < self.reference_count - REFERENCE_D_HISTORY as i64
        {
            return None;
        }
        let mut power = 0.0f32;
        for (i, slot) in self.b.iter_mut().enumerate() {
            let index = reference_start + i as i64;
            let value =
                if index < reference_end { self.reference[(index as usize) & (REFERENCE_D_HISTORY - 1)] } else { 0.0 };
            power += value * value;
            *slot = Complex { re: value, im: 0.0 };
        }
        if power / ((reference_end - reference_start) as f32) < ESTIMATE_MIN_POWER {
            return None;
        }
        for (i, slot) in self.a.iter_mut().enumerate() {
            let value = if i < ESTIMATE_WINDOW {
                self.mic[((start + i as i64) as usize) & (MIC_D_HISTORY - 1)] * self.hann[i]
            } else {
                0.0
            };
            *slot = Complex { re: value, im: 0.0 };
        }
        self.fft.forward(&mut self.a);
        self.fft.forward(&mut self.b);
        for k in 0..=ESTIMATE_FFT / 2 {
            let now = self.a[k].conj().mul(self.b[k]);
            self.cross[k] = self.cross[k].scale(ESTIMATE_SMOOTHING).add(now.scale(1.0 - ESTIMATE_SMOOTHING));
        }
        self.windows += 1;
        if self.windows < 2 {
            return None;
        }
        // Phase transform: whiten so the room's colour doesn't blur the peak.
        self.a.fill(Complex::ZERO);
        for k in ESTIMATE_LOW_BIN..=ESTIMATE_HIGH_BIN {
            let magnitude = self.cross[k].norm().sqrt();
            if magnitude > 0.0 {
                let white = self.cross[k].scale(1.0 / magnitude);
                self.a[k] = white;
                self.a[ESTIMATE_FFT - k] = white.conj();
            }
        }
        self.fft.inverse(&mut self.a);
        let lags = RANGE_D as usize + 1;
        let mut best = 0;
        let mut peak = 0.0f32;
        let mut energy = 0.0f32;
        for lag in 0..lags {
            let value = self.a[lag].re.abs();
            energy += value * value;
            if value > peak {
                peak = value;
                best = lag;
            }
        }
        let rms = (energy / lags as f32).sqrt();
        if rms <= 0.0 || peak / rms < ESTIMATE_PEAK_RATIO {
            return None;
        }
        // Reflections can rival the direct path; the direct path arrives
        // first, which is the largest offset. Take the latest strong peak.
        for lag in (best + 1..lags - 1).rev() {
            let value = self.a[lag].re.abs();
            if value >= ESTIMATE_FIRST_ARRIVAL * peak
                && value >= self.a[lag - 1].re.abs()
                && value >= self.a[lag + 1].re.abs()
            {
                best = lag;
                peak = value;
                break;
            }
        }
        // Parabolic peak for sub-sample precision.
        let mut fraction = 0.0;
        if best > 0 && best + 1 < lags {
            let (l, c, r) = (self.a[best - 1].re.abs(), peak, self.a[best + 1].re.abs());
            let denominator = l - 2.0 * c + r;
            if denominator.abs() > f32::EPSILON {
                fraction = (0.5 * (l - r) / denominator).clamp(-0.5, 0.5);
            }
        }
        let decimated = (low + best as i64) as f64 + f64::from(fraction);
        Some((decimated * DECIMATION as f64).round() as i64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Complex {
    re: f32,
    im: f32,
}

impl Complex {
    const ZERO: Complex = Complex { re: 0.0, im: 0.0 };

    fn add(self, other: Complex) -> Complex {
        Complex { re: self.re + other.re, im: self.im + other.im }
    }

    fn sub(self, other: Complex) -> Complex {
        Complex { re: self.re - other.re, im: self.im - other.im }
    }

    fn mul(self, other: Complex) -> Complex {
        Complex { re: self.re * other.re - self.im * other.im, im: self.re * other.im + self.im * other.re }
    }

    fn scale(self, by: f32) -> Complex {
        Complex { re: self.re * by, im: self.im * by }
    }

    fn conj(self) -> Complex {
        Complex { re: self.re, im: -self.im }
    }

    /// Squared magnitude.
    fn norm(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
}

/// Radix-2 complex FFT. `forward` is unscaled; the `_real` pair follows
/// Speex's convention (forward scaled by 1/n, inverse unscaled).
struct Fft {
    size: usize,
    twiddles: Box<[Complex]>,
    reversed: Box<[usize]>,
}

impl Fft {
    fn new(size: usize) -> Fft {
        let bits = size.trailing_zeros();
        Fft {
            size,
            twiddles: (0..size / 2)
                .map(|i| {
                    let angle = -2.0 * PI * i as f64 / size as f64;
                    Complex { re: angle.cos() as f32, im: angle.sin() as f32 }
                })
                .collect(),
            reversed: (0..size).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect(),
        }
    }

    fn forward(&self, data: &mut [Complex]) {
        self.transform(data, false);
    }

    /// Inverse, scaled by 1/n.
    fn inverse(&self, data: &mut [Complex]) {
        self.transform(data, true);
        let scale = 1.0 / self.size as f32;
        data.iter_mut().for_each(|c| *c = c.scale(scale));
    }

    fn transform(&self, data: &mut [Complex], inverse: bool) {
        let n = self.size;
        for i in 0..n {
            let j = self.reversed[i];
            if j > i {
                data.swap(i, j);
            }
        }
        let mut length = 2;
        while length <= n {
            let half = length / 2;
            let stride = n / length;
            for start in (0..n).step_by(length) {
                for j in 0..half {
                    let mut twiddle = self.twiddles[j * stride];
                    if inverse {
                        twiddle = twiddle.conj();
                    }
                    let a = data[start + j];
                    let b = data[start + j + half].mul(twiddle);
                    data[start + j] = a.add(b);
                    data[start + j + half] = a.sub(b);
                }
            }
            length *= 2;
        }
    }

    /// Real `time` (n samples) to its first n/2+1 bins, scaled by 1/n.
    fn forward_real(&self, time: &[f32], scratch: &mut [Complex], bins: &mut [Complex]) {
        for (slot, &sample) in scratch.iter_mut().zip(time) {
            *slot = Complex { re: sample, im: 0.0 };
        }
        self.transform(scratch, false);
        let scale = 1.0 / self.size as f32;
        for (bin, value) in bins.iter_mut().zip(scratch.iter()) {
            *bin = value.scale(scale);
        }
    }

    /// Back from n/2+1 bins of a real signal, unscaled.
    fn inverse_real(&self, bins: &[Complex], scratch: &mut [Complex], time: &mut [f32]) {
        let n = self.size;
        scratch[..=n / 2].copy_from_slice(&bins[..=n / 2]);
        for k in 1..n / 2 {
            scratch[n - k] = bins[k].conj();
        }
        self.transform(scratch, true);
        for (sample, value) in time.iter_mut().zip(scratch.iter()) {
            *sample = value.re;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_matches_a_direct_transform() {
        let fft = Fft::new(64);
        let input: Vec<Complex> =
            (0..64).map(|i| Complex { re: ((i * 7) % 11) as f32 - 5.0, im: ((i * 3) % 5) as f32 }).collect();
        let mut fast = input.clone();
        fft.forward(&mut fast);
        for (k, got) in fast.iter().enumerate() {
            let mut want = Complex::ZERO;
            for (n, x) in input.iter().enumerate() {
                let angle = -2.0 * PI * (k * n) as f64 / 64.0;
                want = want.add(x.mul(Complex { re: angle.cos() as f32, im: angle.sin() as f32 }));
            }
            assert!((got.re - want.re).abs() < 1e-3 && (got.im - want.im).abs() < 1e-3, "bin {k}: {got:?} vs {want:?}");
        }
        fft.inverse(&mut fast);
        for (got, want) in fast.iter().zip(&input) {
            assert!((got.re - want.re).abs() < 1e-4 && (got.im - want.im).abs() < 1e-4);
        }
    }

    #[test]
    fn real_transforms_round_trip() {
        let fft = Fft::new(WINDOW);
        let time: Vec<f32> = (0..WINDOW).map(|i| ((i * 37) % 101) as f32 - 50.0).collect();
        let mut scratch = vec![Complex::ZERO; WINDOW];
        let mut bins = vec![Complex::ZERO; BINS];
        let mut back = vec![0.0; WINDOW];
        fft.forward_real(&time, &mut scratch, &mut bins);
        fft.inverse_real(&bins, &mut scratch, &mut back);
        for (a, b) in time.iter().zip(&back) {
            assert!((a - b).abs() < 1e-3, "{a} vs {b}");
        }
    }

    #[test]
    fn filter_shift_moves_the_impulse_response() {
        let mut filter = Filter::new();
        let mut time = vec![0.0; WINDOW];
        time[10] = 1.0;
        let mut scratch = vec![Complex::ZERO; WINDOW];
        let fft = Fft::new(WINDOW);
        fft.forward_real(&time, &mut scratch, &mut filter.w[3 * BINS..4 * BINS]);
        filter.shift(300);
        // Tap 3 * 256 + 10 = 778 moves to 1078 = partition 4, tap 54.
        let mut back = vec![0.0; WINDOW];
        fft.inverse_real(&filter.w[4 * BINS..5 * BINS], &mut scratch, &mut back);
        assert!((back[54] - 1.0).abs() < 1e-3, "{}", back[54]);
        fft.inverse_real(&filter.w[3 * BINS..4 * BINS], &mut scratch, &mut back);
        assert!(back[..BLOCK].iter().all(|v| v.abs() < 1e-3));
    }

    #[test]
    fn resampler_keeps_exact_counts() {
        let mut history = vec![0.0; 1 << 12];
        let mut count = 0;
        let mut resampler = ReferenceResampler::new(44_100);
        let input = vec![0.25f32; 441];
        for _ in 0..100 {
            resampler.push(&input, &mut history, &mut count);
        }
        // 44 100 in → 48 000 out, less the one output waiting on its right neighbour.
        assert_eq!(count, 47_999);
        resampler.skip(44_100, &mut history, &mut count);
        assert_eq!(count, 95_999);
        resampler.push(&input, &mut history, &mut count);
        assert_eq!(count, 96_479);
    }
}
