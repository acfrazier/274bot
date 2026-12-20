use crate::client::client::Client;
use crate::render::budget::{
    reserve_vec, BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource,
};
use crate::render::Renderer;

use super::hull::append_hull;
use super::primitives::{
    append_filled_quad, append_hop_label, append_nsew, append_projected_line, append_quad_stroke,
    append_tile_stroke, cardinal_edges, cell_fill, corner_strokes, rgb, tile_quad, HopLabel,
    StrokeStyle, TileStyle,
};
use super::{
    NavDebugCell, NavDebugPaint, HOP_FILL_ALPHA, HOP_STROKE_ALPHA, STROKE_ALPHA, WALK_FILL_ALPHA,
};

/// A projected tile quad, drawn far-to-near so nearer tiles overdraw.
pub(crate) struct Quad {
    pub(super) depth: i32,
    pub(super) x: [i32; 4],
    pub(super) y: [i32; 4],
    pub(super) colour: i32,
    pub(super) fill_alpha: i32,
    pub(super) stroke_alpha: i32,
    pub(super) order: usize,
}

/// One screen-space GPU overlay vertex. The backend uploads these directly
/// into its existing scene vertex buffer after the world submission; no
/// viewport pixels or coverage map are materialized on the CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct NavVertex {
    pub x: f32,
    pub y: f32,
    pub rgba: [u8; 4],
}

/// Reusable projected nav triangles and ordering/dedup scratch.
#[derive(Default)]
pub(crate) struct NavMesh {
    pub vertices: Vec<NavVertex>,
    quads: Vec<Quad>,
    edges: Vec<(i32, i32, i32, i32)>,
    vertices_budget: Option<ByteBudget>,
    vertices_charge: Option<BudgetCharge>,
    quads_budget: Option<ByteBudget>,
    quads_charge: Option<BudgetCharge>,
    edges_budget: Option<ByteBudget>,
    edges_charge: Option<BudgetCharge>,
}

struct MeshBuffers<'a> {
    out: NavBuffer<'a, NavVertex>,
    quads: NavBuffer<'a, Quad>,
    edges: NavBuffer<'a, (i32, i32, i32, i32)>,
}

impl NavMesh {
    fn bind_budgets(&mut self) {
        bind_budget(
            &mut self.vertices,
            &mut self.vertices_charge,
            &mut self.vertices_budget,
            RenderResource::NavVertices,
        );
        bind_budget(
            &mut self.quads,
            &mut self.quads_charge,
            &mut self.quads_budget,
            RenderResource::NavQuads,
        );
        bind_budget(
            &mut self.edges,
            &mut self.edges_charge,
            &mut self.edges_budget,
            RenderResource::NavEdges,
        );
    }

    fn buffers(&mut self) -> MeshBuffers<'_> {
        MeshBuffers {
            out: NavBuffer {
                values: &mut self.vertices,
                charge: &mut self.vertices_charge,
                budget: self.vertices_budget.as_ref(),
            },
            quads: NavBuffer {
                values: &mut self.quads,
                charge: &mut self.quads_charge,
                budget: self.quads_budget.as_ref(),
            },
            edges: NavBuffer {
                values: &mut self.edges,
                charge: &mut self.edges_charge,
                budget: self.edges_budget.as_ref(),
            },
        }
    }

    pub(crate) fn vertices_capacity_bytes(&self) -> usize {
        self.vertices.capacity() * std::mem::size_of::<NavVertex>()
    }

    pub(crate) fn quads_capacity_bytes(&self) -> usize {
        self.quads.capacity() * std::mem::size_of::<Quad>()
    }

    pub(crate) fn edges_capacity_bytes(&self) -> usize {
        self.edges.capacity() * std::mem::size_of::<(i32, i32, i32, i32)>()
    }

    /// Drop high-water allocations as soon as this backend stops painting.
    pub(crate) fn release(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub(crate) fn retained_capacity(&self) -> usize {
        self.vertices.capacity() + self.quads.capacity() + self.edges.capacity()
    }
}

