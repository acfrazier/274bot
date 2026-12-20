//! Nav debug tile/hull paint. The host retains scene-relative nav facts;
//! the wgpu scene stage projects them for the current camera and emits
//! alpha-blended GPU triangles directly over the 3D target. No Pix2D
//! viewport raster or chrome-atlas upload participates.
//!
//! CpuPix3D and skip-paint slots do not request a retained view. Tiles are
//! projected at terrain height; hulls stroke the live loc model's
//! eight-corner AABB. Loc picking is untouched: hulls read the model but
//! never set `use_aabb_mouse_check`.

mod hull;
mod mesh;
mod primitives;

use crate::render::budget::{BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource};

#[cfg(feature = "render-test-hooks")]
use mesh::Quad;
pub(crate) use mesh::{build_gpu_mesh, NavMesh, NavVertex};

/// Packed face-block bits of a `NavDebugCell` (the NSEW letters).
pub const FACE_N: u8 = 0x1;
pub const FACE_S: u8 = 0x2;
pub const FACE_E: u8 = 0x4;
pub const FACE_W: u8 = 0x8;
pub const CORNER_NE: u8 = 0x10;
pub const CORNER_SE: u8 = 0x20;
pub const CORNER_NW: u8 = 0x40;
pub const CORNER_SW: u8 = 0x80;

const WALK_FILL_ALPHA: i32 = 82;
const HOP_FILL_ALPHA: i32 = 128;
const STROKE_ALPHA: i32 = 230;
const HOP_STROKE_ALPHA: i32 = 243;

const TILE: i32 = 128;

const GLYPH_N: [u8; 5] = [0b10001, 0b11001, 0b10101, 0b10011, 0b10001];
const GLYPH_S: [u8; 5] = [0b01110, 0b10000, 0b01110, 0b00001, 0b01110];
const GLYPH_E: [u8; 5] = [0b11111, 0b10000, 0b11110, 0b10000, 0b11111];
const GLYPH_W: [u8; 5] = [0b10001, 0b10001, 0b10101, 0b10101, 0b01010];

/// One painted collision tile: scene coords + packed face-block bits.
#[derive(Clone, Copy, Debug, Default)]
pub struct NavDebugCell {
    pub lx: i32,
    pub lz: i32,
    /// Packed N/S/E/W face and diagonal corner-block bits.
    pub bits: u8,
    /// Blanket blocked ground. Only blocked tiles paint the collision
    /// fill; a face-only cell (bare `W_*` flag) keeps its NSEW letters
    /// but draws no fill quad.
    pub blocked: bool,
    /// Whether the transport network reaches the tile (the host's paint-
    /// only reach bitset; `true` when the host has no bitset). A standable
    /// cell the network never reaches (`!reach`) draws the optional reach
    /// fill under `show_collision` — the walled-courtyard puddle.
    pub reach: bool,
}

/// A live loc hull target: the model at scene tile (`scene_x`, `scene_z`)
/// is stroked with its eight-corner AABB. Paint only — loc picking never
/// changes (`use_aabb_mouse_check` stays false).
#[derive(Clone, Copy, Debug)]
pub struct NavDebugHull {
    pub loc_id: i32,
    pub scene_x: i32,
    pub scene_z: i32,
}

/// Layer visibility flags for [`NavDebugPaintBuilder::set_visibility`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NavDebugVisibility {
    pub collision: bool,
    pub nsew: bool,
    pub path: bool,
    pub trail: bool,
    pub hulls: bool,
}

/// RGB bytes for the nav debug layers. Defaults are the design spec's
/// reserved colours; the host/panel overrides them.
#[derive(Clone, Copy, Debug)]
pub struct NavDebugColors {
    /// Collision blocked-tile fill (rs2b0t reserved `#0080FF`).
    pub collision: [u8; 3],
    /// NSEW face-block letters (hop-label white).
    pub nsew: [u8; 3],
    /// Baked remaining path tiles.
    pub path: [u8; 3],
    /// Transport hops (and the loc hulls).
    pub path_hop: [u8; 3],
    /// Client `tryMove` trail (run off).
    pub trail: [u8; 3],
    /// Client trail run-alt tone (run on).
    pub trail_run: [u8; 3],
    /// Live loc hull stroke (transport colour).
    pub hull: [u8; 3],
    /// Click-target outline on the current walk tile.
    pub click: [u8; 3],
    /// Reach overlay fill for standable tiles the transport network never
    /// reaches (the flood-unreachable `#C828F0`; the host leaves this at
    /// the default — no nav setting drives it yet).
    pub reach: [u8; 3],
}

