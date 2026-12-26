//! Sound in and out: the default mic and speaker through cpal, or a WAV file
//! in their place. Opened when the call connects and dropped when it ends.

use crate::media::{FRAME, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use likh_echo::echo::{self, EchoCanceller, RenderTap};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// At most this much mic audio waits to be sent (200 ms); older audio is
/// dropped so the call never lags behind the speaker.
pub(crate) const MIC_BACKLOG: usize = FRAME * 10;
/// What's said while the call is still connecting is kept, up to this much
/// (12 s), and sent once it's up.
const EARLY_BACKLOG: usize = FRAME * 600;
/// Catching up only ever shortens silence, never to less than this (160 ms),
/// and never within 100 ms of the next sound: words keep their soft edges.
const KEPT_SILENCE: usize = 8;
const BEFORE_SOUND: usize = 5;
/// The mic must have two frames queued before sending resumes, which absorbs
/// the device's own timing jitter.
const MIC_PRIME: usize = FRAME * 2;
/// At most this much of the reply waits to be played (2 s).
const PLAYBACK_BACKLOG_SECONDS: usize = 2;

/// Linear resampler that keeps its place between buffers.
pub(crate) struct Resampler {
    step: f64,
    position: f64,
    last: f32,
}

impl Resampler {
    pub(crate) fn new(from: u32, to: u32) -> Resampler {
        Resampler { step: f64::from(from.max(1)) / f64::from(to.max(1)), position: 1.0, last: 0.0 }
    }

    pub(crate) fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.step == 1.0 {
            output.extend_from_slice(input);
            return;
        }
        // Index 0 is the previous buffer's last sample, 1.. this buffer.
        let sample = |index: usize| if index == 0 { self.last } else { input[index - 1] };
        let end = input.len() as f64;
        while self.position < end {
            let index = self.position as usize;
            let fraction = (self.position - index as f64) as f32;
            let a = sample(index);
            let b = sample(index + 1);
            output.push(a + (b - a) * fraction);
            self.position += self.step;
        }
        self.position -= end;
        self.last = input[input.len() - 1];
    }
}

pub(crate) fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0) as i16
}

/// Loudness of 48 kHz samples on a 0..1 scale: -60 dBFS and below is 0, full
/// scale is 1. Matches how loud speech looks, unlike raw RMS.
pub(crate) fn level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let power = samples.iter().map(|&s| (f64::from(s) / 32768.0).powi(2)).sum::<f64>() / samples.len() as f64;
    if power <= 0.0 {
        return 0.0;
    }
    let decibels = 10.0 * power.log10();
    (((decibels + 60.0) / 60.0) as f32).clamp(0.0, 1.0)
}

/// Is there a voice-loud sound in this frame (about -40 dBFS peak)?
pub(crate) fn audible(samples: &[i16]) -> bool {
    samples.iter().any(|&s| s.unsigned_abs() > 450)
}

/// Where the audio the user says comes from.
pub(crate) enum Source {
    Mic {
        _stream: cpal::Stream,
        resampler: Resampler,
        queue: VecDeque<i16>,
        primed: bool,
        pace: Pace,
    },
    /// `LIKH_LIVE_AUDIO`: the recording, sent once from `start`, then silence.
    Recording {
        samples: Vec<i16>,
        position: usize,
        started: bool,
    },
}

/// Mic buffers on their way to the session loop: device rate, mono.
pub(crate) struct MicAudio {
    pub(crate) rate: u32,
    pub(crate) samples: Vec<f32>,
}

/// How far behind the speaker the mic is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Pace {
    /// The call isn't up: everything waits.
    Early,
    /// What was said early is on its way out. Sound below `silence` is skipped
    /// until nothing waits; `quiet` is how many such frames were just sent.
    Behind {
        silence: u16,
        quiet: usize,
    },
    Live,
}

fn peak(samples: impl Iterator<Item = i16>) -> u16 {
    samples.map(i16::unsigned_abs).max().unwrap_or(0)
}

