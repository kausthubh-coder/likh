# likh-echo

Speaker echo control for likh Live, in one std-only Rust file: `src/echo.rs`.
It removes the assistant's own voice from the mic so a call through speakers
stays two-way. The user can talk over a reply (barge-in) and the reply doesn't
interrupt itself. It is not a half-duplex mute: the mic is never ducked
because the speaker is playing.

Everything below was measured on simulated calls, not on a real speaker and
mic. See "Not proven yet".

## How it works

1. **Tap what is really played.** `RenderTap` sits in the speaker callback and
   records every mono sample handed to the device, silence included. It is a
   lock-free ring with no allocation. Queue depth, underruns and
   `Playback::interrupt` can't break the timeline, because the tap sees exactly
   what the device got.
2. **Find the delay.** GCC-PHAT runs on 8 kHz copies of mic and reference and
   searches 0 to 500 ms. It locks once three estimates in a row agree, taking
   the earliest strong peak (the direct path, not a reflection). If what it
   locked on never behaves like an echo for 3 s, it lets go and the mic passes
   through untouched.
3. **Follow clock drift.** A line fitted through the delay estimates gives the
   drift between the two device clocks. The reference is then read that much
   faster or slower, with cubic interpolation. Leftover slide shows up in the
   filter's own taps, and past 1 ms the filter is shifted (not reset).
4. **Cancel.** An MDF adaptive filter (Speex's partitioned frequency-domain
   design: 22 × 256-sample partitions, 117 ms) does the work. Valin's
   residual-echo learning rate slows adaptation by itself during double-talk,
   and a foreground/background pair backs out divergence. A sudden speaker
   volume change is followed by scaling the filter. Blocks whose reference
   was lost in a session stall don't train it.
5. **Post-filter.** A mild per-bin Wiener-style gain (sqrt-Hann WOLA) is
   driven by the filter's echo estimate and leak, and floored at -20 dB so the
   user's words survive double-talk.

Fixed latency: 511 samples (10.6 ms). With no echo found, the output equals
the input delayed by that, bit for bit up to FFT rounding (about -140 dB).

## Why not the OS's voice processing

macOS (VoiceProcessingIO) and Windows (communications-mode capture, the Voice
Capture DSP) both have AEC. Neither is reachable through cpal: I checked the
cpal 0.18.2 source and it has no voice-processing or communications option.
Using either would mean owning device I/O through raw CoreAudio/WASAPI FFI.
That is `unsafe` outside likh's two allowed files, and it would replace the
cpal paths the session already has. It's worth revisiting if quality on real
devices falls short.

## API

```rust
let (mut tap, mut canceller) = echo::pair(speaker_rate);   // per call
tap.push_sample(mono);          // speaker callback, every sample handed out
canceller.process(&mut mic48k); // session thread, every captured mic sample, in place
canceller.stats();              // EchoStats { locked, delay_ms, drift_ppm, erle_db, leak, ... }
```

- `pair(output_rate)`: `output_rate` is the speaker device's rate. The tap
  holds 1.37 s of audio (65 536 samples at 48 kHz), and the canceller resamples it to 48 kHz itself.
- `RenderTap::push(&[f32])` / `push_sample(f32)`: mono, at the device rate,
  in play order. Wait-free and no allocation; it costs one fence and two
  atomic stores per push plus one store per sample.
- `EchoCanceller::process(&mut [f32])`: 48 kHz mono, any length, in place.
  The output lags the input by `LATENCY` (511) samples. It never allocates or
  locks (`tests/no_alloc.rs` proves zero allocations over 20 s). Work is
  linear in length, plus at most one delay estimate per call (three
  8192-point FFTs) and rarely one filter move.

## Integrating into likh-voice

Copy `src/echo.rs` to `likh-voice/src/echo.rs` and add `mod echo;`. It uses
edition 2024 let-chains. It has no `unsafe`, `unwrap` or `todo!` and passes
clippy with likh's `all = deny` lints.

1. **Speaker side (`audio.rs`).** Make the pair in `Sink::speaker`, once the
   device rate is known: `let (tap, echo) = echo::pair(rate);`. Move `tap`
   into the output callback in `build_output` and push the mono sample in
   `Playback::fill` before it's copied to the channels:

   ```rust
   fn fill<T: SizedSample + FromSample<f32>>(&self, data: &mut [T], channels: usize, tap: &mut RenderTap) {
       let mut queue = self.0.lock().ok();
       for frame in data.chunks_mut(channels) {
           let sample = queue.as_mut().and_then(|queue| queue.pop_front()).unwrap_or(0.0);
           tap.push_sample(sample);  // silence too: the timeline must stay whole
           frame.fill(T::from_sample(sample));
       }
   }
   // build_output: move |data: &mut [T], _| playback.fill(data, channels, &mut tap)
   ```

   Return `echo` from `Sink::speaker` (for example `Ok((sink, echo))`).

