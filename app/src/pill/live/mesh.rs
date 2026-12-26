//! Meshes are generated and lit here. No GPU context, external texture requests or embedded browser.
use super::model::{Mat, Model, Tri, V, Vertex};
use serde::Deserialize;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Shape {
    Box,
    Sphere,
    Cylinder,
    Cone,
    Ring,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Axis {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    shape: Shape,
    #[serde(default)]
    at: [f32; 3],
    size: [f32; 3],
    color: Option<String>,
    axis: Option<Axis>,
    metal: Option<f32>,
}

fn vector([x, y, z]: [f32; 3]) -> V {
    V(x, y, z)
}

impl Axis {
    fn orient(self, V(x, y, z): V) -> V {
        match self {
            Self::X => V(y, -x, z),
            Self::Y => V(x, y, z),
            Self::Z => V(x, -z, y),
        }
    }
}

impl Part {
    fn build(&self, target: &mut Model) -> Result<(), String> {
        if self.size.iter().any(|v| !(0.001..=1000.).contains(v))
            || self.at.iter().any(|v| !(-1000.0..=1000.).contains(v))
        {
            return Err("Use positive sizes and coordinates within 1000 units".into());
        }
        let start = target.triangles.len();
        let rgb = super::color(self.color.as_deref())?;
        let m = Mat {
            rgb: V(rgb[0].into(), rgb[1].into(), rgb[2].into()),
            metal: self.metal.unwrap_or(0.12).clamp(0., 1.),
        };
        let [w, h, d] = self.size;
        if matches!(self.shape, Shape::Box) {
            let r = w.min(h).min(d) * 0.055;
            target.block(V::default(), vector(self.size), r, r * 0.5, m);
        } else {
            let sections = match self.shape {
                Shape::Sphere => 18,
                Shape::Ring => 14,
                _ => 5,
            };
            let mut prev = vec![];
            for i in 0..=sections {
                let t = i as f32 / sections as f32;
                let mut row = Vec::with_capacity(28);
                for k in 0..28 {
                    let (s, c) = (TAU * k as f32 / 28.).sin_cos();
                    let (radius, y, radial, up) = match self.shape {
                        Shape::Sphere => {
                            let (v, r) = (PI * t - FRAC_PI_2).sin_cos();
                            (r, v, r, v)
                        }
                        Shape::Ring => {
                            let (v, r) = (TAU * t).sin_cos();
                            (0.75 + 0.25 * r, v, r, 0.25 * v)
                        }
                        _ => {
                            let top = if matches!(self.shape, Shape::Cone) { 0.001 } else { 1.0 };
                            let cap = if top < 1. { 0.5 } else { 0. };
                            [
                                (0., -1., 0., -1.),
                                (1., -1., 0., -1.),
                                (1., -1., 1., cap),
                                (top, 1., 1., cap),
                                (top, 1., 0., 1.),
                                (0., 1., 0., 1.),
                            ][i]
                        }
                    };
                    row.push(Vertex {
                        p: V(w * radius * c, h * y, d * radius * s) * 0.5,
                        n: V(radial * c / w, up / h, radial * s / d).normalized(),
                    });
                }
                if !prev.is_empty() {
                    target.join(&prev, &row, m);
                }
                prev = row;
            }
        }
        let axis = self.axis.unwrap_or(Axis::Y);
        for Tri(t, _, _) in &mut target.triangles[start..] {
            for v in t {
                v.p = axis.orient(v.p) + vector(self.at);
                v.n = axis.orient(v.n);
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Object {
    model: Arc<Model>,
    center: V,
    radius: f32,
    yaw: f32,
    pitch: f32,
    pub expanded: Option<bool>,
    pub focus: Option<usize>,
}

impl Object {
    pub fn switch(expanded: bool) -> Self {
        Self {
            model: Arc::new(Model::new(expanded)),
            center: V(0., -0.092, 0.),
            radius: if expanded { 3.46 } else { 2.55 },
            yaw: 0.53,
            pitch: 0.4,
            expanded: Some(expanded),
            focus: None,
        }
    }
    pub fn parts(parts: &[Part]) -> Result<Self, String> {
        if !(1..=40).contains(&parts.len()) {
            return Err("Supply 1–40 parts for a 3D model".into());
        }
        let mut model = Model::default();
        for (index, p) in parts.iter().enumerate() {
            model.group = index;
            p.build(&mut model)?;
        }
        Self::from_mesh(model)
    }

    fn from_mesh(model: Model) -> Result<Self, String> {
        let points = || model.triangles.iter().flat_map(|tri| tri.0.iter().map(|v| v.p));
        let mut low = V(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut high = low * -1.;
        for V(x, y, z) in points() {
            low = V(low.0.min(x), low.1.min(y), low.2.min(z));
            high = V(high.0.max(x), high.1.max(y), high.2.max(z));
        }
        let center = (low + high) * 0.5;
        let radius = points()
            .map(|point| {
                let d = point - center;
                d.dot(d)
            })
            .fold(0.0, f32::max)
            .sqrt();
        if !radius.is_finite() || radius < 0.0001 {
            return Err("The model has no usable geometry".into());
        }
        Ok(Self { model: Arc::new(model), center, radius, yaw: 0.5, pitch: 0.38, expanded: None, focus: None })
    }

    pub fn pose(&mut self, yaw: Option<f32>, tilt: Option<f32>, expanded: Option<bool>) {
        if let (Some(now), Some(want)) = (self.expanded, expanded)
            && now != want
        {
            let next = Self::switch(want);
            self.model = next.model;
            self.radius = next.radius;
            self.expanded = Some(want);
        }
        if let Some(angle) = yaw {
            self.yaw = (angle % 360.).to_radians();
        }
        if let Some(angle) = tilt {
            self.pitch = angle.clamp(-89., 89.).to_radians();
        }
    }

    pub fn step(&mut self, action: super::Turn) {
        match action {
            super::Turn::Left => self.yaw -= 0.48,
            super::Turn::Right => self.yaw += 0.48,
            super::Turn::Tilt => self.pitch = if self.pitch > 0.95 { -0.28 } else { self.pitch + 0.34 },
            super::Turn::Separate => self.pose(None, None, self.expanded.map(|v| !v)),
        }
    }
}

#[derive(Clone, Copy)]
struct Camera {
    sy: f32,
    cy: f32,
    sp: f32,
    cp: f32,
    origin: V,
    zoom: f32,
    width: f32,
    height: f32,
}
impl Camera {
    fn new(yaw: f32, pitch: f32, origin: V, zoom: f32, width: usize, height: usize) -> Self {
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        Self { sy, cy, sp, cp, origin, zoom, width: width as f32, height: height as f32 }
    }
    fn rotate(self, V(x, y, z): V) -> V {
        let zz = z * self.cy - x * self.sy;
        V(x * self.cy + z * self.sy, y * self.cp - zz * self.sp, y * self.sp + zz * self.cp)
    }
    fn project(self, v: V) -> V {
        let V(x, y, z) = self.rotate(v - self.origin);
        V(self.width * 0.5 + x * self.zoom, self.height * 0.5 - y * self.zoom, z)
    }
}

fn paint_pixel(m: Mat, n: V, v: V) -> V {
    let key = n.dot(V(-0.50, 0.773, 0.39)).max(0.);
    let rim = n.dot(V(0.812, 0.28, -0.51)).max(0.);
    let softbox = n.dot(V(0.31, 0.891, 0.33)).max(0.);
    let front = n.2.max(0.);
    let spec = n.dot(V(-0.303, 0.461, 0.834)).max(0.);
    let edge = n.dot(V(0.78, 0.24, 0.573)).max(0.);
    let f = (1. - front) * (1. - front);
    let a = 0.47 + 0.28 * front + 0.422 * key + 0.096 * softbox;
    let glint = (spec.powi(26) * 0.6 + edge.powi(54)) * m.metal;
    let shine = 0.076 * spec.powi(14) + (0.105 + 0.29 * m.metal) * f + 0.047 * rim + 0.23 * glint;
    let env = (n.1 * 1.9 + n.0 * 0.55).abs().min(1.);
    let temper = 1. - m.metal * 0.42 * (1. - env);
    let c = m.rgb * (a * temper);
    let bounce = V(23., 32., 47.) * ((1. - n.1).max(0.) * 0.19);
    let ambient = if v.1 < -1.81 && v.1 > -2.26 { 0.877 } else { 1. };
    (c + V(218., 225., 240.) * shine + V(244., 231., 185.) * glint + bounce) * ambient
}
impl Object {
    /// Software depth test. The fragment budget also bounds imported meshes with overlapping faces.
    pub fn render(&self, width: u32, height: u32) -> Result<tiny_skia::Pixmap, String> {
        let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or("Invalid model viewport")?;
        let (width, height) = (width as usize, height as usize);
        let pixels_per_unit = width.min(height) as f32 * 0.46 / self.radius;
        let camera = Camera::new(self.yaw, self.pitch, self.center, pixels_per_unit, width, height);
        let mut depth_buffer = vec![f32::NEG_INFINITY; width * height];
        let mut budget = width * height * 56;
        let mut drawn = false;
        for &Tri(t, mut mat, part) in &self.model.triangles {
            if let Some(focus) = self.focus {
                if focus == part {
                    mat.rgb = V(255., 164., 61.);
                    mat.metal = 0.5;
                } else {
                    let l = mat.rgb.dot(V(0.22, 0.67, 0.11));
                    mat.rgb = mat.rgb * 0.18 + V(l, l, l) * 0.38;
                    mat.metal *= 0.28;
                }
            }
            let nr = t.map(|a| camera.rotate(a.n));
            if nr.iter().all(|n| n.2 < -0.015) {
                continue;
            }
            let [a, b, c] = t.map(|v| camera.project(v.p));
            let e = b - a;
            let d = c - a;
            let det = e.0 * d.1 - e.1 * d.0;
            if det.abs() < 1e-5 {
                continue;
            }
            let lo_x = a.0.min(b.0).min(c.0).floor().max(0.) as usize;
            let hi_x = (a.0.max(b.0).max(c.0).ceil() as usize).min(width - 1);
            let lo_y = a.1.min(b.1).min(c.1).floor().max(0.) as usize;
            let hi_y = (a.1.max(b.1).max(c.1).ceil() as usize).min(height - 1);
            if hi_x < lo_x || hi_y < lo_y {
                continue;
            }
            budget = budget
                .checked_sub((hi_x - lo_x + 1) * (hi_y - lo_y + 1))
                .ok_or("The model has too many overlapping faces")?;
            let inv = 1. / det;
            let colors = [0, 1, 2].map(|i| paint_pixel(mat, nr[i], t[i].p));
            let ua = d.1 * inv;
            let ub = -d.0 * inv;
            let va = -e.1 * inv;
            let vb = e.0 * inv;
            for y in lo_y..=hi_y {
                let dy = y as f32 + 0.5 - a.1;
                for x in lo_x..=hi_x {
                    let dx = x as f32 + 0.5 - a.0;
                    let u = dx * ua + dy * ub;
                    let v = dx * va + dy * vb;
                    let w = 1. - u - v;
                    if u < -0.00005 || v < -0.00005 || w < -0.00005 {
                        continue;
                    }
                    let i = y * width + x;
                    let depth = a.2 + u * e.2 + v * d.2;
                    if depth <= depth_buffer[i] {
                        continue;
                    }
                    depth_buffer[i] = depth;
                    drawn = true;
                    let V(r, g, b) = colors[0] * w + colors[1] * u + colors[2] * v;
                    pixels.data_mut()[i * 4..i * 4 + 4].copy_from_slice(&[r as u8, g as u8, b as u8, 255]);
                }
            }
        }
        if !drawn {
            return Err("No visible faces at this angle".into());
        }
        Ok(pixels)
    }
}