fn bind_budget<T>(
    values: &mut Vec<T>,
    charge: &mut Option<BudgetCharge>,
    previous: &mut Option<ByteBudget>,
    resource: RenderResource,
) {
    let current = RenderBudget::current_resource(resource);
    let same = match (previous.as_ref(), current.as_ref()) {
        (Some(old), Some(new)) => old.same_budget(new),
        (None, None) => true,
        _ => false,
    };
    if !same {
        *values = Vec::new();
        *charge = None;
    }
    *previous = current;
}

pub(super) struct NavBuffer<'a, T> {
    values: &'a mut Vec<T>,
    charge: &'a mut Option<BudgetCharge>,
    budget: Option<&'a ByteBudget>,
}

impl<T> NavBuffer<'_, T> {
    fn push(&mut self, value: T) -> Result<(), RenderLimit> {
        reserve_vec(self.values, 1, self.charge, self.budget)?;
        self.values.push(value);
        Ok(())
    }

    pub(super) fn extend<const N: usize>(&mut self, values: [T; N]) -> Result<(), RenderLimit> {
        reserve_vec(self.values, N, self.charge, self.budget)?;
        self.values.extend(values);
        Ok(())
    }

    fn insert(&mut self, index: usize, value: T) -> Result<(), RenderLimit> {
        reserve_vec(self.values, 1, self.charge, self.budget)?;
        self.values.insert(index, value);
        Ok(())
    }
}

fn push_quad(quads: &mut NavBuffer<'_, Quad>, mut quad: Quad) -> Result<(), RenderLimit> {
    quad.order = quads.values.len();
    quads.push(quad)
}

struct NavPaintScope<'a> {
    client: &'a mut Client,
    paint: Option<NavDebugPaint>,
}

impl<'a> NavPaintScope<'a> {
    fn take(client: &'a mut Client) -> Self {
        let paint = client.nav_debug_paint.take();
        Self { client, paint }
    }

    fn parts(&mut self) -> (&mut Client, Option<&NavDebugPaint>) {
        (self.client, self.paint.as_ref())
    }
}

impl Drop for NavPaintScope<'_> {
    fn drop(&mut self) {
        self.client.nav_debug_paint = self.paint.take();
    }
}

fn paint_has_visible_layer(paint: &NavDebugPaint) -> bool {
    paint.show_collision
        || paint.show_nsew
        || paint.show_path
        || paint.show_trail
        || paint.show_hulls
        || !paint.labels.is_empty()
        || paint.click.is_some()
}

fn collect_collision_quads(
    client: &Client,
    r: &Renderer,
    paint: &NavDebugPaint,
    quads: &mut NavBuffer<'_, Quad>,
) -> Result<(), RenderLimit> {
    for cell in &paint.collision {
        let Some((colour, fill_alpha)) = cell_fill(cell, &paint.colors) else {
            continue;
        };
        let style = TileStyle {
            colour,
            fill_alpha,
            stroke_alpha: STROKE_ALPHA,
        };
        if let Some(quad) = tile_quad(client, r, (cell.lx, cell.lz), style) {
            push_quad(quads, quad)?;
        }
    }
    Ok(())
}

fn collect_path_quads(
    client: &Client,
    r: &Renderer,
    paint: &NavDebugPaint,
    quads: &mut NavBuffer<'_, Quad>,
) -> Result<(), RenderLimit> {
    for &(lx, lz, transport) in &paint.path {
        let style = if transport {
            TileStyle {
                colour: rgb(paint.colors.path_hop),
                fill_alpha: HOP_FILL_ALPHA,
                stroke_alpha: HOP_STROKE_ALPHA,
            }
        } else {
            TileStyle {
                colour: rgb(paint.colors.path),
                fill_alpha: WALK_FILL_ALPHA,
                stroke_alpha: STROKE_ALPHA,
            }
        };
        if let Some(quad) = tile_quad(client, r, (lx, lz), style) {
            push_quad(quads, quad)?;
        }
    }
    Ok(())
}

