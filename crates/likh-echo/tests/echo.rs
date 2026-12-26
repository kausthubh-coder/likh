//! The echo canceller in simulated calls: synthetic voices through a
//! simulated room and two device clocks, driven the way the session drives
//! it (tap from the speaker callback, `process` on every mic buffer).
//!
//! These prove the algorithm on known signals. They say nothing about a real
//! laptop's speaker, mic or drivers; see README for what is still unproven.
//! Run with `--nocapture` to see the measured numbers.

mod support;

use likh_echo::echo::{self, LATENCY};
use support::*;

fn seconds(s: f64) -> usize {
    (s * RATE as f64) as usize
}

/// The standard timeline: the assistant talks alone (0.5–12 s), the user
/// alone (12–16 s), both at once (16–26 s), the assistant alone again (26–30 s).
fn conversation(far: Voice, near: Voice, seed: u64) -> Call {
    let total = 30.0;
    let far_speech = gate(&speech(far, total, RATE, -20.0, seed), &[(0.5, 12.0), (16.0, 30.0)]);
    let near_speech = gate(&speech(near, total, RATE, -26.0, seed + 1), &[(12.0, 26.0)]);
    Call::standard(far_speech, near_speech, seed + 2)
}

fn report(name: &str, outcome: &Outcome) {
    println!(
        "{name}: ERLE 2-3s {:.1} dB, 6-12s {:.1} dB, after double-talk {:.1} dB | user alone: kept {:.2} dB, \
         error {:.1} dB | double-talk (echo/user {:.1} dB): user kept {:.2} dB, worst second {:.2} dB, \
         echo left {:.1} dB under user | locked by {:?} s | {:?}",
        outcome.erle(2.0, 3.0),
        outcome.erle(6.0, 12.0),
        outcome.erle(26.5, 30.0),
        outcome.near_kept(12.5, 15.5),
        outcome.residual(12.5, 15.5),
        outcome.echo_to_near(16.5, 25.5),
        outcome.near_kept(16.5, 25.5),
        worst_second_kept(outcome, 16, 26),
        -outcome.residual(16.5, 25.5),
        outcome.locked_at(),
        outcome.stats,
    );
}

fn worst_second_kept(outcome: &Outcome, from: usize, to: usize) -> f64 {
    (from..to).map(|t| outcome.near_kept(t as f64, t as f64 + 1.0)).fold(f64::MAX, f64::min)
}

#[test]
fn removes_the_echo_and_keeps_the_user() {
    let outcome = conversation(LOW, HIGH, 10).run();
    report("low assistant, high user", &outcome);
    assert!(outcome.stats.locked);
    assert!((outcome.stats.delay_ms - 40.0).abs() < 3.0, "delay {}", outcome.stats.delay_ms);
    assert!(outcome.erle(6.0, 12.0) > 25.0);
    // The user alone comes through untouched (only delayed by LATENCY).
    assert!(outcome.residual(12.5, 15.5) < -60.0);
    // Talking over the assistant: the user's words stay, the echo goes.
    assert!(outcome.near_kept(16.5, 25.5) > -1.0);
    assert!(worst_second_kept(&outcome, 16, 26) > -3.0);
    assert!(outcome.residual(16.5, 25.5) < outcome.echo_to_near(16.5, 25.5) - 12.0);
    // Double-talk didn't wreck the filter.
    assert!(outcome.erle(26.5, 30.0) > 25.0);
    // Negative control: the same measure on the raw mic finds no reduction,
    // so the numbers above come from the canceller.
    let raw = Outcome { out: outcome.mic.clone(), ..outcome };
    assert!(raw.erle(6.0, 12.0).abs() < 0.5);
    assert!(raw.residual(16.5, 25.5) > raw.echo_to_near(16.5, 25.5) - 1.0);
}

