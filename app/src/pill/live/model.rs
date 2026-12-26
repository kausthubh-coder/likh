//! Geometry for Likh's exploded mechanical key study. Units are relative to the stem.
use std::f32::consts::{PI, TAU};
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Default, Debug)]
pub struct V(pub f32, pub f32, pub f32);
impl Add for V {
    type Output = V;
    fn add(self, o: V) -> V {
        V(self.0 + o.0, self.1 + o.1, self.2 + o.2)
    }
}
impl Sub for V {
    type Output = V;
    fn sub(self, o: V) -> V {
        V(self.0 - o.0, self.1 - o.1, self.2 - o.2)
    }
}
impl Mul<f32> for V {
    type Output = V;
    fn mul(self, k: f32) -> V {
        V(self.0 * k, self.1 * k, self.2 * k)
    }
}
impl V {
    pub fn dot(self, o: V) -> f32 {
        self.0 * o.0 + self.1 * o.1 + self.2 * o.2
    }
    pub fn normalized(self) -> V {
        self * (1.0 / self.dot(self).max(1e-8).sqrt())
    }
    pub fn cross(self, o: V) -> V {
        V(self.1 * o.2 - self.2 * o.1, self.2 * o.0 - self.0 * o.2, self.0 * o.1 - self.1 * o.0)
    }
}
#[derive(Clone, Copy)]
pub struct Vertex {
    pub p: V,
    pub n: V,
}
type Loop = Vec<Vertex>;
#[derive(Clone, Copy)]
pub struct Mat {
    pub rgb: V,
    pub metal: f32,
}
const fn paint(r: u8, g: u8, b: u8, m: f32) -> Mat {
    Mat { rgb: V(r as f32, g as f32, b as f32), metal: m }
}
const MILK: Mat = paint(249, 241, 222, 0.04);
const SAND: Mat = paint(194, 170, 145, 0.1);
const INK: Mat = paint(42, 51, 67, 0.28);
const GRAPHITE: Mat = paint(64, 76, 94, 0.37);
const EDGE: Mat = paint(109, 128, 144, 0.5);
const DEEP: Mat = paint(20, 24, 33, 0.25);
const ROSE: Mat = paint(247, 119, 77, 0.14);
const SPICE: Mat = paint(201, 70, 40, 0.21);
const BRASS: Mat = paint(246, 177, 74, 0.91);
const COPPER: Mat = paint(218, 112, 58, 0.8);
const NICKEL: Mat = paint(185, 198, 210, 0.87);

