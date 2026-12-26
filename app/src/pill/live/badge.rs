use super::paint::{Canvas, DARK, PAPER, PEACH, QUIET, SURFACE, lines};
use super::{Anchor, Frame, Tap};
use crate::pill::text_width;
use tiny_skia::PathBuilder;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Badge {
    Starting,
    /// Still connecting, but already recording what's said.
    Early,
    Listening,
    Muted,
    Working(&'static str),
    /// `goes_in`: seconds until it goes ahead by itself.
    Confirm {
        serial: u64,
        request: String,
        goes_in: Option<u8>,
    },
}

pub fn badge(state: &Badge, levels: &[f32; 7], has_art: bool) -> Result<Frame, String> {
    if let Badge::Confirm { serial, request, goes_in } = state {
        return confirm(*serial, request, *goes_in);
    }
    let title = match state {
        Badge::Starting => "Connecting",
        Badge::Early => "Go ahead",
        Badge::Listening => "",
        Badge::Muted => "Muted",
        Badge::Working(task) => task,
        Badge::Confirm { .. } => return Err("Cannot draw approval".into()),
    };
    let w = 90. + if title.is_empty() { 0. } else { text_width(title, 15.) + 12. } + if has_art { 27. } else { 0. };
    let mut canvas = Canvas::scaled(w + 16., 58., Anchor::Top, 2.)?;
    canvas.panel([8., 6., w, 42.], 21.);
    if *state == Badge::Muted {
        let mic_x = 35.;
        canvas.rect([mic_x - 3.5, 18., 7., 13.], 3.5, QUIET, 255);
        let mut path = PathBuilder::new();
        path.move_to(mic_x - 6., 26.);
        path.cubic_to(mic_x - 6., 36., mic_x + 6., 36., mic_x + 6., 26.);
        canvas.line(path.finish(), 1.6, QUIET, 255);
        canvas.path(&[[mic_x - 9., 18.], [mic_x + 9., 36.]], 2.5, DARK);
        canvas.path(&[[mic_x - 9., 17.], [mic_x + 9., 35.]], 1.7, PEACH);
    } else {
        let weights = [0.4, 0.6, 0.95, 1., 0.86, 0.65, 0.4];
        for (i, l) in levels.iter().enumerate() {
            let height = 3. + weights[i] * (4. + l.clamp(0., 1.) * 19.);
            let x = 19.5 + i as f32 * 4.6;
            let ink = if matches!(state, Badge::Starting) { QUIET } else { PEACH };
            canvas.rect([x, 27. - height / 2., 2.9, height], 1.45, ink, 250);
        }
    }
    canvas.hit([12., 9., 43., 36.], Tap::Mute);
    if !title.is_empty() {
        canvas.label(title, 58., 31.5, 15., PAPER);
    }
    let x = w - 14.;
    if has_art {
        canvas.close(x - 29., 27.);
    }
    canvas.dot(x, 27., 13., SURFACE);
    canvas.rect([x - 4.3, 22.7, 8.6, 8.6], 1.9, PAPER, 255);
    canvas.hit([x - 14., 12., 28., 30.], Tap::Stop);
    Ok(canvas.frame)
}

fn confirm(serial: u64, request: &str, goes_in: Option<u8>) -> Result<Frame, String> {
    let rows = lines(request, 360., 16.);
    if rows.is_empty() || rows.len() > 10 {
        return Err("The action is too long to review on the pill. Ask for a shorter step.".into());
    }
    let bottom = 46. + rows.len() as f32 * 20.;
    let mut canvas = Canvas::scaled(416., bottom + 62., Anchor::Top, 2.)?;
    canvas.panel([8., 6., 400., bottom + 45.], 22.);
    canvas.dot(31., 28., 4., PEACH);
    let title = goes_in.map_or("Allow this once?".into(), |s| format!("Going in {s}"));
    canvas.label(&title, 44., 33., 16., PEACH);
    for (i, line) in rows.iter().enumerate() {
        canvas.label(line, 27., 56. + i as f32 * 20., 16., PAPER);
    }
    canvas.label("Esc stops Live", 27., bottom + 19., 14., QUIET);
    // While it counts down the button to reach for is the one that stops it.
    let (no, yes) = if goes_in.is_some() { ("Cancel", "Now") } else { ("Skip", "Allow") };
    canvas.button([214., bottom, 78., 32.], no, goes_in.is_some(), Tap::Deny(serial));
    canvas.button([300., bottom, 90., 32.], yes, goes_in.is_none(), Tap::Allow(serial));
    Ok(canvas.frame)
}