/// The call is up. What in the early audio is only the room? A mic can be
/// quiet and a room loud, so it's judged against this recording itself.
pub(crate) fn begin_catching_up(queue: &mut VecDeque<i16>) -> Pace {
    let mut peaks: Vec<u16> =
        (0..queue.len() / FRAME).map(|n| peak(queue.range(n * FRAME..(n + 1) * FRAME).copied())).collect();
    peaks.sort_unstable();
    let at = |part: usize| peaks.get(peaks.len() * part / 100).copied().unwrap_or(0);
    let (room, loudest) = (at(15), at(95));
    if loudest < room.saturating_mul(3).max(60) {
        // Nobody spoke yet: nothing to catch up on.
        let extra = queue.len().saturating_sub(FRAME * KEPT_SILENCE);
        queue.drain(..extra);
        return Pace::Live;
    }
    // Never below the room itself, or a loud room would never let it catch up.
    let silence = room.saturating_mul(2).min(loudest / 6).max(room + room / 2).max(30);
    Pace::Behind { silence, quiet: KEPT_SILENCE }
}

/// Drop the silence at the front of the queue that nobody would miss.
pub(crate) fn catch_up(queue: &mut VecDeque<i16>, pace: Pace) -> Pace {
    let Pace::Behind { silence, mut quiet } = pace else { return pace };
    loop {
        if queue.len() < FRAME * (BEFORE_SOUND + 1) {
            return Pace::Live;
        }
        if peak(queue.range(..FRAME).copied()) > silence {
            return Pace::Behind { silence, quiet: 0 };
        }
        if quiet < KEPT_SILENCE || peak(queue.range(..FRAME * (BEFORE_SOUND + 1)).copied()) > silence {
            quiet += 1;
            return Pace::Behind { silence, quiet };
        }
        queue.drain(..FRAME);
    }
}

impl Source {
    pub(crate) fn recording(path: &Path) -> Result<Source, String> {
        let (rate, mono) = read_wav(path)?;
        let mut resampled = Vec::with_capacity(mono.len() * RATE as usize / rate.max(1) as usize + 1);
        Resampler::new(rate, RATE).process(&mono, &mut resampled);
        Ok(Source::Recording { samples: resampled.into_iter().map(to_i16).collect(), position: 0, started: false })
    }

    /// The selected or default input. Its buffers arrive through `deliver`; `lost` hears
    /// if the device goes away.
    pub(crate) fn mic(
        deliver: Sender<MicAudio>,
        lost: Sender<String>,
        selected: Option<&str>,
    ) -> Result<Source, String> {
        let host = cpal::default_host();
        let device = if let Some(selected) = selected {
            host.input_devices()
                .map_err(|_| "Cannot list microphones.")?
                .find(|d| d.id().is_ok_and(|id| id.to_string() == selected))
                .ok_or("Your selected mic is missing. Pick another in Dictation.")?
        } else {
            host.default_input_device().ok_or("No microphone is connected.")?
        };
        let supported =
            device.default_input_config().map_err(|error| device_reason("microphone", &error.to_string()))?;
        let config = supported.config();
        let rate = config.sample_rate;
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&device, config, deliver, lost),
            SampleFormat::I16 => build_input::<i16>(&device, config, deliver, lost),
            SampleFormat::U16 => build_input::<u16>(&device, config, deliver, lost),
            SampleFormat::I32 => build_input::<i32>(&device, config, deliver, lost),
            other => return Err(format!("The microphone uses a sample format Live can't read ({other:?}).")),
        }?;
        stream.play().map_err(|error| device_reason("microphone", &error.to_string()))?;
        Ok(Source::Mic {
            _stream: stream,
            resampler: Resampler::new(rate, RATE),
            queue: VecDeque::new(),
            primed: false,
            pace: Pace::Early,
        })
    }

    /// The call is up: start sending, what was said early first.
    pub(crate) fn go_live(&mut self) {
        if let Source::Mic { queue, pace, .. } = self
            && *pace == Pace::Early
        {
            *pace = begin_catching_up(queue);
        }
    }

    /// Muted: what's waiting is never sent.
    pub(crate) fn forget(&mut self) {
        if let Source::Mic { queue, .. } = self {
            queue.clear();
        }
    }

    /// Mic audio from the device thread, resampled to 48 kHz, cleaned of the
    /// speaker's echo and queued.
    pub(crate) fn push(&mut self, audio: &MicAudio, scratch: &mut Vec<f32>, echo: Option<&mut EchoCanceller>) {
        let Source::Mic { resampler, queue, pace, .. } = self else { return };
        let limit = if *pace == Pace::Live { MIC_BACKLOG } else { EARLY_BACKLOG };
        queue_mic(resampler, queue, audio, scratch, echo, limit);
    }

    /// Starts the recording (no effect on a mic).
    pub(crate) fn begin(&mut self) {
        if let Source::Recording { started, .. } = self {
            *started = true;
        }
    }

    /// The next 20 ms to send. Silence when nothing is ready yet.
    pub(crate) fn next_frame(&mut self, frame: &mut [i16; FRAME]) {
        frame.fill(0);
        match self {
            Source::Mic { queue, primed, pace, .. } => {
                if *pace == Pace::Early {
                    return;
                }
                *pace = catch_up(queue, *pace);
                if !*primed && queue.len() >= MIC_PRIME {
                    *primed = true;
                }
                if *primed && queue.len() >= FRAME {
                    for (slot, sample) in frame.iter_mut().zip(queue.drain(..FRAME)) {
                        *slot = sample;
                    }
                } else {
                    *primed = false;
                }
            }
            Source::Recording { samples, position, started } => {
                if *started && *position < samples.len() {
                    let take = FRAME.min(samples.len() - *position);
                    frame[..take].copy_from_slice(&samples[*position..*position + take]);
                    *position += take;
                }
            }
        }
    }
}

