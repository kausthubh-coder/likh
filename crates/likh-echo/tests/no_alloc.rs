//! `RenderTap::push` and `EchoCanceller::process` never allocate, through
//! locking, adapting, a volume change and a tap overflow. A counting global
//! allocator watches every call.

// The counting allocator needs `unsafe impl GlobalAlloc`; test-only.
#![allow(unsafe_code)]

mod support;

use likh_echo::echo;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use support::*;

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards every call to the system allocator unchanged; only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: same layout contract as our caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn push_and_process_never_allocate() {
    let total = 20.0;
    let samples = (total * RATE as f64) as usize;
    let far = gate(&speech(LOW, total, RATE, -20.0, 1), &[(0.5, 20.0)]);
    let near = gate(&speech(HIGH, total, RATE, -26.0, 2), &[(10.0, 13.0)]);
    let echo_path = scaled(room(RATE, 0.25, 0.15, 3), -6.0);
    let heard = convolve(&far, &echo_path);
    // 40 ms from tap to mic; the speaker gets 10 dB quieter at 15 s.
    let delay = 1920;
    let mic: Vec<f32> = (0..samples)
        .map(|i| {
            let gain = if i > 15 * RATE { 0.3 } else { 1.0 };
            near[i] + if i >= delay { gain * heard[i - delay] } else { 0.0 }
        })
        .collect();
    let mut chunk = vec![0.0f32; 480];
    let (mut tap, mut canceller) = echo::pair(48_000);
    // A 1.5 s session stall at 6 s: the speaker keeps playing (and
    // tapping), mic buffers wait, then arrive together. The tap overflows.
    let (stall_from, stall_to) = (6 * RATE, 6 * RATE + 72_000);

    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let mut position = 0;
    let mut processed = 0;
    while position + 480 <= samples {
        tap.push(&far[position..position + 480]);
        position += 480;
        if (stall_from..stall_to).contains(&position) {
            continue;
        }
        while processed < position {
            chunk.copy_from_slice(&mic[processed..processed + 480]);
            canceller.process(&mut chunk);
            processed += 480;
        }
    }
    let during = ALLOCATIONS.load(Ordering::Relaxed) - before;

    let stats = canceller.stats();
    println!("allocations during 20 s of calls: {during} | {stats:?}");
    assert!(stats.locked && stats.reference_lost > 0 && stats.erle_db > 10.0, "{stats:?}");
    assert_eq!(during, 0);
    // Negative control: the counter does see an allocation.
    let probe = std::hint::black_box(vec![0u8; 64]);
    assert!(ALLOCATIONS.load(Ordering::Relaxed) > before + during, "{}", probe.len());
}
