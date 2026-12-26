//! The pointer Live moves to each control as it uses it, so the person can
//! follow along. It is only a picture: their own mouse stays where it is, and
//! clicks go through it. It never holds an action up.
use super::paint::{Canvas, DARK, PAPER, PEACH};
use super::{Anchor, Frame};
use crate::shared::spring::{DEFAULT, Spring};
use std::collections::VecDeque;
use tiny_skia::{Path, PathBuilder, Pixmap, PixmapPaint, Transform};

/// BRAND.md: `fade` in, `exit` out.
const FADE: f32 = 0.15;
const EXIT: f32 = 0.12;
/// The ring that says "here" when it lands.
const RING: f32 = 0.25;
const RING_FROM: f32 = 5.;
const RING_TO: f32 = 15.;
/// How long it stays on the last control, without drawing.
const REST: f32 = 1.2;
/// The first one glides in from here, below and right of the control.
const ENTRANCE: [f32; 2] = [44., 56.];
const SIZE: f32 = 44.;
/// Where the tip is in the picture, with room for the ring around it.
const TIP: f32 = 18.;

pub enum Change {
    Nothing,
    Moved(Frame),
    Gone,
}

pub struct Pointer {
    /// The tip, in native units like the desktop tools' own.
    x: Spring,
    y: Spring,
    /// Native units per logical pixel where it's going.
    unit: f32,
    stops: VecDeque<[f32; 2]>,
    shown: f32,
    ring: Option<f32>,
    rested: f32,
    travelling: bool,
    leaving: bool,
    visible: bool,
    /// Animations are off: it appears in place and fades, nothing else.
    still: bool,
}

impl Default for Pointer {
    fn default() -> Self {
        Self {
            x: Spring::new(DEFAULT, 0.),
            y: Spring::new(DEFAULT, 0.),
            unit: 1.,
            stops: VecDeque::new(),
            shown: 0.,
            ring: None,
            rested: 0.,
            travelling: false,
            leaving: false,
            visible: false,
            still: false,
        }
    }
}

impl Pointer {
    /// Heads for `to`, by way of `from` for a drag.
    pub fn go(&mut self, from: Option<[f32; 2]>, to: [f32; 2], unit: f32, still: bool) {
        let first = from.unwrap_or(to);
        self.unit = unit.clamp(1., 5.);
        self.still = still;
        if !self.visible {
            let [dx, dy] = if still { [0.; 2] } else { ENTRANCE.map(|v| v * self.unit) };
            self.x = Spring::new(DEFAULT, first[0] + dx);
            self.y = Spring::new(DEFAULT, first[1] + dy);
            self.shown = 0.;
        } else if self.leaving {
            self.shown = self.opacity();
        }
        self.visible = true;
        self.leaving = false;
        self.travelling = true;
        self.ring = None;
        self.rested = 0.;
        self.stops.clear();
        if from.is_some() {
            self.stops.push_back(to);
        }
        [self.x.target, self.y.target] = first;
    }

    /// The step didn't happen: leave without the ring.
    pub fn leave(&mut self) {
        self.leaving = self.visible;
        self.travelling = false;
        self.ring = None;
    }

    pub fn moving(&self) -> bool {
        self.visible && (self.travelling || self.leaving || self.ring.is_some() || self.shown < 1.)
    }

    pub fn step(&mut self, dt: f32) -> Result<Change, String> {
        if !self.visible {
            return Ok(Change::Nothing);
        }
        if !self.moving() {
            self.rested += dt;
            self.leaving = self.rested >= REST;
            return Ok(Change::Nothing);
        }
        if let Some(t) = self.ring.as_mut() {
            *t += dt;
            if *t >= RING {
                self.ring = None;
            }
        }
        if self.travelling {
            self.travel(dt);
        }
        if self.leaving {
            self.shown -= dt / EXIT;
            if self.shown <= 0. {
                self.visible = false;
                self.leaving = false;
                return Ok(Change::Gone);
            }
        } else {
            self.shown = (self.shown + dt / FADE).min(1.);
        }
        self.draw().map(Change::Moved)
    }

    fn travel(&mut self, dt: f32) {
        self.x.step(dt);
        self.y.step(dt);
        let near = |s: &Spring| (s.value - s.target).abs() < 0.5 * self.unit && s.velocity.abs() < 30. * self.unit;
        if !self.still && !(near(&self.x) && near(&self.y)) {
            return;
        }
        for s in [&mut self.x, &mut self.y] {
            s.value = s.target;
            s.velocity = 0.;
        }
        if let Some(next) = self.stops.pop_front() {
            [self.x.target, self.y.target] = next;
        } else {
            self.travelling = false;
            self.ring = (!self.still).then_some(0.);
        }
    }

    fn opacity(&self) -> f32 {
        if self.leaving { 1. - (1. - self.shown).powi(2) } else { self.shown }
    }