fn collect_trail_quads(
    client: &Client,
    r: &Renderer,
    paint: &NavDebugPaint,
    quads: &mut NavBuffer<'_, Quad>,
) -> Result<(), RenderLimit> {
    for &(lx, lz, run_alt) in &paint.trail {
        let colour = rgb(if run_alt {
            paint.colors.trail_run
        } else {
            paint.colors.trail
        });
        let style = TileStyle {
            colour,
            fill_alpha: HOP_FILL_ALPHA,
            stroke_alpha: HOP_STROKE_ALPHA,
        };
        if let Some(quad) = tile_quad(client, r, (lx, lz), style) {
            push_quad(quads, quad)?;
        }
    }
    Ok(())
}

fn emit_sorted_quads(
    quads: &mut [Quad],
    out: &mut NavBuffer<'_, NavVertex>,
) -> Result<(), RenderLimit> {
    quads.sort_unstable_by_key(|quad| (std::cmp::Reverse(quad.depth), quad.order));
    for quad in quads.iter() {
        append_filled_quad(out, quad)?;
        append_quad_stroke(out, quad)?;
    }
    Ok(())
}

fn emit_cell_cardinal_edges(
    client: &Client,
    r: &Renderer,
    cell: &NavDebugCell,
    style: StrokeStyle,
    edges: &mut NavBuffer<'_, (i32, i32, i32, i32)>,
    out: &mut NavBuffer<'_, NavVertex>,
) -> Result<(), RenderLimit> {
    for (bit, x, z, ex, ez) in cardinal_edges(cell) {
        if cell.bits & bit == 0 {
            continue;
        }
        let edge = (x, z, ex, ez);
        let Err(index) = edges.values.binary_search(&edge) else {
            continue;
        };
        edges.insert(index, edge)?;
        append_projected_line(client, r, out, ((x, z), (ex, ez)), style)?;
    }
    Ok(())
}

fn emit_cell_corner_strokes(
    client: &Client,
    r: &Renderer,
    cell: &NavDebugCell,
    style: StrokeStyle,
    out: &mut NavBuffer<'_, NavVertex>,
) -> Result<(), RenderLimit> {
    for (bit, ax, az, bx, bz) in corner_strokes(cell) {
        if cell.bits & bit != 0 {
            append_projected_line(client, r, out, ((ax, az), (bx, bz)), style)?;
        }
    }
    Ok(())
}

fn emit_collision_edges(
    client: &Client,
    r: &Renderer,
    paint: &NavDebugPaint,
    edges: &mut NavBuffer<'_, (i32, i32, i32, i32)>,
    out: &mut NavBuffer<'_, NavVertex>,
) -> Result<(), RenderLimit> {
    let style = StrokeStyle {
        colour: rgb(paint.colors.collision),
        alpha: STROKE_ALPHA,
    };
    for cell in &paint.collision {
        emit_cell_cardinal_edges(client, r, cell, style, edges, out)?;
        emit_cell_corner_strokes(client, r, cell, style, out)?;
    }
    Ok(())
}

fn emit_overlay_details(
    client: &mut Client,
    r: &mut Renderer,
    paint: &NavDebugPaint,
    quads: &[Quad],
    out: &mut NavBuffer<'_, NavVertex>,
) -> Result<(), RenderLimit> {
    if paint.show_nsew {
        let colour = rgb(paint.colors.nsew);
        for cell in &paint.collision {
            append_nsew(client, r, out, cell, colour)?;
        }
    }
    if let Some(tile) = paint.click {
        let style = StrokeStyle {
            colour: rgb(paint.colors.click),
            alpha: STROKE_ALPHA,
        };
        append_tile_stroke(client, r, out, tile, style)?;
    }
    if paint.show_hulls {
        let colour = rgb(paint.colors.hull);
        for hull in &paint.hulls {
            append_hull(client, r, out, hull, colour)?;
        }
    }
    let colour = rgb(paint.colors.nsew);
    for &(lx, lz, ref text) in &paint.labels {
        let label = HopLabel {
            tile: (lx, lz),
            text,
            colour,
        };
        append_hop_label(client, r, out, quads, label)?;
    }
    Ok(())
}