impl Default for NavDebugColors {
    fn default() -> Self {
        NavDebugColors {
            collision: [0x00, 0x80, 0xff],
            nsew: [0xff, 0xff, 0xff],
            path: [0xff, 0x00, 0x00],
            path_hop: [0x00, 0xff, 0x00],
            trail: [0x00, 0xd4, 0xff],
            trail_run: [0xff, 0xff, 0x00],
            hull: [0x00, 0xff, 0x00],
            click: [0xff, 0xff, 0xff],
            reach: [0xc8, 0x28, 0xf0],
        }
    }
}

/// The retained scene paint the GPU backend projects when nav facts change.
#[derive(Clone, Debug, Default)]
pub struct NavDebugPaint {
    /// Blocked collision tiles, scene lx/lz + packed face bits.
    pub collision: Vec<NavDebugCell>,
    /// Remaining baked path tiles (lx, lz, transport hop).
    pub path: Vec<(i32, i32, bool)>,
    /// Client `tryMove` trail tiles (lx, lz, run-alt tone).
    pub trail: Vec<(i32, i32, bool)>,
    /// Live loc hulls (loc id, world tile of the loc).
    pub hulls: Vec<NavDebugHull>,
    /// Hop captions (scene lx, lz, kind word) at `at` only.
    pub labels: Vec<(i32, i32, String)>,
    /// Current walk(aim) scene tile.
    pub click: Option<(i32, i32)>,
    /// RGB bytes from the panel.
    pub colors: NavDebugColors,
    pub show_collision: bool,
    pub show_nsew: bool,
    pub show_path: bool,
    pub show_trail: bool,
    pub show_hulls: bool,
}

impl NavDebugPaint {
    /// Return the actual retained allocation capacity for this paint.
    ///
    /// This census reads vector and string capacities without allocating.
    pub fn retained_bytes(&self) -> usize {
        self.retained_vector_bytes().saturating_add(
            self.labels.iter().fold(0usize, |bytes, (_, _, text)| {
                bytes.saturating_add(text.capacity())
            }),
        )
    }

    fn retained_vector_bytes(&self) -> usize {
        self.collision
            .capacity()
            .saturating_mul(std::mem::size_of::<NavDebugCell>())
            .saturating_add(self.path.capacity().saturating_mul(std::mem::size_of::<(
                i32,
                i32,
                bool,
            )>()))
            .saturating_add(self.trail.capacity().saturating_mul(std::mem::size_of::<(
                i32,
                i32,
                bool,
            )>()))
            .saturating_add(
                self.hulls
                    .capacity()
                    .saturating_mul(std::mem::size_of::<NavDebugHull>()),
            )
            .saturating_add(self.labels.capacity().saturating_mul(std::mem::size_of::<(
                i32,
                i32,
                String,
            )>()))
    }
}

/// Fallible owner for one host-built nav paint candidate.
///
/// The public paint schema remains directly constructible and cloneable.
/// This builder keeps its non-Clone budget charge beside the candidate until
/// the client atomically replaces the retained paint.
pub struct NavDebugPaintBuilder {
    paint: NavDebugPaint,
    budget: Option<ByteBudget>,
    charge: Option<BudgetCharge>,
    label_bytes_remaining: usize,
}

impl NavDebugPaintBuilder {
    /// Reserve exact input capacities before the host copies any facts.
    ///
    /// `label_bytes` is the sum of the UTF-8 byte lengths of all labels that
    /// the caller can append. The active fixture's `NavInput` budget admits
    /// both the vector capacities and those nested strings.
    pub fn with_capacity(
        collision: usize,
        path: usize,
        trail: usize,
        hulls: usize,
        labels: usize,
        label_bytes: usize,
    ) -> Result<Self, RenderLimit> {
        let budget = RenderBudget::current_resource(RenderResource::NavInput);
        let requested = [
            capacity_bytes::<NavDebugCell>(collision, &budget)?,
            capacity_bytes::<(i32, i32, bool)>(path, &budget)?,
            capacity_bytes::<(i32, i32, bool)>(trail, &budget)?,
            capacity_bytes::<NavDebugHull>(hulls, &budget)?,
            capacity_bytes::<(i32, i32, String)>(labels, &budget)?,
        ]
        .into_iter()
        .try_fold(label_bytes, usize::checked_add)
        .ok_or_else(|| nav_input_limit(usize::MAX, budget.as_ref()))?;
        let mut charge = budget
            .as_ref()
            .map(|budget| budget.reserve(requested))
            .transpose()?;

        let paint = NavDebugPaint {
            collision: reserve_input_vec(collision, &budget)?,
            path: reserve_input_vec(path, &budget)?,
            trail: reserve_input_vec(trail, &budget)?,
            hulls: reserve_input_vec(hulls, &budget)?,
            labels: reserve_input_vec(labels, &budget)?,
            ..NavDebugPaint::default()
        };
        let vectors = paint.retained_vector_bytes();
        let reserved = vectors
            .checked_add(label_bytes)
            .ok_or_else(|| nav_input_limit(usize::MAX, budget.as_ref()))?;
        if let Some(charge) = charge.as_mut() {
            charge.resize(reserved)?;
        }

        Ok(Self {
            paint,
            budget,
            charge,
            label_bytes_remaining: label_bytes,
        })
    }