#[derive(Clone, Copy)]
pub struct Tri(pub [Vertex; 3], pub Mat, pub usize);
#[derive(Default)]
pub struct Model {
    pub triangles: Vec<Tri>,
    pub(super) group: usize,
}
impl Model {
    fn tri(&mut self, a: Vertex, b: Vertex, c: Vertex, m: Mat) {
        self.triangles.push(Tri([a, b, c], m, self.group));
    }
    pub(super) fn join(&mut self, lower: &Loop, upper: &Loop, m: Mat) {
        for i in 0..lower.len() {
            let k = (i + 1) % lower.len();
            self.tri(lower[i], upper[i], upper[k], m);
            self.tri(lower[i], upper[k], lower[k], m)
        }
    }
    fn seal(&mut self, ring: &Loop, c: V, up: bool, mat: Mat) {
        let n = V(0., if up { 1. } else { -1. }, 0.);
        for i in 0..ring.len() {
            let mut a = Vertex { p: ring[i].p, n };
            let mut b = Vertex { p: ring[(i + 1) % ring.len()].p, n };
            if up {
                std::mem::swap(&mut a, &mut b)
            }
            self.tri(Vertex { p: c, n }, a, b, mat)
        }
    }
    // Each row is (height, width, depth, corner radius, upward normal component).
    fn mold(&mut self, x: f32, z: f32, rows: &[(f32, f32, f32, f32, f32)], m: Mat, segments: usize) {
        let mut prev = vec![];
        for (i, &(y, w, d, r, ny)) in rows.iter().enumerate() {
            let mut ring = Vec::new();
            let r = r.min(w * 0.5).min(d * 0.5);
            for k in 0..4 {
                let a = if k == 0 || k == 3 { 1. } else { -1. };
                let b = if k == 0 || k == 1 { 1. } else { -1. };
                for s in 0..=segments {
                    let t = (k as f32 + s as f32 / segments as f32) * PI * 0.5;
                    let (sin, cos) = t.sin_cos();
                    let h = (1. - ny * ny).max(0.).sqrt();
                    ring.push(Vertex {
                        p: V(x + a * (w * 0.5 - r) + cos * r, y, z + b * (d * 0.5 - r) + sin * r),
                        n: V(cos * h, ny, sin * h),
                    });
                }
            }
            if i == 0 {
                self.seal(&ring, V(x, y, z), false, m)
            } else {
                self.join(&prev, &ring, m)
            }
            if i == rows.len() - 1 {
                self.seal(&ring, V(x, y, z), true, m)
            }
            prev = ring;
        }
    }
    pub(super) fn block(&mut self, at: V, size: V, r: f32, b: f32, m: Mat) {
        let V(x, y, z) = at;
        let V(w, h, d) = size;
        let b = b.min(h * 0.48).min(d * 0.46).min(w * 0.46);
        let lo = y - h * 0.5;
        let hi = y + h * 0.5;
        self.mold(
            x,
            z,
            &[
                (lo, w - 2. * b, d - 2. * b, (r - b).max(0.001), -1.),
                (lo + b, w, d, r, 0.),
                (hi - b, w, d, r, 0.),
                (hi - b * 0.22, w - b * 0.56, d - b * 0.56, (r - b * 0.28).max(0.001), 0.7),
                (hi, w - 2. * b, d - 2. * b, (r - b).max(0.001), 1.),
            ],
            m,
            if r > 0.11 { 6 } else { 3 },
        )
    }
    fn coil(&mut self, base: f32, top: f32) {
        let mut prev = vec![];
        let spin = TAU * 6.5;
        let radius = 0.417;
        for i in 0..=280 {
            let f = i as f32 / 280.;
            let (s, c) = (f * spin).sin_cos();
            let p = V(radius * c, base + (top - base) * f, radius * s);
            let tangent = V(-radius * s * spin, top - base, radius * c * spin).normalized();
            let side = V(c, 0., s);
            let up = tangent.cross(side);
            let mut ring = Vec::with_capacity(12);
            for k in 0..12 {
                let (sn, cs) = (k as f32 * TAU / 12.).sin_cos();
                let n = side * cs + up * sn;
                ring.push(Vertex { p: p + n * 0.054, n });
            }
            if i > 0 {
                self.join(&prev, &ring, BRASS)
            }
            prev = ring;
        }
    }
    pub fn new(exploded: bool) -> Self {
        let mut a = Self::default();
        let e = if exploded { 1. } else { 0. };
        let b = -1.06 - 1.30 * e;
        let mid = -0.25 + 0.444 * e;
        let k = 0.51 + 1.31 * e;
        // Lower shell and locating pin.
        a.group = 0;
        a.block(V(0., b - 0.12, 0.), V(2.38, 0.62, 2.38), 0.19, 0.082, INK);
        a.block(V(0., b + 0.09, 0.), V(2.68, 0.16, 2.68), 0.18, 0.048, GRAPHITE);
        a.block(V(0., b + 0.18, 0.), V(2.45, 0.07, 2.45), 0.14, 0.028, EDGE);
        a.block(V(0., b + 0.222, 0.), V(2.15, 0.045, 2.15), 0.19, 0.012, DEEP);
        a.block(V(0., b - 0.47, 0.), V(0.58, 0.62, 0.58), 0.295, 0.06, DEEP);
        a.block(V(0., b + 0.275, 0.), V(1.16, 0.14, 1.16), 0.6, 0.04, GRAPHITE);
        a.block(V(0., b + 0.34, 0.), V(0.56, 0.34, 0.56), 0.295, 0.035, INK);
        for sign in [-1., 1.] {
            a.block(V(sign * 0.784, b - 0.62, 0.213 * sign), V(0.17, 0.74, 0.12), 0.025, 0.022, BRASS);
            a.group = 5;
            a.block(V(sign * 0.87, b + 0.36, -0.16), V(0.14, 0.345, 0.94), 0.034, 0.032, COPPER);
            a.block(V(sign * 0.81, b + 0.53, -0.16), V(0.245, 0.067, 0.86), 0.031, 0.02, BRASS);
            a.group = 0;
            a.block(V(sign * 1.15, b - 0.15, 0.), V(0.196, 0.42, 0.78), 0.043, 0.036, GRAPHITE);
            for j in [-1., 1.] {
                a.block(V(sign * 0.89, b + 0.276, j * 0.892), V(0.245, 0.108, 0.245), 0.125, 0.026, NICKEL);
                a.block(V(sign * 0.89, b + 0.336, j * 0.892), V(0.125, 0.018, 0.034), 0.019, 0.008, DEEP);
            }
        }
        a.group = 1;
        a.coil(b + 0.347, mid - 0.41);
        // Housing and sliders.
        a.group = 2;
        a.block(V(0., mid - 0.27, 0.), V(2.51, 0.30, 2.51), 0.16, 0.048, INK);
        a.block(V(0., mid - 0.149, 0.), V(2.70, 0.19, 2.70), 0.178, 0.055, EDGE);
        a.block(V(0., mid, 0.), V(2.33, 0.30, 2.33), 0.146, 0.064, GRAPHITE);
        a.block(V(0., mid + 0.158, 0.), V(1.59, 0.096, 1.59), 0.18, 0.041, DEEP);
        for i in [-1., 1.] {
            for j in [-1., 1.] {
                a.block(V(i * 1.05, mid - 0.255, j * 0.68), V(0.28, 0.605, 0.308), 0.051, 0.044, GRAPHITE);
                a.block(V(i * 0.90, mid + 0.15, j * 0.90), V(0.21, 0.087, 0.21), 0.105, 0.04, INK);
            }
            a.block(V(0., mid - 0.208, i * 1.232), V(1.06, 0.38, 0.13), 0.044, 0.028, INK);
            a.block(V(0., mid - 0.22, i * 1.30), V(0.81, 0.155, 0.08), 0.027, 0.019, EDGE);
        }
        a.group = 3;
        a.block(V(0., mid + 0.251, 0.), V(1.24, 0.39, 1.24), 0.15, 0.06, SPICE);
        a.block(V(0., mid + 0.54, 0.), V(1.14, 0.531, 0.39), 0.047, 0.038, ROSE);
        a.block(V(0., mid + 0.54, 0.), V(0.39, 0.532, 1.14), 0.047, 0.038, ROSE);
        // Sculpted PBT key and five inset accent bars.
        a.group = 4;
        a.block(V(0., k - 0.117, 0.), V(0.98, 0.278, 0.98), 0.49, 0.037, SAND);
        a.mold(
            0.,
            0.,
            &[
                (k - 0.02, 3.12, 3.12, 0.22, -1.),
                (k + 0.01, 3.25, 3.25, 0.27, -0.63),
                (k + 0.08, 3.3, 3.3, 0.29, 0.01),
                (k + 0.23, 3.23, 3.23, 0.31, 0.19),
                (k + 0.985, 2.79, 2.79, 0.33, 0.31),
                (k + 1.083, 2.69, 2.69, 0.34, 0.56),
                (k + 1.142, 2.56, 2.56, 0.35, 0.89),
                (k + 1.167, 2.37, 2.37, 0.315, 1.),
            ],
            MILK,
            10,
        );
        for (i, h) in [0.40, 0.82, 0.55, 0.82, 0.40].into_iter().enumerate() {
            a.block(V((i as f32 - 2.) * 0.245, k + 1.174, 0.), V(0.14, 0.023, h), 0.07, 0.009, SPICE);
        }
        a
    }
}
