//! How long likh takes on its own side of a step, and whether it saw what the
//! step did. Acts only on the fixture window. One JSON line per case:
//! `cargo test --release -p likh-desktop speed -- --ignored --nocapture`

#![allow(clippy::print_stdout)] // its numbers are its output

use std::time::Instant;

use serde_json::json;

use super::fixture::Fixture;
use super::tests::{bound_to, id_of};
use crate::{Run, Turn};

const RUNS: usize = 5;

/// Median, lowest and highest.
fn spread(ms: &mut [f64]) -> (f64, f64, f64) {
    ms.sort_by(f64::total_cmp);
    (ms[ms.len() / 2], ms[0], ms[ms.len() - 1])
}

fn row(case: &str, ms: &mut [f64], right: usize) {
    let (mid, low, high) = spread(ms);
    println!(
        "{}",
        json!({"case": case, "ms": mid.round(), "low": low.round(), "high": high.round(), "right": format!("{right}/{}", ms.len())})
    );
}

#[test]
#[ignore = "a benchmark: run it in release, alone"]
fn speed() {
    let _serial = super::tests::SERIAL.lock();
    // A press, by when the app shows its result. Right means the answer names
    // the final state, or says nothing changed when nothing did.
    for how in ["0", "60", "150", "300", "600", "150 loading", "300 loading", "600 loading", "never"] {
        let fx = Fixture::start();
        let (mut ms, mut right) = (Vec::new(), 0);
        for _ in 0..RUNS {
            fx.answer_after(how);
            let mut d = bound_to(&fx);
            let args = json!({"target": id_of(&d, "button", "Show details")});
            let at = Instant::now();
            d.approval("desktop_click", &args).expect("plan");
            let out = d.execute("desktop_click", &args).expect("press");
            ms.push(at.elapsed().as_secs_f64() * 1000.0);
            let text = out[0]["text"].as_str().unwrap_or_default();
            right += usize::from(match how {
                "never" => text.contains("Nothing listed changed"),
                _ => text.contains("button \"Details visible\""),
            });
            // A late rename must not leak into the next run.
            if how.starts_with("600") {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
        row(&format!("press, shown after {how}"), &mut ms, right);
    }
    for controls in [0, 300] {
        let fx = Fixture::start();
        fx.fill(controls);
        let (mut look, mut press, mut right) = (Vec::new(), Vec::new(), 0);
        for _ in 0..RUNS {
            fx.answer_after("0");
            let at = Instant::now();
            let mut d = bound_to(&fx);
            look.push(at.elapsed().as_secs_f64() * 1000.0);
            let args = json!({"target": id_of(&d, "button", "Show details")});
            let at = Instant::now();
            d.approval("desktop_click", &args).expect("plan");
            let out = d.execute("desktop_click", &args).expect("press");
            press.push(at.elapsed().as_secs_f64() * 1000.0);
            right += usize::from(out[0]["text"].as_str().unwrap_or_default().contains("Details visible"));
        }
        row(&format!("look, {controls} more controls"), &mut look, RUNS);
        row(&format!("press, {controls} more controls"), &mut press, right);
    }
    // Four steps the model already knows, one call each and all in one call.
    // Each call also costs a model round trip, which isn't in these numbers.
    for together in [false, true] {
        let fx = Fixture::start();
        let (mut ms, mut right) = (Vec::new(), 0);
        for run in 0..RUNS {
            fx.answer_after("60");
            let mut d = bound_to(&fx);
            let slider = d.bound.as_ref().and_then(|b| b.targets.iter().find(|t| t.snap.role == "slider"));
            let slider = slider.map(|t| t.id.clone()).expect("a slider");
            let value = 10 + run;
            let steps = json!([
                {"do": "click", "target": "Show details"},
                {"do": "wait", "target": "Details visible"},
                {"do": "click", "target": "Remember me"},
                {"do": "set", "target": slider, "value": value},
            ]);
            let calls: Vec<serde_json::Value> = match (together, steps.as_array()) {
                (false, Some(each)) => each.iter().map(|s| json!({"steps": [s]})).collect(),
                _ => vec![json!({"steps": steps})],
            };
            let at = Instant::now();
            for call in &calls {
                let mut going = Run::parse(call).expect("steps");
                assert!(matches!(d.advance(&mut going, None, &mut |_| {}), Turn::Done(Ok(_))));
            }
            ms.push(at.elapsed().as_secs_f64() * 1000.0);
            right += usize::from(fx.clicked() && fx.slider() == value.to_string());
        }
        row(if together { "four steps, one call" } else { "four steps, four calls" }, &mut ms, right);
    }
}
