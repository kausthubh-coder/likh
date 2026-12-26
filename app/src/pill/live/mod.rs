//! Live surfaces. Only the explicit hit regions are interactive. No markup,
//! script, navigation, executable callback or file URL crosses this boundary.
mod badge;
mod board;
mod mesh;
mod model;
mod paint;
mod pointer;

pub use badge::{Badge, badge};
pub use board::{Board, tool};
pub use pointer::{Change, Pointer};

use tiny_skia::Pixmap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Left,
    Right,
    Tilt,
    Separate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    Stop,
    Mute,
    Allow(u64),
    Deny(u64),
    Clear,
    Turn(Turn),
    Choice { revision: u64, index: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    Voice,
    Art,
    Pointer,
}

impl Tap {
    pub fn label(self) -> String {
        match self {
            Tap::Stop => "Stop Live",
            Tap::Mute => "Mute or unmute the microphone",
            Tap::Allow(_) => "Allow once",
            Tap::Deny(_) => "Skip",
            Tap::Clear => "Dismiss",
            Tap::Turn(Turn::Left) => "Rotate left",
            Tap::Turn(Turn::Right) => "Rotate right",
            Tap::Turn(Turn::Tilt) => "Tilt",
            Tap::Turn(Turn::Separate) => "Assemble or separate parts",
            Tap::Choice { index, .. } => return format!("Choice {}", index + 1),
        }
        .to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// Screen coordinates in the same space as the desktop bridge.
    At(f32, f32),
    Top,
    Side,
}

impl Anchor {
    /// Work area in desktop coordinates, including the (possibly negative) origin.
    pub fn locate(self, work: [f32; 4], size: [f32; 2], scale: f32) -> [f32; 2] {
        let [left, top, w, h] = work;
        let [width, height] = size;
        match self {
            Self::At(x, y) => [x, y],
            Self::Top => [left + (w - width) / 2., top + 8. * scale],
            Self::Side => [left + (w - width - 24. * scale).max(0.), top + ((h - height) * 0.45).max(0.)],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub bounds: [f32; 4],
    pub tap: Tap,
}

#[cfg(test)]
impl Hit {
    pub fn contains(self, x: f32, y: f32) -> bool {
        let [l, t, w, h] = self.bounds;
        x >= l && y >= t && x < l + w && y < t + h
    }
}

pub struct Frame {
    pub pixels: Pixmap,
    pub scale: f32,
    pub anchor: Anchor,
    pub hits: Vec<Hit>,
}

impl Frame {
    pub fn size(&self) -> [f32; 2] {
        [self.pixels.width() as f32 / self.scale, self.pixels.height() as f32 / self.scale]
    }
}

fn color(value: Option<&str>) -> Result<[u8; 3], String> {
    match value.unwrap_or("peach") {
        "peach" => Ok([255, 151, 107]),
        "mint" => Ok([112, 229, 190]),
        "gold" => Ok([255, 208, 93]),
        "sky" => Ok([117, 185, 255]),
        "violet" => Ok([185, 157, 255]),
        "white" => Ok([249, 248, 242]),
        v if v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit()) => {
            let [_, r, g, b] = u32::from_str_radix(&v[1..], 16).map_err(|_| "Invalid color")?.to_be_bytes();
            Ok([r, g, b])
        }
        _ => Err("Use peach, mint, gold, sky, violet, white or #RRGGBB".into()),
    }
}

#[cfg(test)]
mod tests;
