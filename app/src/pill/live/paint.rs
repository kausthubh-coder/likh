use super::{Anchor, Frame, Hit, Tap};
use crate::pill::{draw_text, rounded_rect, text_width};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Point, Rect, Stroke, Transform};

pub type Ink = [u8; 3];
pub const PAPER: Ink = [250, 247, 238];
pub const PEACH: Ink = [255, 149, 108];
pub const QUIET: Ink = [182, 181, 186];
pub const DARK: Ink = [21, 21, 25];
pub const SURFACE: Ink = [49, 48, 54];
pub const WHITE: Ink = [255, 255, 255];

pub fn rgba(c: Ink, alpha: u8) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], alpha)
}

pub struct Canvas {
    pub frame: Frame,
    matrix: Transform,
}

impl Canvas {
    pub fn new(w: f32, h: f32, anchor: Anchor) -> Result<Self, String> {
        let scale = if cfg!(target_os = "macos") { 2. } else { 1. };
        Self::scaled(w, h, anchor, scale)
    }
    pub fn scaled(w: f32, h: f32, anchor: Anchor, scale: f32) -> Result<Self, String> {
        if !(1.0..=8192.0).contains(&w) || !(1.0..=8192.0).contains(&h) || w * h * scale * scale > 4_000_000. {
            return Err("Drawing is too large. Use a smaller region".into());
        }
        let pixels =
            Pixmap::new((w * scale).ceil() as u32, (h * scale).ceil() as u32).ok_or("Cannot allocate overlay")?;
        Ok(Self {
            frame: Frame { pixels, anchor, scale, hits: Vec::new() },
            matrix: Transform::from_scale(scale, scale),
        })
    }
    pub fn panel(&mut self, rect: [f32; 4], r: f32) {
        let [x, y, w, h] = rect;
        for (spread, a) in [(5., 8), (3., 13), (1., 30)] {
            self.rect([x - spread, y - spread + 2., w + 2. * spread, h + 2. * spread], r + spread, [0, 0, 0], a);
        }
        self.rect(rect, r, DARK, 249);
        self.line(rounded_rect(x + 0.5, y + 0.5, w - 1., h - 1., r - 0.5), 1., WHITE, 36);
    }
    pub fn rect(&mut self, [x, y, w, h]: [f32; 4], r: f32, c: Ink, a: u8) {
        self.fill(rounded_rect(x, y, w, h, r), c, a);
    }
    pub fn fill(&mut self, path: Option<Path>, c: Ink, a: u8) {
        let mut paint = Paint::default();
        paint.set_color(rgba(c, a));
        if let Some(path) = path {
            self.frame.pixels.fill_path(&path, &paint, FillRule::Winding, self.matrix, None);
        }
    }
    pub fn line(&mut self, path: Option<Path>, width: f32, c: Ink, a: u8) {
        let mut paint = Paint::default();
        paint.set_color(rgba(c, a));
        let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
        if let Some(path) = path {
            self.frame.pixels.stroke_path(&path, &paint, &stroke, self.matrix, None);
        }
    }
    pub fn path(&mut self, points: &[[f32; 2]], thickness: f32, c: Ink) {
        self.line(line(points), thickness, c, 255);
    }
    pub fn dot(&mut self, x: f32, y: f32, r: f32, c: Ink) {
        self.fill(PathBuilder::from_circle(x, y, r), c, 255);
    }
    pub fn label(&mut self, text: &str, x: f32, baseline: f32, size: f32, c: Ink) {
        draw_text(&mut self.frame.pixels, text, size, x, baseline, rgba(c, 255), self.frame.scale);
    }
    pub fn centered(&mut self, text: &str, cx: f32, cy: f32, size: f32, c: Ink) {
        self.label(text, cx - text_width(text, size) / 2., cy + size * 0.31, size, c);
    }
    pub fn hit(&mut self, bounds: [f32; 4], tap: Tap) {
        self.frame.hits.push(Hit { bounds, tap });
    }
    pub fn button(&mut self, rect: [f32; 4], text: &str, accent: bool, tap: Tap) {
        let [x, y, w, h] = rect;
        self.rect(rect, h / 2., if accent { PEACH } else { SURFACE }, 255);
        self.centered(text, x + w / 2., y + h / 2., 15.0, if accent { DARK } else { PAPER });
        self.hit(rect, tap);
    }
    pub fn close(&mut self, x: f32, y: f32) {
        self.dot(x, y, 10., SURFACE);
        self.path(&[[x - 3., y - 3.], [x + 3., y + 3.]], 1.6, PAPER);
        self.path(&[[x - 3., y + 3.], [x + 3., y - 3.]], 1.6, PAPER);
        self.hit([x - 13., y - 13., 26., 26.], Tap::Clear);
    }
}

pub fn line(points: &[[f32; 2]]) -> Option<Path> {
    let mut p = PathBuilder::new();
    let (start, rest) = points.split_first()?;
    p.move_to(start[0], start[1]);
    for &[x, y] in rest {
        p.line_to(x, y);
    }
    p.finish()
}

pub fn oval([x, y, w, h]: [f32; 4]) -> Option<Path> {
    PathBuilder::from_oval(Rect::from_xywh(x, y, w, h)?)
}

/// Split long tokens as well as prose so file paths never overwrite a button.
pub fn lines(text: &str, width: f32, size: f32) -> Vec<String> {
    let mut rows = vec![];
    for paragraph in text.lines() {
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            if !current.is_empty() && text_width(&format!("{current} {word}"), size) > width {
                rows.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            if text_width(word, size) <= width {
                current.push_str(word);
                continue;
            }
            for c in word.chars() {
                if !current.is_empty() && text_width(&current, size) + text_width(&c.to_string(), size) > width {
                    rows.push(std::mem::take(&mut current));
                }
                current.push(c);
            }
        }
        rows.push(current);
    }
    rows
}

pub fn arrow(from: [f32; 2], to: [f32; 2]) -> Option<Path> {
    let a = Point::from_xy(from[0], from[1]);
    let b = Point::from_xy(to[0], to[1]);
    let delta = b - a;
    let len = delta.x.hypot(delta.y);
    if len < 4. {
        return None;
    }
    let ux = delta.x / len;
    let uy = delta.y / len;
    let bend = (len * 0.09).min(20.);
    let cx = (a.x + b.x) / 2. - uy * bend;
    let cy = (a.y + b.y) / 2. + ux * bend;
    let angle = (b.y - cy).atan2(b.x - cx);
    let mut p = PathBuilder::new();
    p.move_to(a.x, a.y);
    p.quad_to(cx, cy, b.x, b.y);
    for sign in [-1., 1.] {
        let (s, c) = (angle + sign * 0.57).sin_cos();
        let r = (len * 0.36).min(14.);
        p.move_to(b.x, b.y);
        p.line_to(b.x - r * c, b.y - r * s);
    }
    p.finish()
}