/// Apart from `Source::push` so a test can feed it without a device.
pub(crate) fn queue_mic(
    resampler: &mut Resampler,
    queue: &mut VecDeque<i16>,
    audio: &MicAudio,
    scratch: &mut Vec<f32>,
    echo: Option<&mut EchoCanceller>,
    limit: usize,
) {
    if resampler.step != f64::from(audio.rate) / f64::from(RATE) {
        *resampler = Resampler::new(audio.rate, RATE);
    }
    scratch.clear();
    resampler.process(&audio.samples, scratch);
    // Every captured sample goes through exactly once, before any is dropped
    // below or padded in `next_frame`: the canceller lines the mic up with
    // the speaker by counting samples.
    if let Some(echo) = echo {
        echo.process(scratch);
    }
    queue.extend(scratch.iter().map(|&s| to_i16(s)));
    let excess = queue.len().saturating_sub(limit);
    queue.drain(..excess);
}

fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    deliver: Sender<MicAudio>,
    lost: Sender<String>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let rate = config.sample_rate;
    let channels = usize::from(config.channels.max(1));
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                let samples = data
                    .chunks(channels)
                    .map(|frame| frame.iter().map(|sample| sample.to_sample::<f32>()).sum::<f32>() / channels as f32)
                    .collect();
                let _ = deliver.send(MicAudio { rate, samples });
            },
            move |error: cpal::Error| {
                if matches!(error.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated) {
                    let _ = lost.send("The microphone was disconnected.".into());
                }
            },
            None,
        )
        .map_err(|error| device_reason("microphone", &error.to_string()))
}

/// The reply waiting to be played, at the device's rate, mono. Shared with the
/// device's callback; the session clears it when the user interrupts.
#[derive(Clone, Default)]
pub(crate) struct Playback(Arc<Mutex<VecDeque<f32>>>);

impl Playback {
    pub(crate) fn queue(&self, samples: &[f32], rate: u32) {
        if let Ok(mut queue) = self.0.lock() {
            queue.extend(samples.iter().copied());
            let excess = queue.len().saturating_sub(rate as usize * PLAYBACK_BACKLOG_SECONDS);
            queue.drain(..excess);
        }
    }

