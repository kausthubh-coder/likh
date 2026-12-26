//! Linux and anything else: likh doesn't control apps there. Every call
//! fails closed with one message, so the crate still builds and tests in
//! cloud sessions.

use std::time::Duration;

use super::Walk;
use crate::geometry::{Display, Rect};
use crate::image::Pixels;
use crate::policy::{Combo, Mod};
use crate::targets::Snapshot;
use crate::{Button, ScrollDir};

const UNSUPPORTED: &str = "likh can only use apps on Windows and macOS.";

pub struct Scope;

#[derive(Clone)]
pub struct Element;

#[derive(Clone)]
pub struct Window {
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub rect: Rect,
}

pub struct RunningApp {
    pub label: String,
}

pub struct Installed {
    pub label: String,
}

#[derive(Default)]
pub struct Os;

pub fn screen_locked() -> bool {
    false
}

pub fn pictures_allowed() -> bool {
    false
}

pub fn ask_for_pictures() {}

impl Os {
    pub fn new() -> Os {
        Os
    }
    pub fn thread_scope(&self) -> Scope {
        Scope
    }
    pub fn displays(&self) -> Result<Vec<Display>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn foreground(&self) -> Result<Window, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn same_window(&self, _a: &Window, _b: &Window) -> bool {
        false
    }
    pub fn refresh(&self, _w: &Window) -> Option<Window> {
        None
    }
    pub fn window_of(&self, _name: &str) -> Result<Option<Window>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn controls(&self, _w: &Window, _context: bool, _budget: usize) -> Result<Walk<Element>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn snapshot(&self, _e: &Element) -> Option<Snapshot> {
        None
    }
    pub fn value(&self, _e: &Element) -> Option<String> {
        None
    }
    pub fn focused(&self) -> Result<Option<(Element, Snapshot)>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn can_press(&self, _e: &Element) -> bool {
        false
    }
    pub fn press(&self, _e: &Element) -> Result<Option<&'static str>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn set_value(&self, _e: &Element, _text: &str) -> Result<bool, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn focus(&self, _e: &Element) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn scroll(&self, _e: &Element, _dir: ScrollDir, _amount: u32) -> Result<bool, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn pid_at(&self, _x: f64, _y: f64) -> Option<u32> {
        None
    }
    pub fn click(&self, _x: f64, _y: f64, _b: Button, _clicks: u32, _held: &[Mod]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn drag(&self, _from: (f64, f64), _to: (f64, f64), _b: Button, _held: &[Mod]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn set_expanded(&self, _e: &Element, _open: bool) -> Result<Option<&'static str>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn set_number(&self, _e: &Element, _n: f64) -> Result<Option<&'static str>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn wheel(&self, _x: f64, _y: f64, _dir: ScrollDir, _amount: u32) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn type_text(&self, _text: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn press_combo(&self, _combo: &Combo) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn key_down(&self, _combo: &Combo, _down: bool) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn move_to(&self, _x: f64, _y: f64) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn menu(&self, _w: &Window, _names: &[String]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn warm(&self) {}
    pub fn rest(&self) {}
    pub fn step_aside(&self) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn modifiers_down(&self) -> bool {
        false
    }
    pub fn since_last_input(&self) -> Option<Duration> {
        None
    }
    pub fn secure_input_on(&self) -> bool {
        false
    }
    pub fn capture(&self, _w: &Window, _region: &Rect) -> Result<Pixels, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn running_app(&self, _name: &str) -> Result<Option<RunningApp>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn open_apps(&self) -> Vec<String> {
        Vec::new()
    }
    pub fn activate(&self, _app: &RunningApp) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn find_installed(&self, _name: &str) -> Result<Option<Installed>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn launch(&self, _app: &Installed) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn open_url(&self, _url: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
}
