//! Rectangles and displays.
//!
//! Two unit systems meet here:
//!
//! - **native**: what the OS hands us. Windows: physical pixels of the virtual
//!   desktop (the tool thread is per-monitor DPI aware). macOS: global points.
//! - **logical**: what every tool result and `Desktop::target` reports.
//!   Origin at the primary display's top-left corner, y grows down.
//!   macOS: points, so logical == native. Windows: each display's physical
//!   pixels divided by that display's scale (DIPs), so a rect on a 150% display
//!   at physical (3000, 300) is logical (2000, 200). Displays with different
//!   scales can leave gaps or overlaps between their logical rects; a point
//!   always maps through the one display that contains it.

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0) || !self.x.is_finite() || !self.y.is_finite()
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        let r = Rect::new(x0, y0, x1 - x0, y1 - y0);
        (!r.is_empty()).then_some(r)
    }

    pub fn area(&self) -> f64 {
        if self.is_empty() { 0.0 } else { self.w * self.h }
    }

    pub fn inflate(&self, by: f64) -> Rect {
        Rect::new(self.x - by, self.y - by, self.w + 2.0 * by, self.h + 2.0 * by)
    }

    /// Same place and size, give or take `tolerance` on each edge.
    pub fn close_to(&self, other: &Rect, tolerance: f64) -> bool {
        (self.x - other.x).abs() <= tolerance
            && (self.y - other.y).abs() <= tolerance
            && (self.w - other.w).abs() <= tolerance
            && (self.h - other.h).abs() <= tolerance
    }

    pub fn scaled(&self, by: f64) -> Rect {
        Rect::new(self.x * by, self.y * by, self.w * by, self.h * by)
    }

    /// `[x, y, w, h]`, rounded to whole units.
    pub fn to_json(&self) -> Value {
        json!([self.x.round() as i64, self.y.round() as i64, self.w.round() as i64, self.h.round() as i64])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub id: u32,
    /// In native units.
    pub native: Rect,
    /// Device pixels per logical unit (2.0 on a Retina Mac or a 200% Windows display).
    pub scale: f64,
    /// Native units per logical unit: Windows uses `scale`, macOS 1.0.
    pub native_per_logical: f64,
    pub primary: bool,
}

impl Display {
    pub fn logical(&self) -> Rect {
        self.native.scaled(1.0 / self.native_per_logical)
    }

    /// One line for the look: `2 1280,0 2560x1440 scale 1.5`.
    pub fn label(&self) -> String {
        let scale = (self.scale * 100.0).round() / 100.0;
        format!(
            "{} {}{}{}",
            self.id,
            crate::look::at(&self.logical()),
            if (scale - 1.0).abs() > f64::EPSILON { format!(" scale {scale}") } else { String::new() },
            if self.primary { " primary" } else { "" }
        )
    }
}

/// The display that holds most of `native`, else the primary one.
pub fn display_for<'a>(displays: &'a [Display], native: &Rect) -> Option<&'a Display> {
    let (cx, cy) = native.center();
    displays
        .iter()
        .find(|d| d.native.contains(cx, cy))
        .or_else(|| {
            displays
                .iter()
                .filter_map(|d| d.native.intersect(native).map(|i| (d, i.area())))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(d, _)| d)
        })
        .or_else(|| displays.iter().find(|d| d.primary))
        .or_else(|| displays.first())
}

pub fn to_logical(displays: &[Display], native: &Rect) -> Rect {
    match display_for(displays, native) {
        Some(d) => native.scaled(1.0 / d.native_per_logical),
        None => *native,
    }
}

/// A logical point back to native units, through the display whose logical
/// rect holds it. None when no display does: the point is off every screen.
pub fn point_to_native(displays: &[Display], x: f64, y: f64) -> Option<(f64, f64)> {
    displays.iter().find(|d| d.logical().contains(x, y)).map(|d| (x * d.native_per_logical, y * d.native_per_logical))
}

/// Whether any display shows part of the rect (native units).
pub fn rect_on_screen(displays: &[Display], rect: &Rect) -> bool {
    displays.iter().any(|d| d.native.intersect(rect).is_some())
}

/// Whether any display shows the point (native units).
pub fn on_screen(displays: &[Display], x: f64, y: f64) -> bool {
    displays.iter().any(|d| d.native.contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows_pair() -> Vec<Display> {
        vec![
            Display {
                id: 1,
                native: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                scale: 1.0,
                native_per_logical: 1.0,
                primary: true,
            },
            Display {
                id: 2,
                native: Rect::new(1920.0, 0.0, 3840.0, 2160.0),
                scale: 1.5,
                native_per_logical: 1.5,
                primary: false,
            },
        ]
    }

    #[test]
    fn a_rect_on_a_scaled_display_divides_by_that_displays_scale() {
        let d = windows_pair();
        let logical = to_logical(&d, &Rect::new(3000.0, 300.0, 150.0, 60.0));
        assert_eq!(logical, Rect::new(2000.0, 200.0, 100.0, 40.0));
        let primary = to_logical(&d, &Rect::new(10.0, 20.0, 30.0, 40.0));
        assert_eq!(primary, Rect::new(10.0, 20.0, 30.0, 40.0));
    }

    #[test]
    fn logical_points_go_back_through_the_display_that_holds_them() {
        let d = windows_pair();
        assert_eq!(point_to_native(&d, 2050.0, 210.0), Some((3075.0, 315.0)));
        assert_eq!(point_to_native(&d, 100.0, 100.0), Some((100.0, 100.0)));
        assert_eq!(point_to_native(&d, -5.0, 100.0), None);
    }

    #[test]
    fn intersect_and_contains_use_half_open_edges() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(a.contains(0.0, 0.0));
        assert!(!a.contains(10.0, 5.0));
        assert_eq!(a.intersect(&Rect::new(5.0, 5.0, 10.0, 10.0)), Some(Rect::new(5.0, 5.0, 5.0, 5.0)));
        assert_eq!(a.intersect(&Rect::new(10.0, 0.0, 5.0, 5.0)), None);
        assert!(Rect::new(0.0, 0.0, f64::NAN, 1.0).is_empty());
    }

    #[test]
    fn displays_report_logical_rects_and_scale() {
        let d = windows_pair();
        assert_eq!(d[1].label(), "2 1280,0 2560x1440 scale 1.5");
        assert_eq!(d[0].label(), "1 0,0 1920x1080 primary");
    }
}
