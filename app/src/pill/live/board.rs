//! A whole drawing is validated and painted before replacing the previous one.
//! Contents are ephemeral, tied to one conversation, and cannot invoke local code.
use super::mesh::{Object, Part};
use super::paint::{Canvas, DARK, PAPER, PEACH, QUIET, arrow, line, lines, oval};
use super::{Anchor, Frame, Tap, Turn, color};
use crate::pill::{rounded_rect, text_width};
use serde::Deserialize;
use serde_json::{Value, json};
use tiny_skia::{PixmapPaint, Transform};

pub fn tool() -> Value {
    json!({
        "type":"function","name":"show",
        "description":"Draw directly over the screen. Replace all art with marks or a small interactive card or a real 3D model. Use actual desktop coordinates for marks. A card with choices waits up to 55s and returns the choice. Never treat a choice as approval. Keep cards short. Only show on request or to explain. Clear removes art. Use rotate to change the current model.",
        "inputSchema":{
            "type":"object","additionalProperties":false,
            "properties":{
                "action":{"type":"string","enum":["draw","card","model","rotate","clear"]},
                "x":{"type":"number","description":"Optional left edge for card or model. Omit x and y to place near right edge."},
                "y":{"type":"number"},
                "marks":{"type":"array","maxItems":20,"items":{
                    "type":"object","additionalProperties":false,
                    "properties":{
                        "target":{"type":"string","description":"Control id from desktop_observe. Use instead of x/y/w/h to point at the exact live control."},
                        "kind":{"type":"string","enum":["arrow","circle","box","line","text","highlight","pen"]},
                        "x":{"type":"number"},"y":{"type":"number"},
                        "w":{"type":"number","description":"Width. For line or arrow this is signed horizontal delta."},
                        "h":{"type":"number","description":"Height. For line or arrow this is signed vertical delta."},
                        "points":{"type":"array","items":{"type":"array","items":{"type":"number"}},"description":"For pen only, absolute [x,y] points."},
                        "color":{"type":"string","description":"peach, mint, gold, violet, sky, white or #RRGGBB"},
                        "text":{"type":"string","description":"For kind text."}
                    },"required":["kind"]
                }},
                "title":{"type":"string"},"body":{"type":"string","description":"Short text. Newlines separate steps."},
                "choices":{"type":"array","items":{"type":"string"},"maxItems":4},
                "bars":{"type":"array","items":{"type":"object","properties":{"label":{"type":"string"},"value":{"type":"number"}},"required":["label","value"],"additionalProperties":false},"description":"Up to six named nonnegative values."},
                "model":{"type":"string","enum":["switch","custom"],"description":"switch is a mechanical keyboard assembly. For everything else compose custom parts."},
                "parts":{"type":"array","maxItems":40,"items":{
                    "type":"object","additionalProperties":false,"required":["shape","size"],
                    "properties":{
                        "shape":{"type":"string","enum":["box","sphere","cylinder","cone","ring"]},
                        "at":{"type":"array","items":{"type":"number"},"description":"[x,y,z], Y is up."},
                        "size":{"type":"array","items":{"type":"number"},"description":"[width,height,depth] before axis rotation."},
                        "axis":{"type":"string","enum":["x","y","z"]},"color":{"type":"string"},"metal":{"type":"number"}
                    }
                }},
                "focus":{"type":"integer","description":"Highlight a zero-based part index. For switch use 0 base, 1 spring, 2 housing, 3 stem, 4 keycap, 5 contacts. Use -1 to clear."},
                "yaw":{"type":"number","description":"Absolute degrees"},"tilt":{"type":"number"},"expanded":{"type":"boolean"}
            },"required":["action"]
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: Action,
    x: Option<f32>,
    y: Option<f32>,
    #[serde(default)]
    marks: Vec<Mark>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    choices: Vec<String>,
    #[serde(default)]
    bars: Vec<Bar>,
    model: Option<ModelKind>,
    #[serde(default)]
    parts: Vec<Part>,
    yaw: Option<f32>,
    tilt: Option<f32>,
    expanded: Option<bool>,
    focus: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ModelKind {
    Switch,
    Custom,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Draw,
    Card,
    Model,
    Rotate,
    Clear,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Circle,
    Box,
    Highlight,
    Arrow,
    Line,
    Text,
    Pen,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bar {
    label: String,
    value: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    kind: Kind,
    x: Option<f32>,
    y: Option<f32>,
    w: Option<f32>,
    h: Option<f32>,
    #[serde(default)]
    points: Vec<[f32; 2]>,
    text: Option<String>,
    color: Option<String>,
}

fn screen(x: f32, y: f32) -> Result<[f32; 2], String> {
    if x.abs() <= 65000. && y.abs() <= 65000. { Ok([x, y]) } else { Err("Off-screen coordinates".into()) }
}

impl Request {
    fn anchor(&self) -> Result<Anchor, String> {
        match (self.x, self.y) {
            (None, None) => Ok(Anchor::Side),
            (Some(x), Some(y)) => {
                screen(x, y)?;
                Ok(Anchor::At(x, y))
            }
            _ => Err("Set both x and y, or omit them".into()),
        }
    }
}

fn clean(text: &str, max: usize) -> Result<(), String> {
    if text.chars().count() > max
        || text
            .chars()
            .any(|v| (v.is_control() && v != '\n') || matches!(v,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(format!("Use at most {max} plain text characters"));
    }
    Ok(())
}

impl Mark {
    fn draw(&self) -> Result<Frame, String> {
        let c = color(self.color.as_deref())?;
        if matches!(self.kind, Kind::Pen) {
            if !(2..=256).contains(&self.points.len()) {
                return Err("A stroke needs 2–256 points".into());
            }
            let mut x = f32::INFINITY;
            let mut y = x;
            let mut right = -x;
            let mut bottom = right;
            for &[px, py] in &self.points {
                screen(px, py)?;
                x = x.min(px);
                y = y.min(py);
                right = right.max(px);
                bottom = bottom.max(py);
            }
            let mut canvas = Canvas::new(right - x + 14., bottom - y + 14., Anchor::At(x - 7., y - 7.))?;
            let points = self.points.iter().map(|p| [p[0] - x + 7., p[1] - y + 7.]).collect::<Vec<_>>();
            canvas.line(line(&points), 6., DARK, 145);
            canvas.path(&points, 3.4, c);
            return Ok(canvas.frame);
        }
        let [x, y] = screen(self.x.ok_or("Need x")?, self.y.ok_or("Need y")?)?;
        if matches!(self.kind, Kind::Text) {
            let content = self.text.as_deref().filter(|s| !s.trim().is_empty()).ok_or("Need text")?;
            clean(content, 300)?;
            let rows = lines(content, self.w.unwrap_or(310.).clamp(60., 560.), 17.);
            if rows.len() > 10 {
                return Err("Use a shorter label".into());
            }
            let w = rows.iter().map(|line| text_width(line, 17.)).fold(8., f32::max) + 30.;
            let h = rows.len() as f32 * 21. + 16.;
            let mut canvas = Canvas::new(w + 16., h + 16., Anchor::At(x - 8., y - 8.))?;
            canvas.panel([8., 7., w, h], 12.);
            canvas.rect([10., 15., 3., h - 16.], 1.5, c, 255);
            for (i, row) in rows.iter().enumerate() {
                canvas.label(row, 24., 31. + i as f32 * 21., 17., PAPER);
            }
            return Ok(canvas.frame);
        }
        let (w, h) = (self.w.ok_or("Need w")?, self.h.ok_or("Need h")?);
        screen(x + w, y + h)?;
        let linear = matches!(self.kind, Kind::Arrow | Kind::Line);
        if (linear && w.hypot(h) < 4.) || (!linear && (w < 4. || h < 4.)) {
            return Err("The drawing must be at least four pixels".into());
        }
        let pad = if linear { 26. } else { 8. };
        let mut canvas =
            Canvas::new(w.abs() + 2. * pad, h.abs() + 2. * pad, Anchor::At(x + w.min(0.) - pad, y + h.min(0.) - pad))?;
        let a = [pad - w.min(0.), pad - h.min(0.)];
        let b = [a[0] + w, a[1] + h];
        let path = match self.kind {
            Kind::Circle => oval([pad, pad, w, h]),
            Kind::Arrow => arrow(a, b),
            Kind::Line => line(&[a, b]),
            _ => rounded_rect(pad, pad, w, h, (w.min(h) / 3.).min(12.)),
        };
        if matches!(self.kind, Kind::Highlight) {
            canvas.fill(path.clone(), c, 65);
        }
        canvas.line(path.clone(), 6., [16, 14, 20], 145);
        canvas.line(path, 3.4, c, 255);
        Ok(canvas.frame)
    }
}

#[derive(Clone, Default)]
pub struct Board {
    revision: u64,
    visible: bool,
    choices: Vec<String>,
    object: Option<Object>,
    title: String,
    position: Option<Anchor>,
}

impl Board {
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub fn update(&mut self, args: Value) -> Result<Vec<Frame>, String> {
        if args.to_string().len() > 32768 {
            return Err("Use a smaller drawing".into());
        }
        let req: Request = serde_json::from_value(args).map_err(|e| e.to_string())?;
        let mut next = Self { revision: self.revision.wrapping_add(1), visible: true, ..Self::default() };
        clean(&req.title, 90)?;
        let frames = match req.action {
            Action::Clear => {
                next.visible = false;
                vec![]
            }
            Action::Draw => {
                if !(1..=20).contains(&req.marks.len()) {
                    return Err("Use 1–20 marks".into());
                }
                let mut frames = vec![];
                let mut remaining = 24_000_000usize;
                for mark in req.marks {
                    let frame = mark.draw()?;
                    remaining = remaining.checked_sub(frame.pixels.data().len()).ok_or("Use smaller marks")?;
                    frames.push(frame);
                }
                frames
            }
            Action::Card => {
                let frame = card(&req, next.revision)?;
                next.choices = req.choices;
                vec![frame]
            }
            Action::Model => {
                let mut obj = match req.model {
                    Some(ModelKind::Switch) => Object::switch(req.expanded.unwrap_or(true)),
                    _ => Object::parts(&req.parts)?,
                };
                obj.focus = req.focus.and_then(|v| usize::try_from(v).ok());
                obj.pose(req.yaw, req.tilt, req.expanded);
                next.position = Some(req.anchor()?);
                next.title = req.title;
                next.object = Some(obj);
                vec![next.model_frame()?]
            }
            Action::Rotate => {
                next = self.clone();
                let object = next.object.as_mut().ok_or("No visible model")?;
                if let Some(focus) = req.focus {
                    object.focus = usize::try_from(focus).ok();
                }
                object.pose(req.yaw, req.tilt, req.expanded);
                vec![next.model_frame()?]
            }
        };
        *self = next;
        Ok(frames)
    }

    pub fn turn(&mut self, action: Turn) -> Result<Frame, String> {
        let mut next = self.clone();
        next.object.as_mut().ok_or("No visible model")?.step(action);
        let frame = next.model_frame()?;
        *self = next;
        Ok(frame)
    }

    pub fn choose(&self, revision: u64, index: usize) -> Option<&str> {
        (revision == self.revision).then(|| self.choices.get(index)).flatten().map(String::as_str)
    }

    fn model_frame(&self) -> Result<Frame, String> {
        let model = self.object.as_ref().ok_or("No model")?;
        let mut canvas = Canvas::scaled(360., 428., self.position.unwrap_or(Anchor::Side), 2.)?;
        let scale = canvas.frame.scale;
        let piece = model.render((340. * scale) as u32, (340. * scale) as u32)?;
        canvas.frame.pixels.draw_pixmap(
            (10. * scale) as i32,
            (31. * scale) as i32,
            piece.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        let title = if self.title.is_empty() { "3D model" } else { &self.title };
        if text_width(title, 16.) > 295. {
            return Err("Shorten the model title".into());
        }
        let w = text_width(title, 16.) + 54.;
        let left = (360. - w) / 2.;
        canvas.panel([left, 6., w, 30.], 15.);
        canvas.label(title, left + 13., 26., 16., PAPER);
        canvas.close(left + w - 16., 21.);
        let (x, width) = if model.expanded.is_some() { (34., 292.) } else { (88., 184.) };
        canvas.panel([x, 370., width, 46.], 23.);
        for (i, (label, dir)) in [("Left", Turn::Left), ("Tilt", Turn::Tilt), ("Right", Turn::Right)].iter().enumerate()
        {
            canvas.button([x + 7. + i as f32 * 58., 377., 54., 32.], label, false, Tap::Turn(*dir));
        }
        if let Some(open) = model.expanded {
            canvas.button(
                [x + 181., 377., 103., 32.],
                if open { "Assemble" } else { "Separate" },
                true,
                Tap::Turn(Turn::Separate),
            );
        }
        Ok(canvas.frame)
    }
}

fn card(req: &Request, revision: u64) -> Result<Frame, String> {
    clean(&req.body, 650)?;
    if req.choices.len() > 4 || req.bars.len() > 6 {
        return Err("Up to four choices and six bars".into());
    }
    if req.title.is_empty() && req.body.is_empty() && req.bars.is_empty() {
        return Err("Give the card a title, message or values".into());
    }
    let title = lines(&req.title, 286., 20.);
    let body = lines(&req.body, 306., 16.);
    let height = 52.
        + title.len() as f32 * 25.
        + body.len() as f32 * 21.
        + req.choices.len() as f32 * 40.
        + req.bars.len() as f32 * 39.;
    if height > 590. {
        return Err("Shorten the text so it fits on one card".into());
    }
    let mut canvas = Canvas::new(364., height + 20., req.anchor()?)?;
    canvas.panel([8., 6., 348., height], 19.);
    canvas.close(332., 29.);
    let mut y = 35.;
    for row in title {
        canvas.label(&row, 28., y, 20., PAPER);
        y += 25.;
    }
    if req.title.is_empty() {
        y += 9.;
    }
    for row in body {
        canvas.label(&row, 28., y, 16., QUIET);
        y += 21.;
    }
    let max = req.bars.iter().map(|b| b.value).fold(0., f32::max);
    for bar in &req.bars {
        clean(&bar.label, 48)?;
        if !(0.0..=1e10).contains(&bar.value) || text_width(&bar.label, 15.) > 180. {
            return Err("Use short labels and nonnegative, finite values".into());
        }
        canvas.label(&bar.label, 28., y + 3., 15., PAPER);
        let value = bar.value.to_string();
        if text_width(&value, 15.) > 114. {
            return Err("Round long values before showing".into());
        }
        canvas.label(&value, 334. - text_width(&value, 15.), y + 3., 15., PAPER);
        canvas.rect([28., y + 12., 306., 5.], 2.5, QUIET, 51);
        if max > 0. && bar.value > 0. {
            let width = (306. * bar.value / max).max(2.);
            canvas.rect([28., y + 12., width, 5.], (width / 2.).min(2.5), PEACH, 255);
        }
        y += 39.;
    }
    for (index, label) in req.choices.iter().enumerate() {
        clean(label, 60)?;
        if label.trim().is_empty() || text_width(label, 15.) > 274. || label.contains('\n') {
            return Err("Use short, single-line choices".into());
        }
        canvas.button([26., y, 312., 34.], label, index == 0, Tap::Choice { revision, index });
        y += 40.;
    }
    Ok(canvas.frame)
}