    /// Drops everything not yet played. Returns whether anything was dropped.
    pub(crate) fn interrupt(&self) -> bool {
        self.0.lock().map(|mut queue| !std::mem::take(&mut *queue).is_empty()).unwrap_or(false)
    }

    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.0.lock().map(|queue| queue.len()).unwrap_or(0)
    }

    /// Fills one device buffer; silence where the reply has run out. The tap
    /// hears every sample handed to the device, silence too, so the echo
    /// canceller's picture of what was played has no gaps.
    pub(crate) fn fill<T: SizedSample + FromSample<f32>>(&self, data: &mut [T], channels: usize, tap: &mut RenderTap) {
        let mut queue = self.0.lock().ok();
        for frame in data.chunks_mut(channels) {
            let sample = queue.as_mut().and_then(|queue| queue.pop_front()).unwrap_or(0.0);
            tap.push_sample(sample);
            frame.fill(T::from_sample(sample));
        }
    }
}

/// Where the reply goes.
pub(crate) enum Sink {
    Speaker {
        _stream: cpal::Stream,
        playback: Playback,
        rate: u32,
        resampler: Resampler,
        scratch: Vec<f32>,
    },
    /// With `LIKH_LIVE_AUDIO`: counted, never played.
    Nowhere,
}

impl Sink {
    /// The default output, and the canceller that takes what it plays back
    /// out of the mic.
    pub(crate) fn speaker(lost: Sender<String>) -> Result<(Sink, EchoCanceller), String> {
        let device = cpal::default_host().default_output_device().ok_or("No speaker is connected.")?;
        let supported = device.default_output_config().map_err(|error| device_reason("speaker", &error.to_string()))?;
        let config = supported.config();
        let rate = config.sample_rate;
        let playback = Playback::default();
        let (tap, echo) = echo::pair(rate);
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_output::<f32>(&device, config, playback.clone(), tap, lost),
            SampleFormat::I16 => build_output::<i16>(&device, config, playback.clone(), tap, lost),
            SampleFormat::U16 => build_output::<u16>(&device, config, playback.clone(), tap, lost),
            SampleFormat::I32 => build_output::<i32>(&device, config, playback.clone(), tap, lost),
            other => return Err(format!("The speaker uses a sample format Live can't play ({other:?}).")),
        }?;
        stream.play().map_err(|error| device_reason("speaker", &error.to_string()))?;
        let sink = Sink::Speaker {
            _stream: stream,
            playback,
            rate,
            resampler: Resampler::new(RATE, rate),
            scratch: Vec::new(),
        };
        Ok((sink, echo))
    }

    /// Queues one decoded 48 kHz frame of the reply.
    pub(crate) fn play(&mut self, frame: &[i16]) {
        if let Sink::Speaker { playback, rate, resampler, scratch, .. } = self {
            let input: Vec<f32> = frame.iter().map(|&s| f32::from(s) / 32768.0).collect();
            scratch.clear();
            resampler.process(&input, scratch);
            playback.queue(scratch, *rate);
        }
    }

    /// Stops the reply now. Returns whether any of it was still waiting.
    pub(crate) fn interrupt(&mut self) -> bool {
        match self {
            Sink::Speaker { playback, .. } => playback.interrupt(),
            Sink::Nowhere => false,
        }
    }
}

fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    playback: Playback,
    mut tap: RenderTap,
    lost: Sender<String>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _| playback.fill(data, channels, &mut tap),
            move |error: cpal::Error| {
                if matches!(error.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated) {
                    let _ = lost.send("The speaker was disconnected.".into());
                }
            },
            None,
        )
        .map_err(|error| device_reason("speaker", &error.to_string()))
}

/// A device error in words people can act on; CoreAudio's raw codes aren't.
fn device_reason(device: &str, error: &str) -> String {
    if error.contains("OSStatus") || error.trim().is_empty() {
        format!("The {device} didn't open. Check it's connected and that likh may use it.")
    } else {
        format!("The {device} didn't open: {}", error.chars().take(120).collect::<String>())
    }
}

pub(crate) fn read_wav(path: &Path) -> Result<(u32, Vec<f32>), String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|_| format!("Can't read the WAV file {}.", path.display()))?;
    let spec = reader.spec();
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            reader.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 / scale).collect()
        }
    };
    let channels = usize::from(spec.channels.max(1));
    let mono = interleaved.chunks(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect();
    Ok((spec.sample_rate, mono))
}