#[test]
fn works_for_different_voices() {
    for (far, near, seed) in [(HIGH, CHILD, 20), (CHILD, LOW, 30), (HIGH, HIGH, 40), (LOW, LOW, 50)] {
        let outcome = conversation(far, near, seed).run();
        report(&format!("{} assistant, {} user", far.name, near.name), &outcome);
        assert!(outcome.erle(6.0, 12.0) > 18.0, "{} / {}", far.name, near.name);
        assert!(outcome.near_kept(16.5, 25.5) > -1.5, "{} / {}", far.name, near.name);
        assert!(outcome.residual(12.5, 15.5) < -60.0);
        assert!(outcome.erle(26.5, 30.0) > 18.0, "{} / {}", far.name, near.name);
    }
}

#[test]
fn the_user_can_interrupt() {
    // The assistant talks for 20 s, loud in the room (echo about 5 dB over
    // the user); the user cuts in at 10 s for 3 s.
    let far = gate(&speech(LOW, 20.0, RATE, -20.0, 60), &[(0.3, 20.0)]);
    let near = gate(&speech(HIGH, 20.0, RATE, -32.0, 61), &[(10.0, 13.0)]);
    let outcome = Call::standard(far, near, 62).run();
    let echo_alone_mic = Outcome::audible_frames(&outcome.mic, 4.0, 10.0);
    let echo_alone_out = Outcome::audible_frames(&outcome.out, 4.0, 10.0);
    // The user's own frames (between syllables some are quiet anyway).
    let user_alone = Outcome::audible_frames(&outcome.near, 10.05, 13.0);
    let user_out = Outcome::audible_frames(&outcome.out, 10.05, 13.0);
    // First 20 ms frame after the user starts that the session would call voice.
    let onset = outcome.out[seconds(10.0)..]
        .chunks(960)
        .position(|frame| frame.iter().any(|&s| (s * 32767.0).abs() > 450.0))
        .map(|frames| frames as f64 * 20.0);
    println!(
        "barge-in: echo/user {:.1} dB; frames called voice while only the assistant talks: mic {:.0}%, cleaned \
         {:.0}%; while the user talks: cleaned {:.0}% (user alone {:.0}%); user heard after {onset:?} ms; user \
         kept {:.2} dB",
        outcome.echo_to_near(10.0, 13.0),
        echo_alone_mic * 100.0,
        echo_alone_out * 100.0,
        user_out * 100.0,
        user_alone * 100.0,
        outcome.near_kept(10.0, 13.0),
    );
    // Negative control: without the canceller the assistant's own voice
    // reads as the user talking almost all the time.
    assert!(echo_alone_mic > 0.6);
    assert!(echo_alone_out < 0.05);
    assert!(user_out > 0.9 * user_alone);
    assert!(onset.is_some_and(|ms| ms <= 60.0));
    assert!(outcome.near_kept(10.0, 13.0) > -2.0);
}

#[test]
fn follows_clock_drift() {
    // Mic and speaker on separate clocks 200 ppm apart: the echo slides
    // 12 ms over the minute.
    let total = 60.0;
    let far = gate(&speech(HIGH, total, RATE, -20.0, 70), &[(0.5, 60.0)]);
    let near = gate(&speech(LOW, total, RATE, -26.0, 71), &[(30.0, 34.0)]);
    let mut call = Call::standard(far, near, 72);
    call.drift_ppm = 200.0;
    let outcome = call.run();
    println!(
        "drift 200 ppm: ERLE 6-12s {:.1} dB, 24-30s {:.1} dB, 50-60s {:.1} dB, double-talk kept {:.2} dB | drift \
         read {:?} | {:?}",
        outcome.erle(6.0, 12.0),
        outcome.erle(24.0, 30.0),
        outcome.erle(50.0, 60.0),
        outcome.near_kept(30.5, 33.5),
        outcome.timeline.iter().step_by(5).map(|s| s.drift_ppm.round()).collect::<Vec<_>>(),
        outcome.stats
    );
    // The mic runs fast here, so the speaker reads as 200 ppm slow.
    assert!((outcome.stats.drift_ppm + 200.0).abs() < 10.0, "{:?}", outcome.stats);
    assert!(outcome.erle(24.0, 30.0) > 15.0);
    assert!(outcome.erle(50.0, 60.0) > 20.0);
    assert!(outcome.near_kept(30.5, 33.5) > -1.5);
}

