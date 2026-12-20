//! Projective texture coordinates for camera-space ground triangles.

pub(super) type Point = (f32, f32, f32);

pub(super) struct UvPlane {
    d: Point,
    nu: Point,
    nv: Point,
}

impl UvPlane {
    pub fn new(origin: Point, b: Point, c: Point) -> Self {
        let (ax, ay, az) = origin;
        let (bx, by, bz) = b;
        let (cx, cy, cz) = c;
        let h = (cx - ax, cy - ay, cz - az);
        let v = (bx - ax, by - ay, bz - az);
        let d = cross(h, v);
        let nu = cross(v, origin);
        let nv = cross(origin, h);
        Self { d, nu, nv }
    }

    pub fn project(&self, p: Point) -> (f32, f32) {
        let den = (dot(self.d, p)).max(1e-6);
        (dot(self.nu, p) / den, dot(self.nv, p) / den)
    }

    pub fn project_packed(&self, p: Point) -> (u32, u32) {
        let (u, v) = self.project(p);
        (pack(u), pack(v))
    }
}

pub(super) fn pack(t: f32) -> u32 {
    (t.abs() * 256.0).clamp(0.0, 255.0) as u32
}

fn cross(a: Point, b: Point) -> Point {
    (
        a.1 * b.2 - a.2 * b.1,
        a.2 * b.0 - a.0 * b.2,
        a.0 * b.1 - a.1 * b.0,
    )
}

fn dot(a: Point, b: Point) -> f32 {
    a.0 * b.0 + a.1 * b.1 + a.2 * b.2
}