    /// Artwork at a place on the desktop is drawn in native units, so the
    /// display's scale goes into the drawing.
    fn draw(&self) -> Result<Frame, String> {
        let u = self.unit;
        let corner = Anchor::At(self.x.value - TIP * u, self.y.value - TIP * u);
        let mut canvas = Canvas::new(SIZE * u, SIZE * u, corner)?;
        if let Some(t) = self.ring {
            let done = (t / RING).min(1.);
            let r = RING_FROM + (RING_TO - RING_FROM) * (1. - (1. - done).powi(3));
            let ring = PathBuilder::from_circle(TIP * u, TIP * u, r * u);
            canvas.line(ring, 2. * u, PEACH, (220. * (1. - done)) as u8);
        }
        canvas.line(arrowhead(TIP * u, (TIP + 1.) * u, u), 5. * u, DARK, 46);
        canvas.line(arrowhead(TIP * u, TIP * u, u), 3.4 * u, PAPER, 255);
        canvas.fill(arrowhead(TIP * u, TIP * u, u), PEACH, 255);
        let mut frame = canvas.frame;
        let opacity = self.opacity();
        if opacity < 1. {
            let mut faded =
                Pixmap::new(frame.pixels.width(), frame.pixels.height()).ok_or("Cannot allocate overlay")?;
            let paint = PixmapPaint { opacity, ..Default::default() };
            faded.draw_pixmap(0, 0, frame.pixels.as_ref(), &paint, Transform::identity(), None);
            frame.pixels = faded;
        }
        Ok(frame)
    }
}

/// An arrow whose tip is at `x`, `y`.
fn arrowhead(x: f32, y: f32, unit: f32) -> Option<Path> {
    let mut p = PathBuilder::new();
    p.move_to(x, y);
    for [dx, dy] in [[5.2, 17.], [8.6, 9.8], [15.8, 6.6]] {
        p.line_to(x + dx * unit, y + dy * unit);
    }
    p.close();
    p.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1. / 60.;

    /// Every frame until the pointer is gone: when it was drawn, where the tip
    /// was, and the picture.
    fn play(p: &mut Pointer) -> Vec<(f32, [f32; 2], Frame)> {
        let mut shown = Vec::new();
        for i in 0..600 {
            match p.step(DT).expect("a frame") {
                Change::Nothing => {}
                Change::Moved(frame) => shown.push((i as f32 * DT, tip(p, &frame), frame)),
                Change::Gone => return shown,
            }
        }
        panic!("the pointer never left");
    }

    fn tip(p: &Pointer, frame: &Frame) -> [f32; 2] {
        let Anchor::At(x, y) = frame.anchor else { panic!("the pointer has a place") };
        [x + TIP * p.unit, y + TIP * p.unit]
    }

    /// How solid the picture is just inside the arrow.
    fn alpha(p: &Pointer, frame: &Frame) -> u8 {
        let at = ((TIP + 5.) * p.unit * frame.scale) as u32;
        frame.pixels.pixel(at, at).expect("inside").alpha()
    }

    #[test]
    fn it_glides_in_lands_exactly_on_the_control_rests_without_drawing_and_leaves() {
        let mut p = Pointer::default();
        assert!(matches!(p.step(DT), Ok(Change::Nothing)));
        p.go(None, [-300., 200.], 1.5, false);
        let shown = play(&mut p);
        assert!(shown[0].1[0] > -300. + 30. && alpha(&p, &shown[0].2) < 60, "starts beside it and faint");
        for pair in shown.windows(2) {
            assert!(pair[1].1[0] <= pair[0].1[0], "never turns back");
        }
        let landed = shown.iter().find(|(_, at, _)| *at == [-300., 200.]).expect("it lands").0;
        assert!((0.2..0.6).contains(&landed), "landed after {landed} s");
        // The longest gap between frames is the rest: nothing is drawn then.
        let rest = shown.windows(2).map(|w| w[1].0 - w[0].0).fold(0., f32::max);
        assert!((REST - 0.05..REST + 0.1).contains(&rest), "rested {rest} s");
        let last = shown.last().expect("frames");
        assert_eq!(last.1, [-300., 200.]);
        assert!(shown.len() < 70, "{} frames", shown.len());
        assert!(shown.iter().all(|(_, _, f)| f.hits.is_empty()), "it takes no clicks");
        assert!(!p.moving() && matches!(p.step(DT), Ok(Change::Nothing)));
    }

    #[test]
    fn a_drag_goes_to_its_start_and_then_its_end() {
        let mut p = Pointer::default();
        p.go(Some([100., 100.]), [500., 140.], 1., false);
        let shown = play(&mut p);
        let when = |place: [f32; 2]| shown.iter().position(|(_, at, _)| *at == place);
        let (start, end) = (when([100., 100.]).expect("the start"), when([500., 140.]).expect("the end"));
        assert!(start + 10 < end, "{start} then {end}");
    }

    #[test]
    fn a_new_control_carries_on_from_where_it_is() {
        let mut p = Pointer::default();
        p.go(None, [100., 100.], 1., false);
        for _ in 0..60 {
            p.step(DT).expect("a frame");
        }
        p.go(None, [900., 100.], 1., false);
        let Ok(Change::Moved(frame)) = p.step(DT) else { panic!("it moves on") };
        let [x, _] = tip(&p, &frame);
        assert!((100.0..300.).contains(&x), "jumped to {x}");
        assert_eq!(alpha(&p, &frame), 255);
    }

    #[test]
    fn with_animations_off_it_only_appears_in_place_and_fades() {
        let mut p = Pointer::default();
        p.go(None, [640., 360.], 1., true);
        let shown = play(&mut p);
        assert!(shown.iter().all(|(_, at, _)| *at == [640., 360.]));
        assert!(alpha(&p, &shown[0].2) < 60);
        // Fade in and out, no ring between: about 0.27 s of frames.
        assert!(shown.len() <= 18, "{} frames", shown.len());
    }
}