    /// Set the layer colors without allocating.
    pub fn set_colors(&mut self, colors: NavDebugColors) {
        self.paint.colors = colors;
    }

    /// Set the visible layers without allocating.
    pub fn set_visibility(&mut self, visibility: NavDebugVisibility) {
        self.paint.show_collision = visibility.collision;
        self.paint.show_nsew = visibility.nsew;
        self.paint.show_path = visibility.path;
        self.paint.show_trail = visibility.trail;
        self.paint.show_hulls = visibility.hulls;
    }

    /// Set the current walk aim without allocating.
    pub fn set_click(&mut self, click: Option<(i32, i32)>) {
        self.paint.click = click;
    }

    /// Return whether this candidate already contains the same loc hull.
    pub fn contains_hull(&self, hull: NavDebugHull) -> bool {
        self.paint.hulls.iter().any(|current| {
            current.loc_id == hull.loc_id
                && current.scene_x == hull.scene_x
                && current.scene_z == hull.scene_z
        })
    }

    /// Append one collision fact into its admitted capacity.
    pub fn push_collision(&mut self, cell: NavDebugCell) -> Result<(), RenderLimit> {
        ensure_input_room(&self.paint.collision, 1, self.budget.as_ref())?;
        self.paint.collision.push(cell);
        Ok(())
    }

    /// Append one path fact into its admitted capacity.
    pub fn push_path(&mut self, tile: (i32, i32, bool)) -> Result<(), RenderLimit> {
        ensure_input_room(&self.paint.path, 1, self.budget.as_ref())?;
        self.paint.path.push(tile);
        Ok(())
    }

    /// Append one trail fact into its admitted capacity.
    pub fn push_trail(&mut self, tile: (i32, i32, bool)) -> Result<(), RenderLimit> {
        ensure_input_room(&self.paint.trail, 1, self.budget.as_ref())?;
        self.paint.trail.push(tile);
        Ok(())
    }

    /// Append one live loc hull into its admitted capacity.
    pub fn push_hull(&mut self, hull: NavDebugHull) -> Result<(), RenderLimit> {
        ensure_input_room(&self.paint.hulls, 1, self.budget.as_ref())?;
        self.paint.hulls.push(hull);
        Ok(())
    }

    fn label_limit_error(&self, extra_bytes: usize) -> RenderLimit {
        nav_input_limit(
            self.paint.retained_bytes().saturating_add(extra_bytes),
            self.budget.as_ref(),
        )
    }

    fn charge_extra_capacity(&mut self, slack: usize) -> Result<(), RenderLimit> {
        if slack == 0 {
            return Ok(());
        }
        if let Some(charge) = self.charge.as_mut() {
            let bytes = charge.bytes().saturating_add(slack);
            charge.resize(bytes)?;
        }
        Ok(())
    }

    /// Copy one label only after its bytes and vector slot were admitted.
    pub fn push_label(&mut self, lx: i32, lz: i32, text: &str) -> Result<(), RenderLimit> {
        ensure_input_room(&self.paint.labels, 1, self.budget.as_ref())?;
        if text.len() > self.label_bytes_remaining {
            return Err(self.label_limit_error(text.len()));
        }
        let mut owned = String::new();
        owned
            .try_reserve_exact(text.len())
            .map_err(|_| self.label_limit_error(text.len()))?;
        owned.push_str(text);
        self.charge_extra_capacity(owned.capacity().saturating_sub(text.len()))?;
        self.label_bytes_remaining -= text.len();
        self.paint.labels.push((lx, lz, owned));
        Ok(())
    }

