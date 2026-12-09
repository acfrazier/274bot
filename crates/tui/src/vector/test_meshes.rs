//! Synthetic wireframes for the tests: no cache is read.
//!
//! Winding follows the model demo's convention (a face is front-facing when
//! its projected vertices run counter-clockwise, `y` up, camera looking
//! along `+z`).

use super::model::Wireframe;

/// A quad of `width` by `height` in the `x`-`y` plane (`y` up), facing a
/// camera that looks along `+z` from the near side.
pub fn quad(width: f32, height: f32) -> Wireframe {
    let (w, h) = (width / 2.0, height / 2.0);
    Wireframe::from_triangles(
        vec![[-w, -h, 0.0], [w, -h, 0.0], [w, h, 0.0], [-w, h, 0.0]],
        vec![[0, 1, 2], [0, 2, 3]],
    )
}

/// An axis-aligned cube of side `size` (eight shared vertices), every face
/// front-facing from outside.
pub fn cube(size: f32) -> Wireframe {
    let h = size / 2.0;
    let sign = |bit: u32, index: u32| if index & bit != 0 { h } else { -h };
    let vertices = (0..8)
        .map(|i| [sign(1, i), sign(2, i), sign(4, i)])
        .collect();
    let mut faces = Vec::new();
    // (outward normal, u, v) with u x v = normal (right-handed).
    let axes: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
    ];
    for (n, u, v) in axes {
        let corner = |su: f32, sv: f32| {
            let at = |axis: usize| n[axis] + su * u[axis] + sv * v[axis];
            u32::from(at(0) > 0.0) | u32::from(at(1) > 0.0) << 1 | u32::from(at(2) > 0.0) << 2
        };
        let quad = [
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ];
        // Right-handed counter-clockwise is the inward winding of the
        // demo's left-handed view, so the triangles run the other way.
        faces.push([quad[0], quad[2], quad[1]]);
        faces.push([quad[0], quad[3], quad[2]]);
    }
    Wireframe::from_triangles(vertices, faces)
}

/// A bumpy `n` by `n` quad grid (`2 n n` triangles): creases everywhere,
/// for a mesh of a chosen size.
pub fn grid(n: usize) -> Wireframe {
    let mut vertices = Vec::with_capacity((n + 1) * (n + 1));
    for row in 0..=n {
        for col in 0..=n {
            let bump = if (row + col) % 2 == 0 { 0.6 } else { 0.0 };
            vertices.push([col as f32, bump, row as f32]);
        }
    }
    let at = |row: usize, col: usize| (row * (n + 1) + col) as u32;
    let mut faces = Vec::with_capacity(2 * n * n);
    for row in 0..n {
        for col in 0..n {
            faces.push([at(row, col), at(row + 1, col), at(row + 1, col + 1)]);
            faces.push([at(row, col), at(row + 1, col + 1), at(row, col + 1)]);
        }
    }
    Wireframe::from_triangles(vertices, faces)
}

/// A [`WireSource`] over fixed tables: every available model is a cube of
/// `size` units; a model listed in `missing` is not available.
pub struct FakeSource {
    pub npcs: Vec<(usize, i32)>,
    pub locs: Vec<(usize, i32, i32)>,
    pub objs: Vec<(usize, i32)>,
    pub missing: Vec<i32>,
    pub size: f32,
}

impl FakeSource {
    pub fn new(size: f32) -> Self {
        Self {
            npcs: Vec::new(),
            locs: Vec::new(),
            objs: Vec::new(),
            missing: Vec::new(),
            size,
        }
    }
}

impl super::scene::models::WireSource for FakeSource {
    fn npc(&self, id: usize) -> Vec<i32> {
        self.npcs
            .iter()
            .filter(|(npc, _)| *npc == id)
            .map(|(_, model)| *model)
            .collect()
    }

    fn loc(&self, id: usize, shape: i32) -> Vec<i32> {
        self.locs
            .iter()
            .filter(|(loc, s, _)| *loc == id && *s == shape)
            .map(|(_, _, model)| *model)
            .collect()
    }

    fn obj(&self, id: usize, _count: i32) -> Option<i32> {
        self.objs
            .iter()
            .find(|(obj, _)| *obj == id)
            .map(|(_, model)| *model)
    }

    fn build(&self, models: &[i32]) -> Option<Wireframe> {
        (!models.iter().any(|model| self.missing.contains(model))).then(|| cube(self.size))
    }
}