#[test]
fn speaker_at_44100() {
    let total = 30.0;
    let far = gate_at(&speech(LOW, total, 44_100, -20.0, 80), 44_100, &[(0.5, 12.0), (16.0, 30.0)]);
    let near = gate(&speech(HIGH, total, RATE, -26.0, 81), &[(12.0, 26.0)]);
    let mut call = Call::standard(far, near, 82);
    call.output_rate = 44_100;
    call.room = scaled(room(44_100, 0.25, 0.15, 83), -6.0);
    call.output_buffer = 441;
    let outcome = call.run();
    report("speaker at 44.1 kHz", &outcome);
    assert!(outcome.erle(6.0, 12.0) > 18.0);
    assert!(outcome.near_kept(16.5, 25.5) > -1.5);
    assert!(outcome.residual(12.5, 15.5) < -60.0);
}

#[test]
fn long_and_uneven_delay() {
    // Bluetooth-like: 250 ms speaker latency, big uneven buffers.
    let mut call = conversation(HIGH, LOW, 90);
    call.output_latency = 0.25;
    call.output_buffer = 1024;
    call.input_buffer = 1024;
    call.input_latency = 0.03;
    call.jitter = 0.015;
    let outcome = call.run();
    report("250 ms speaker latency, 21 ms buffers, 15 ms jitter", &outcome);
    assert!(outcome.stats.delay_ms > 250.0 && outcome.stats.delay_ms < 330.0, "{:?}", outcome.stats);
    assert!(outcome.erle(6.0, 12.0) > 18.0);
    assert!(outcome.near_kept(16.5, 25.5) > -1.5);
    assert_eq!(outcome.stats.reference_late, 0);
}

#[test]
fn volume_changes() {
    let total = 30.0;
    let far = gate(&speech(LOW, total, RATE, -20.0, 100), &[(0.5, 30.0)]);
    let near = vec![0.0; seconds(total)];
    let mut call = Call::standard(far, near, 101);
    call.echo_gain = vec![(0.0, 1.0), (10.0, 2.0), (20.0, 0.3)];
    let outcome = call.run();
    println!(
        "volume +6 dB at 10 s, -16 dB at 20 s: ERLE 6-10s {:.1}, 10-11s {:.1}, 11-14s {:.1}, 20-21s {:.1}, \
         21-24s {:.1}, 26-30s {:.1} dB | {:?}",
        outcome.erle(6.0, 10.0),
        outcome.erle(10.0, 11.0),
        outcome.erle(11.0, 14.0),
        outcome.erle(20.0, 21.0),
        outcome.erle(21.0, 24.0),
        outcome.erle(26.0, 30.0),
        outcome.stats
    );
    assert!(outcome.erle(11.0, 14.0) > 18.0);
    assert!(outcome.erle(21.0, 24.0) > 15.0);
    assert!(outcome.erle(26.0, 30.0) > 20.0);
}

#[test]
fn room_sound_and_noise_pass_through() {
    // No one talks, but a fan (-45 dBFS) and music from another device
    // (-35 dBFS) play in the room while the assistant talks.
    let total = 30.0;
    let far = gate(&speech(HIGH, total, RATE, -20.0, 110), &[(0.5, 20.0)]);
    let near = room_sound(seconds(total), -35.0);
    let mut call = Call::standard(far, near, 111);
    call.noise = noise(seconds(total), -45.0, 112);
    let outcome = call.run();
    println!(
        "room sound: kept while the assistant talks {:.2} dB, after {:.2} dB; echo left 8-20s {:.1} dB | {:?}",
        outcome.near_kept(8.0, 20.0),
        outcome.near_kept(21.0, 29.0),
        outcome.echo_left(8.0, 20.0),
        outcome.stats
    );
    assert!(outcome.near_kept(8.0, 20.0) > -1.5);
    assert!(outcome.near_kept(21.0, 29.0) > -0.5);
    assert!(outcome.echo_left(8.0, 20.0) < -15.0);
}