    /// Return the candidate and its non-Clone owner charge.
    pub fn finish(mut self) -> Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit> {
        if let Some(charge) = self.charge.as_mut() {
            charge.resize(self.paint.retained_bytes())?;
        }
        Ok((self.paint, self.charge.take()))
    }
}

fn capacity_bytes<T>(count: usize, budget: &Option<ByteBudget>) -> Result<usize, RenderLimit> {
    count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or_else(|| nav_input_limit(usize::MAX, budget.as_ref()))
}

fn reserve_input_vec<T>(
    capacity: usize,
    budget: &Option<ByteBudget>,
) -> Result<Vec<T>, RenderLimit> {
    let mut values = Vec::new();
    if capacity != 0 {
        values.try_reserve_exact(capacity).map_err(|_| {
            let requested = capacity_bytes::<T>(capacity, budget).unwrap_or(usize::MAX);
            nav_input_limit(requested, budget.as_ref())
        })?;
    }
    Ok(values)
}

fn ensure_input_room<T>(
    values: &Vec<T>,
    additional: usize,
    budget: Option<&ByteBudget>,
) -> Result<(), RenderLimit> {
    let required_len = values.len().checked_add(additional);
    let required_bytes = required_len
        .and_then(|len| len.checked_mul(std::mem::size_of::<T>()))
        .unwrap_or(usize::MAX);
    if required_len.is_some_and(|len| len <= values.capacity()) {
        Ok(())
    } else {
        Err(nav_input_limit(required_bytes, budget))
    }
}

fn nav_input_limit(requested: usize, budget: Option<&ByteBudget>) -> RenderLimit {
    RenderLimit::new(
        RenderResource::NavInput,
        requested,
        budget.map_or(0, ByteBudget::maximum),
    )
}

/// Exact nav-input/mesh element sizes and fixed emitter multiplicities for
/// the ignored full-content census. This query does not allocate.
#[cfg(feature = "render-test-hooks")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestNavLayout {
    pub collision_cell_bytes: usize,
    pub path_entry_bytes: usize,
    pub trail_entry_bytes: usize,
    pub hull_bytes: usize,
    pub label_entry_bytes: usize,
    pub vertex_bytes: usize,
    pub quad_bytes: usize,
    pub edge_bytes: usize,
    pub input_alignment: usize,
    pub vertex_alignment: usize,
    pub quad_alignment: usize,
    pub edge_alignment: usize,
    pub max_edges_per_collision_cell: usize,
    pub max_corner_lines_per_collision_cell: usize,
    pub nsew_glyph_pixels_per_collision_cell: usize,
    pub max_vertices_per_line: usize,
    pub max_vertices_per_quad: usize,
    pub max_caption_fill_vertices_per_quad: usize,
    pub max_hull_lines: usize,
    pub click_lines: usize,
}

/// Return exact layouts and source-defined fixed emitter multiplicities.
#[cfg(feature = "render-test-hooks")]
pub fn render_test_nav_layout() -> RenderTestNavLayout {
    let nsew_glyph_pixels_per_collision_cell = [GLYPH_N, GLYPH_S, GLYPH_E, GLYPH_W]
        .into_iter()
        .flat_map(|glyph| glyph.into_iter())
        .map(|row| row.count_ones() as usize)
        .sum();
    let vertices_per_line = 2 * 3;
    RenderTestNavLayout {
        collision_cell_bytes: std::mem::size_of::<NavDebugCell>(),
        path_entry_bytes: std::mem::size_of::<(i32, i32, bool)>(),
        trail_entry_bytes: std::mem::size_of::<(i32, i32, bool)>(),
        hull_bytes: std::mem::size_of::<NavDebugHull>(),
        label_entry_bytes: std::mem::size_of::<(i32, i32, String)>(),
        vertex_bytes: std::mem::size_of::<NavVertex>(),
        quad_bytes: std::mem::size_of::<Quad>(),
        edge_bytes: std::mem::size_of::<(i32, i32, i32, i32)>(),
        input_alignment: [
            std::mem::align_of::<NavDebugCell>(),
            std::mem::align_of::<(i32, i32, bool)>(),
            std::mem::align_of::<NavDebugHull>(),
            std::mem::align_of::<(i32, i32, String)>(),
        ]
        .into_iter()
        .max()
        .expect("nav input has fixed element types"),
        vertex_alignment: std::mem::align_of::<NavVertex>(),
        quad_alignment: std::mem::align_of::<Quad>(),
        edge_alignment: std::mem::align_of::<(i32, i32, i32, i32)>(),
        max_edges_per_collision_cell: 4,
        max_corner_lines_per_collision_cell: 4,
        nsew_glyph_pixels_per_collision_cell,
        max_vertices_per_line: vertices_per_line,
        max_vertices_per_quad: 2 * 3 + 4 * vertices_per_line,
        max_caption_fill_vertices_per_quad: 6 * 3,
        max_hull_lines: 12,
        click_lines: 4,
    }
}