2. **Mic side (`audio.rs`, `Source::push`).** Clean right after resampling to
   48 kHz and before the samples are queued, trimmed or padded. Every captured
   sample must go through exactly once:

   ```rust
   scratch.clear();
   resampler.process(&audio.samples, scratch);
   if let Some(echo) = echo { echo.process(scratch); }   // new
   queue.extend(scratch.iter().map(|&s| to_i16(s)));
   let excess = queue.len().saturating_sub(MIC_BACKLOG);
   queue.drain(..excess);
   ```

   Don't call it in `next_frame` or `send_due_audio`. Those insert silence
   (`primed`) and drop backlog, which would break the mic's timeline.

3. **Session (`session.rs`).** In `open_devices` the source opens before the
   sink. Either open the sink first and pass `echo` into `Source::mic`, or
   keep `echo: Option<EchoCanceller>` on `Session` and hand it to
   `source.push(&audio, &mut self.scratch, self.echo.as_mut())`.
   `LIKH_LIVE_AUDIO` (`Sink::Nowhere`) gets no canceller: nothing is played,
   so there is nothing to cancel. Make a new pair whenever the devices reopen.

4. **Nothing else changes.** Mute, `interrupt_reply`, `audible`, levels and
   `last_activity` all see the cleaned mic. The server's own VAD then hears
   the user, not the reply.

5. **Diagnostics.** Log `canceller.stats()` once a second or into `qa` counts:
   `locked`, `delay_ms`, `drift_ppm`, `erle_db`, `reference_lost`,
   `reference_late`. `locked == false` while the assistant talks through
   speakers means the canceller never found the echo.

6. **Build profile.** A debug build costs about 15 times more (below). If
   likh-voice runs unoptimised in `bun run dev`, add
   `[profile.dev.package.likh-voice] opt-level = 2` (or `likh`, whichever
   crate holds `echo.rs`) to the workspace root `Cargo.toml`.

The existing mic callback allocates a `Vec` per buffer (`build_input`). This
module doesn't change that and doesn't need it changed.

## Proof

`CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 cargo test --release -- --nocapture`
runs 18 tests: 4 unit, 13 simulated calls, 1 allocation test. All pass, and
`cargo clippy --release --all-targets` is clean.

The simulated calls (`tests/support/mod.rs`, all seeded and deterministic):

- **Voices.** Band-limited (80 Hz to 7 kHz) synthetic speech: a glottal pulse
  train with pitch contour and jitter through three gliding formants, with
  fricatives and phrase pauses. Three voices: low (105 Hz), high (210 Hz),
  child (290 Hz). The assistant speaks at -20 dBFS and the user at -26 dBFS.
- **Room.** Direct path, eight early reflections and an exponential tail
  (RT60 250 ms, 150 ms long, so part of it lies beyond the filter). Echo is
  about -26 dBFS at the mic, and pinkish noise -65 dBFS.
- **Devices.** The speaker callback taps 10 ms ahead and the sound comes out
  20 ms later. The mic delivers 10 ms buffers 12 ms late plus up to 4 ms of
  random jitter. The tap and `process` are interleaved in the order the
  session would see them.
- **Timeline.** Assistant alone 0.5–12 s, user alone 12–16 s, both 16–26 s,
  assistant alone 26–30 s.

ERLE below is mic over output, counted over 20 ms frames where echo is above
-50 dBFS. "Kept" is the least-squares gain of the output onto the user's
signal, where 0 dB means untouched.