fn populate_gpu_mesh(
    client: &mut Client,
    r: &mut Renderer,
    paint: &NavDebugPaint,
    buffers: &mut MeshBuffers<'_>,
) -> Result<(), RenderLimit> {
    if paint.show_collision {
        collect_collision_quads(client, r, paint, &mut buffers.quads)?;
    }
    if paint.show_path {
        collect_path_quads(client, r, paint, &mut buffers.quads)?;
    }
    if paint.show_trail {
        collect_trail_quads(client, r, paint, &mut buffers.quads)?;
    }
    emit_sorted_quads(buffers.quads.values.as_mut_slice(), &mut buffers.out)?;
    if paint.show_collision {
        emit_collision_edges(client, r, paint, &mut buffers.edges, &mut buffers.out)?;
    }
    emit_overlay_details(
        client,
        r,
        paint,
        buffers.quads.values.as_slice(),
        &mut buffers.out,
    )
}

/// Project the retained host paint into GPU triangles for this camera.
/// Active paint reuses allocations; the backend calls [`NavMesh::release`]
/// when the retained paint disappears.
pub(crate) fn build_gpu_mesh(
    client: &mut Client,
    r: &mut Renderer,
    mesh: &mut NavMesh,
) -> Result<(), RenderLimit> {
    mesh.bind_budgets();
    mesh.vertices.clear();
    mesh.quads.clear();
    mesh.edges.clear();
    let mut buffers = mesh.buffers();
    let mut paint_scope = NavPaintScope::take(client);
    let (client, paint) = paint_scope.parts();
    let Some(paint) = paint else {
        return Ok(());
    };
    if !paint_has_visible_layer(paint) {
        return Ok(());
    }
    let result = populate_gpu_mesh(client, r, paint, &mut buffers);
    if result.is_err() {
        buffers.out.values.clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::primitives::{append_font_text, append_triangle, nsew_centres};
    use super::super::{
        NavDebugColors, CORNER_NE, CORNER_NW, CORNER_SE, CORNER_SW, FACE_E, FACE_N, FACE_S, FACE_W,
        TILE,
    };
    use super::*;

    fn quad(colour: i32, depth: i32) -> Quad {
        Quad {
            depth,
            x: [0, 1, 1, 0],
            y: [0, 0, 1, 1],
            colour,
            fill_alpha: WALK_FILL_ALPHA,
            stroke_alpha: STROKE_ALPHA,
            order: 0,
        }
    }

    #[test]
    fn nav_budget_bounds_quads_edges_vertices_and_labels() {
        let vertex_bytes = std::mem::size_of::<NavVertex>();
        let vertices_budget = ByteBudget::new(RenderResource::NavVertices, 3 * vertex_bytes);
        let mut vertices = Vec::new();
        let mut vertices_charge = None;
        let mut out = NavBuffer {
            values: &mut vertices,
            charge: &mut vertices_charge,
            budget: Some(&vertices_budget),
        };
        append_triangle(&mut out, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), 1, 255).unwrap();
        let pointer = out.values.as_ptr();
        let error =
            append_triangle(&mut out, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), 1, 255).unwrap_err();
        assert_eq!(error.resource(), RenderResource::NavVertices);
        assert_eq!(out.values.len(), 3);
        assert_eq!(out.values.as_ptr(), pointer);
        assert_eq!(vertices_budget.live(), 3 * vertex_bytes);
        assert_eq!(vertices_budget.peak(), 3 * vertex_bytes);

        let quad_bytes = std::mem::size_of::<Quad>();
        let quads_budget = ByteBudget::new(RenderResource::NavQuads, quad_bytes);
        let mut quads = Vec::new();
        let mut quads_charge = None;
        let mut quads = NavBuffer {
            values: &mut quads,
            charge: &mut quads_charge,
            budget: Some(&quads_budget),
        };
        push_quad(&mut quads, quad(1, 1)).unwrap();
        assert_eq!(
            push_quad(&mut quads, quad(2, 2)).unwrap_err().resource(),
            RenderResource::NavQuads
        );
        assert_eq!(quads.values.len(), 1);
        assert_eq!(quads_budget.live(), quad_bytes);
        assert_eq!(quads_budget.peak(), quad_bytes);

        let edge_bytes = std::mem::size_of::<(i32, i32, i32, i32)>();
        let edges_budget = ByteBudget::new(RenderResource::NavEdges, edge_bytes);
        let mut edges = Vec::new();
        let mut edges_charge = None;
        let mut edges = NavBuffer {
            values: &mut edges,
            charge: &mut edges_charge,
            budget: Some(&edges_budget),
        };
        edges.insert(0, (0, 0, 1, 0)).unwrap();
        assert_eq!(
            edges.insert(1, (1, 0, 1, 1)).unwrap_err().resource(),
            RenderResource::NavEdges
        );
        assert_eq!(edges.values.len(), 1);
        assert_eq!(edges_budget.live(), edge_bytes);
        assert_eq!(edges_budget.peak(), edge_bytes);

        let labels_budget = ByteBudget::new(RenderResource::NavVertices, 9 * vertex_bytes);
        let mut font = crate::graphics::PixFont::default();
        font.char_mask[b'A' as usize] = vec![1];
        font.char_mask_width[b'A' as usize] = 1;
        font.char_mask_height[b'A' as usize] = 1;
        font.char_advance[b'A' as usize] = 1;
        let mut labels = Vec::new();
        let mut labels_charge = None;
        let mut labels = NavBuffer {
            values: &mut labels,
            charge: &mut labels_charge,
            budget: Some(&labels_budget),
        };
        let style = StrokeStyle {
            colour: 1,
            alpha: 255,
        };
        append_font_text(&mut labels, &font, "A", (0, 0), style).unwrap();
        assert_eq!(labels.values.len(), 6);
        assert_eq!(
            append_font_text(&mut labels, &font, "A", (1, 0), style)
                .unwrap_err()
                .resource(),
            RenderResource::NavVertices
        );
        assert_eq!(labels.values.len(), 6);
        assert_eq!(labels_budget.live(), 6 * vertex_bytes);
        assert_eq!(labels_budget.peak(), 9 * vertex_bytes);
    }

    #[test]
    fn equal_depth_quads_keep_original_painter_order_without_sort_scratch() {
        let mut values = Vec::new();
        let mut charge = None;
        let mut quads = NavBuffer {
            values: &mut values,
            charge: &mut charge,
            budget: None,
        };
        push_quad(&mut quads, quad(1, 10)).unwrap();
        push_quad(&mut quads, quad(2, 20)).unwrap();
        push_quad(&mut quads, quad(3, 10)).unwrap();
        quads
            .values
            .sort_unstable_by_key(|quad| (std::cmp::Reverse(quad.depth), quad.order));
        assert_eq!(
            quads
                .values
                .iter()
                .map(|quad| quad.colour)
                .collect::<Vec<_>>(),
            [2, 1, 3]
        );
    }

    #[test]
    fn face_only_cell_has_letters_but_no_fill() {
        // A W_S-only tile: standable ground with a south wall face. It
        // stays in the NSEW set yet must never paint the collision fill.
        let colors = NavDebugColors::default();
        let cell = NavDebugCell {
            lx: 0,
            lz: 0,
            bits: FACE_S,
            blocked: false,
            reach: false,
        };
        assert_ne!(cell.bits & FACE_S, 0, "face-only cell keeps its letters");
        assert_ne!(
            cell_fill(&cell, &colors),
            Some((rgb(colors.collision), WALK_FILL_ALPHA)),
            "face-only cells never paint the collision fill"
        );
        let blocked = NavDebugCell {
            blocked: true,
            ..cell
        };
        assert_eq!(
            cell_fill(&blocked, &colors),
            Some((rgb(colors.collision), WALK_FILL_ALPHA)),
            "blocked cells paint the collision fill"
        );
    }

    #[test]
    fn reach_fill_colours_only_unreached_standable_cells() {
        let colors = NavDebugColors::default();
        // A reached standable cell (open ground) draws no fill.
        let open = NavDebugCell {
            reach: true,
            ..Default::default()
        };
        assert_eq!(
            cell_fill(&open, &colors),
            None,
            "reached ground has no fill"
        );
        // The walled-courtyard puddle: standable, unreached → reach fill.
        let yard = NavDebugCell {
            reach: false,
            ..Default::default()
        };
        assert_eq!(
            cell_fill(&yard, &colors),
            Some((rgb(colors.reach), WALK_FILL_ALPHA)),
            "unreached standable cells draw the reach fill"
        );
        // Blocked ground keeps the collision colour even when unreached.
        let wall = NavDebugCell {
            blocked: true,
            reach: false,
            ..Default::default()
        };
        assert_eq!(
            cell_fill(&wall, &colors),
            Some((rgb(colors.collision), WALK_FILL_ALPHA)),
            "walls keep the collision fill"
        );
        let reached_edge = NavDebugCell {
            bits: FACE_N | CORNER_NE,
            reach: true,
            ..Default::default()
        };
        assert_eq!(
            cell_fill(&reached_edge, &colors),
            None,
            "reached standable edge/corner cells have no fill"
        );
    }

    #[test]
    fn nsew_letters_sit_on_the_right_edges() {
        // +z is north: N on the far (z+TILE) edge, S on the near (z) edge.
        let cell = NavDebugCell {
            lx: 10,
            lz: 20,
            ..Default::default()
        };
        let centres = nsew_centres(&cell);
        let (north, south, east, west) = (
            centres
                .iter()
                .find(|(bit, _, _)| *bit == FACE_N)
                .expect("N centre"),
            centres
                .iter()
                .find(|(bit, _, _)| *bit == FACE_S)
                .expect("S centre"),
            centres
                .iter()
                .find(|(bit, _, _)| *bit == FACE_E)
                .expect("E centre"),
            centres
                .iter()
                .find(|(bit, _, _)| *bit == FACE_W)
                .expect("W centre"),
        );
        assert_eq!((north.1, north.2), (10 * TILE + TILE / 2, 21 * TILE));
        assert_eq!((south.1, south.2), (10 * TILE + TILE / 2, 20 * TILE));
        assert_eq!((east.1, east.2), (11 * TILE, 20 * TILE + TILE / 2));
        assert_eq!((west.1, west.2), (10 * TILE, 20 * TILE + TILE / 2));
    }

    #[test]
    fn cardinal_edges_span_each_oriented_tile_boundary() {
        let cell = NavDebugCell {
            lx: 10,
            lz: 20,
            ..Default::default()
        };
        assert_eq!(
            cardinal_edges(&cell),
            [
                (FACE_N, 10 * TILE, 21 * TILE, 11 * TILE, 21 * TILE),
                (FACE_S, 10 * TILE, 20 * TILE, 11 * TILE, 20 * TILE),
                (FACE_E, 11 * TILE, 20 * TILE, 11 * TILE, 21 * TILE),
                (FACE_W, 10 * TILE, 20 * TILE, 10 * TILE, 21 * TILE),
            ]
        );
    }

    #[test]
    fn diagonal_markers_point_inward_from_each_corner() {
        let cell = NavDebugCell {
            lx: 2,
            lz: 3,
            ..Default::default()
        };
        let q = TILE / 4;
        let marks = corner_strokes(&cell);
        assert_eq!(
            marks[0],
            (CORNER_NE, 3 * TILE, 4 * TILE, 3 * TILE - q, 4 * TILE - q)
        );
        assert_eq!(
            marks[1],
            (CORNER_SE, 3 * TILE, 3 * TILE, 3 * TILE - q, 3 * TILE + q)
        );
        assert_eq!(
            marks[2],
            (CORNER_NW, 2 * TILE, 4 * TILE, 2 * TILE + q, 4 * TILE - q)
        );
        assert_eq!(
            marks[3],
            (CORNER_SW, 2 * TILE, 3 * TILE, 2 * TILE + q, 3 * TILE + q)
        );
    }
}