#[cfg(feature = "render-test-hooks")]
fn glyph_ink_pixels(font: &crate::graphics::PixFont, character: char) -> usize {
    if character == ' ' {
        return 0;
    }
    let code = character as usize;
    let width = font.char_mask_width.get(code).copied().unwrap_or(0);
    let height = font.char_mask_height.get(code).copied().unwrap_or(0);
    if width <= 0 || height <= 0 {
        return 0;
    }
    let Some(pixels) = (width as usize).checked_mul(height as usize) else {
        return 0;
    };
    let Some(mask) = font.char_mask.get(code) else {
        return 0;
    };
    mask.iter()
        .take(pixels)
        .filter(|&&pixel| pixel != 0)
        .count()
}

/// Count nonzero glyph-mask pixels emitted by one caption. The full-content
/// census uses this read-only helper with the pinned media font.
#[cfg(feature = "render-test-hooks")]
pub fn render_test_caption_ink_pixels(font: &crate::graphics::PixFont, text: &str) -> usize {
    text.chars()
        .map(|character| glyph_ink_pixels(font, character))
        .sum()
}

#[cfg(test)]
mod nav_input_builder_tests {
    use super::*;

    fn fixture(nav_input: usize) -> RenderBudget {
        RenderBudget::new(crate::render::budget::RenderBudgetLimits {
            nav_input,
            ..crate::render::budget::RenderBudgetLimits::uniform(0)
        })
    }

    #[test]
    fn nav_input_builder_refuses_each_entry_capacity_before_allocation() {
        let requests = [
            std::mem::size_of::<NavDebugCell>(),
            std::mem::size_of::<(i32, i32, bool)>(),
            std::mem::size_of::<(i32, i32, bool)>(),
            std::mem::size_of::<NavDebugHull>(),
            std::mem::size_of::<(i32, i32, String)>(),
        ];
        for (index, bytes) in requests.into_iter().enumerate() {
            let budget = fixture(bytes - 1);
            let _scope = budget.scope();
            let capacities = match index {
                0 => (1, 0, 0, 0, 0, 0),
                1 => (0, 1, 0, 0, 0, 0),
                2 => (0, 0, 1, 0, 0, 0),
                3 => (0, 0, 0, 1, 0, 0),
                _ => (0, 0, 0, 0, 1, 0),
            };
            let error = match NavDebugPaintBuilder::with_capacity(
                capacities.0,
                capacities.1,
                capacities.2,
                capacities.3,
                capacities.4,
                capacities.5,
            ) {
                Err(error) => error,
                Ok(_) => panic!("fixture budget must refuse this input capacity"),
            };
            assert_eq!(error.resource(), RenderResource::NavInput);
            assert_eq!(
                budget
                    .for_resource(RenderResource::NavInput)
                    .expect("NavInput is a byte-budget resource")
                    .live(),
                0
            );
        }
    }

    #[test]
    fn nav_input_builder_refuses_label_bytes_before_label_copy() {
        let descriptor = std::mem::size_of::<(i32, i32, String)>();
        let budget = fixture(descriptor + 3);
        let _scope = budget.scope();
        let error = match NavDebugPaintBuilder::with_capacity(0, 0, 0, 0, 1, 4) {
            Err(error) => error,
            Ok(_) => panic!("fixture budget must refuse the label bytes"),
        };
        assert_eq!(error.resource(), RenderResource::NavInput);

        let budget = fixture(descriptor + 4);
        let _scope = budget.scope();
        let mut builder = NavDebugPaintBuilder::with_capacity(0, 0, 0, 0, 1, 4).unwrap();
        builder.push_label(1, 2, "word").unwrap();
        let (paint, charge) = builder.finish().unwrap();
        assert_eq!(paint.labels[0].2, "word");
        assert_eq!(
            charge.as_ref().map(BudgetCharge::bytes),
            Some(paint.retained_bytes())
        );
    }
}