| Scenario | Result |
|---|---|
| Low assistant, high user | ERLE 4 dB at 2–3 s, 28 dB at 6–12 s, 36 dB after double-talk. User alone: error -140 dB. Double-talk: user kept -0.7 dB (worst second -2.1), echo 12 dB under the user |
| Other voice pairs (high/child, child/low, high/high, low/low) | ERLE 6–12 s: 22 to 29 dB. After double-talk: 20 to 31 dB. User kept -0.1 to -0.6 dB. Echo during double-talk: 7 dB (low/low, same voice) to 19 dB under the user |
| Barge-in (echo 1 dB over the user) | 20 ms frames the session's `audible()` calls voice while only the assistant talks: 81% raw, 1% cleaned. While the user talks: 38% cleaned, same as the user alone. First frame after the user starts is detected. User kept -0.2 dB |
| Clock drift 200 ppm over 60 s | Drift read as -202 ppm by 10 s, -198 to -200 ppm after. ERLE 10 dB at 6–12 s, 21 dB at 24–30 s, 26 dB at 50–60 s |
| Speaker at 44.1 kHz | ERLE 25 dB at 6–12 s. User alone: error -140 dB |
| 250 ms speaker latency, 21 ms buffers, 15 ms jitter | Delay found (300 ms). ERLE 22 dB at 6–12 s. No late reference |
| Volume +6 dB at 10 s, then -16 dB at 20 s | ERLE 17 dB in the second after +6, 27 dB after. -3.7 dB in the second after -16 (filter too loud), 15 dB at 21–24 s, 28 dB at 26–30 s |
| Pink noise (-45 dBFS) and gated chord tones (-35 dBFS) in the room | Kept -0.4 dB while the assistant talks, 0.0 dB after. Echo removed by 17 dB |
| Driven speaker (tanh) | ERLE 20 dB at 6–12 s (nonlinear echo a linear filter can't model) |
| 2 s session stall at 8 s (tap overflows) | 30 944 reference samples lost. ERLE 11 dB at 6–8 s, 30 dB at 10.5–12 s. No realignment |
| Negative control: headphones (no echo) | Never locks. Output equals mic to -69 dB |
| Negative control: wrong reference | Never locks. Output/mic 0.00 dB, user kept +0.03 dB. Proves it doesn't duck the mic while the speaker plays |
| Negative control: metrics on the raw mic | ERLE < 0.5 dB and no echo reduction, so the numbers above come from the canceller |

The thresholds in `tests/echo.rs` were set from these runs, with margin, as
regression guards. Some constants were tuned on these same simulations
(`RER_WEIGHT_LEAK` 0.4 rather than Speex's 0.7, about twice as fast to
converge; post-filter over-subtraction 2, floor -20 dB). Expect real rooms to
differ.

## Cost

`cargo run --release --example bench` processes a 60 s two-way call in 10 ms
calls, the way the session feeds it. Measured on this Mac mini (aarch64) with
a load average of 2.6 from other work:

| Build | `process` | Per 10 ms call | `push` per 10 ms |
|---|---|---|---|
| release | 1.08% of one core (median of 5 runs, range 1.08–1.09%) | p50 92 µs, p99 266 µs, max 367 µs | 0.18 µs |
| debug | 16.7% of one core (median of 5) | p50 1.4 ms, p99 3.9 ms, max 4.8 ms | 3.2 µs |

The limiter is the FFTs: 9 complex 512-point FFTs per 256-sample block, with
real input fed to a complex FFT, which wastes half. The occasional 8192-point
delay estimate makes the p99. A real-input FFT would roughly halve the cost
if it ever matters. Windows and x86 were not measured. All memory is
allocated once in `pair`; its size was not measured.

## Not proven yet

- **Real devices.** No real speaker, mic, room or driver was used. Real
  speakers distort, Windows "audio enhancements" and macOS spatial audio may
  change the played signal after the tap, and real mics have AGC. Run it on
  a laptop through speakers before relying on it.
- **The first seconds.** The canceller needs about 1–2 s of the assistant
  talking to lock, then a few more seconds to converge (ERLE only 1–13 dB at
  2–3 s). During the first reply of a call, some echo reaches the server. If
  its VAD hears that, the first reply may still cut itself off. Keeping the
  learned filter across calls on the same devices would fix this; it isn't
  built.
- **Same-voice double-talk.** When the user and the assistant sound alike and
  talk at once, only about 7 dB of echo comes off during the overlap. The
  user's words are kept (-0.2 dB), but the server hears more of the reply
  than in other cases.
- **Volume drops.** For about a second after the speaker volume is turned
  down sharply, the output carries more echo than the raw mic would.
- **Limits.** Delays over 500 ms are not searched. Drift beyond 1000 ppm is
  clamped. A device switch mid-call re-locks only after 3 s of failing.
- **Server VAD.** The barge-in check uses likh's own `audible()` threshold,
  not OpenAI's server VAD, whose sensitivity is unknown here.

## Files

- `src/echo.rs`: the module, the only file to copy.
- `src/lib.rs`: `pub mod echo;`.
- `tests/echo.rs`: simulated-call scenarios and negative controls.
- `tests/no_alloc.rs`: counting allocator proving `push` and `process` never
  allocate.
- `tests/support/mod.rs`: synthetic voices, room, noise, device timing, and
  metrics.
- `examples/bench.rs`: cost benchmark.