#[test]
fn speaker_distortion() {
    let mut call = conversation(LOW, HIGH, 120);
    call.distortion = 2.5;
    let outcome = call.run();
    report("driven speaker (tanh)", &outcome);
    assert!(outcome.erle(6.0, 12.0) > 15.0);
    assert!(outcome.near_kept(16.5, 25.5) > -2.0);
}

#[test]
fn recovers_from_a_session_stall() {
    // The session thread stalls 2 s at 8 s: the speaker keeps playing and
    // the tap overflows. The timeline must survive.
    let mut call = conversation(LOW, HIGH, 130);
    call.stall = Some((8.0, 2.0));
    let outcome = call.run();
    println!(
        "stall: ERLE 6-8s {:.1} dB, 10.5-12s {:.1} dB, after double-talk {:.1} dB | {:?}",
        outcome.erle(6.0, 8.0),
        outcome.erle(10.5, 12.0),
        outcome.erle(26.5, 30.0),
        outcome.stats
    );
    assert!(outcome.stats.reference_lost > 0);
    assert_eq!(outcome.stats.realignments, 0);
    assert!(outcome.erle(10.5, 12.0) > 20.0);
}

#[test]
fn headphones_leave_the_mic_untouched() {
    // Negative control: the assistant plays but nothing reaches the mic.
    let mut call = conversation(LOW, HIGH, 140);
    call.room.clear();
    let outcome = call.run();
    let error = db(energy(&diff(&outcome.out, &outcome.mic)) / energy(&outcome.mic));
    println!("headphones: output vs mic {error:.1} dB | {:?}", outcome.stats);
    assert!(!outcome.stats.locked);
    assert!(error < -60.0);
}

#[test]
fn a_wrong_reference_is_not_a_gate() {
    // Negative control: the tap carries a different voice than the speaker
    // plays. The canceller can't remove what it wasn't given, and must not
    // duck the mic just because the speaker is busy (no half-duplex gate).
    let mut call = conversation(LOW, HIGH, 150);
    call.tapped = Some(speech(CHILD, 30.0, RATE, -20.0, 151));
    let outcome = call.run();
    let change = db(energy(span(&outcome.out, 2.0, 26.0)) / energy(span(&outcome.mic, 2.0, 26.0)));
    println!(
        "wrong reference: output/mic {change:.2} dB, ERLE {:.1} dB, user kept {:.2} dB | {:?}",
        outcome.erle(6.0, 12.0),
        outcome.near_kept(16.5, 25.5),
        outcome.stats
    );
    assert!(change.abs() < 1.0);
    assert!(outcome.erle(6.0, 12.0) < 3.0);
    assert!(outcome.near_kept(16.5, 25.5) > -0.5);
}

#[test]
fn latency_is_exact_while_unlocked() {
    let (_tap, mut canceller) = echo::pair(48_000);
    let input: Vec<f32> = (0..20_000).map(|i| ((i * 7919) % 2003) as f32 / 2003.0 - 0.5).collect();
    let mut output = input.clone();
    for chunk in output.chunks_mut(333) {
        canceller.process(chunk);
    }
    assert!(output[..LATENCY].iter().all(|&s| s.abs() < 1e-6));
    for (i, &want) in input[..input.len() - LATENCY].iter().enumerate() {
        assert!((output[i + LATENCY] - want).abs() < 1e-5, "sample {i}");
    }
}

fn diff(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x - y).collect()
}
