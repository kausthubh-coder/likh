//! What the echo canceller costs on this machine: a 60 s two-way call through
//! the simulated room, fed the way the session feeds it (10 ms speaker pushes,
//! 10 ms mic buffers). Times only `push` and `process`.
//!
//! `cargo run --release --example bench`

#[path = "../tests/support/mod.rs"]
mod support;

use likh_echo::echo;
use std::time::Instant;
use support::*;

fn main() {
    let seconds = 60.0;
    let samples = (seconds * RATE as f64) as usize;
    let far = gate(&speech(LOW, seconds, RATE, -20.0, 1), &[(0.5, 60.0)]);
    let near = gate(&speech(HIGH, seconds, RATE, -26.0, 2), &[(20.0, 30.0), (40.0, 45.0)]);
    let heard = convolve(&far, &scaled(room(RATE, 0.25, 0.15, 3), -6.0));
    let delay = 1920;
    let mic: Vec<f32> = (0..samples).map(|i| near[i] + if i >= delay { heard[i - delay] } else { 0.0 }).collect();
    let block = 480;
    let calls = samples / block;
    let mut runs = Vec::new();
    for run in 0..5 {
        let (mut tap, mut canceller) = echo::pair(48_000);
        let mut chunk = vec![0.0f32; block];
        let mut per_call = vec![0.0f64; calls];
        let mut push_total = 0.0f64;
        for (call, time) in per_call.iter_mut().enumerate() {
            let at = call * block;
            let started = Instant::now();
            tap.push(&far[at..at + block]);
            push_total += started.elapsed().as_secs_f64();
            chunk.copy_from_slice(&mic[at..at + block]);
            let started = Instant::now();
            canceller.process(&mut chunk);
            *time = started.elapsed().as_secs_f64();
        }
        let total: f64 = per_call.iter().sum();
        let mut sorted = per_call.clone();
        sorted.sort_by(f64::total_cmp);
        let p = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize] * 1e6;
        println!(
            "run {run}: process {:.1} ms per s of audio ({:.2}% of one core), per 10 ms call p50 {:.0} us, p99 {:.0} \
             us, max {:.0} us | push {:.2} us per 10 ms | {:?}",
            total / seconds * 1e3,
            total / seconds * 100.0,
            p(0.5),
            p(0.99),
            p(1.0),
            push_total / calls as f64 * 1e6,
            canceller.stats().erle_db
        );
        runs.push(total / seconds * 100.0);
    }
    runs.sort_by(f64::total_cmp);
    println!(
        "median of 5 runs: {:.2}% of one core ({} build, {})",
        runs[2],
        if cfg!(debug_assertions) { "debug" } else { "release" },
        std::env::consts::ARCH
    );
}
