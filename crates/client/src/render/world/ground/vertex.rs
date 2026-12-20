//! GPU vertex, scene mesh, and capture RAII scopes.

use crate::render::budget::{
    reserve_vec, BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource,
};

/// One lossless 16-byte scene vertex, in the capture's painter order.
///
/// Captured camera-space coordinates must fit `[-32768, 32767]`.
/// Construction checks that range in every build before narrowing. An
/// out-of-range coordinate returns a typed render fault, not a wrapped vertex.
/// Decoded model-space coordinates and texture coordinates have separate domains.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuVertex {
    xyz: [i16; 3],
    shade: u16,
    uv: [i16; 2],
    pub(crate) attributes: u32,
}

const _: [(); 16] = [(); std::mem::size_of::<GpuVertex>()];
const _: [(); 0] = [(); std::mem::offset_of!(GpuVertex, xyz)];
const _: [(); 6] = [(); std::mem::offset_of!(GpuVertex, shade)];
const _: [(); 8] = [(); std::mem::offset_of!(GpuVertex, uv)];
const _: [(); 12] = [(); std::mem::offset_of!(GpuVertex, attributes)];

impl GpuVertex {
    /// A near-clipped polygon shares hclip across both emitted triangles.
    pub(crate) const POLYGON_HCLIP: u32 = 1 << 14;

    /// Integral camera-space position, before the shader's exact f32 conversion.
    pub fn position(&self) -> [i32; 3] {
        [
            i32::from(self.xyz[0]),
            i32::from(self.xyz[1]),
            i32::from(self.xyz[2]),
        ]
    }

    /// Raw colour-table index or textured-face brightness.
    pub fn shade(&self) -> u16 {
        self.shade
    }

    /// Opacity: 255 is opaque.
    pub fn alpha(&self) -> u8 {
        self.attributes as u8
    }

    /// Signed texture coordinates in the capture's existing ×256 units.
    pub fn texture_uv(&self) -> [i16; 2] {
        self.uv
    }

    /// Texture layer plus one; zero denotes an untextured face.
    pub fn texture_id_plus_one(&self) -> u8 {
        ((self.attributes >> 8) & 0x3f) as u8
    }

    /// The CPU clipper's horizontal-clip decision for the entire polygon.
    pub fn polygon_hclip(&self) -> bool {
        self.attributes & Self::POLYGON_HCLIP != 0
    }

    /// A flat face keeps the same low 16 shade bits as the CPU colour table.
    pub(crate) fn new(
        x: i32,
        y: i32,
        z: i32,
        shade: i32,
        alpha: u8,
    ) -> Result<GpuVertex, RenderLimit> {
        Self::textured([x, y, z], [0, 0], shade, alpha, 0)
    }

    /// A camera-space `[x, y, z]` position with its `[u, v]` texture
    /// coordinates. Texture coordinates retain their existing low-16-bit
    /// wrapping; positions must fit the compact signed-16-bit fields.
    pub(crate) fn textured(
        position: [i32; 3],
        uv: [u32; 2],
        shade: i32,
        alpha: u8,
        tex_id_plus_1: u32,
    ) -> Result<GpuVertex, RenderLimit> {
        let [x, y, z] = position;
        let [u, v] = uv;
        let xyz = [
            checked_vertex_coordinate(x)?,
            checked_vertex_coordinate(y)?,
            checked_vertex_coordinate(z)?,
        ];
        debug_assert!(tex_id_plus_1 <= 50);
        Ok(GpuVertex {
            xyz,
            shade: shade as u16,
            uv: [u as i16, v as i16],
            attributes: u32::from(alpha) | (tex_id_plus_1 << 8),
        })
    }
}

fn checked_vertex_coordinate(value: i32) -> Result<i16, RenderLimit> {
    i16::try_from(value).map_err(|_| {
        let maximum = if value < 0 {
            i16::MIN.unsigned_abs() as usize
        } else {
            i16::MAX as usize
        };
        RenderLimit::new(
            RenderResource::VertexCoordinates,
            value.unsigned_abs() as usize,
            maximum,
        )
    })
}

/// The GPU scene mesh: every captured triangle in the painter's draw order
/// (`RenderWorld::capture_scene`). Drawn front to back of the list with no
/// depth test, so it composes exactly like the CPU raster.
#[derive(Default)]
pub struct SceneMesh {
    pub(crate) vertices: Vec<GpuVertex>,
    /// Bit `id - 1` set when any vertex uses texture id `id` (1..=50).
    /// Maintained incrementally by `push`/`clear`/`prepare_budget`; the only
    /// writers of `vertices` are those methods.
    sampled_textures: u64,
    budget: Option<ByteBudget>,
    charge: Option<BudgetCharge>,
}

impl SceneMesh {
    pub(crate) fn prepare_budget(&mut self) -> Result<(), RenderLimit> {
        let budget = RenderBudget::current_resource(RenderResource::Capture);
        let unchanged = match (&self.budget, &budget) {
            (Some(old), Some(new)) => old.same_budget(new),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.vertices = Vec::new();
            self.sampled_textures = 0;
            self.charge = None;
        }
        self.budget = budget;
        if self.budget.is_some() {
            reserve_vec(
                &mut self.vertices,
                0,
                &mut self.charge,
                self.budget.as_ref(),
            )?;
        }
        Ok(())
    }

    /// Retained capture payload, distinct from GPU vertex storage.
    pub fn retained_bytes(&self) -> usize {
        self.vertices.capacity() * std::mem::size_of::<GpuVertex>()
    }

    /// Texture layers referenced by the mesh submitted for this paint.
    /// This is deliberately a fixed-size set: it neither consumes/copies
    /// the mesh nor materializes CPU texels. Presence establishes submitted
    /// textured geometry, not that rasterization produced a visible fragment.
    pub(crate) fn sampled_texture_ids(&self) -> [bool; 50] {
        let mut sampled = [false; 50];
        for (index, slot) in sampled.iter_mut().enumerate() {
            *slot = self.sampled_textures & (1u64 << index) != 0;
        }
        sampled
    }

    /// The triangle list in draw order (three vertices per triangle).
    pub fn vertices(&self) -> &[GpuVertex] {
        &self.vertices
    }

    /// Empty the list, keeping its allocation for the next frame.
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.sampled_textures = 0;
    }

    fn note_sampled(&mut self, vertex: GpuVertex) {
        let id_plus_one = vertex.texture_id_plus_one();
        if (1..=50).contains(&id_plus_one) {
            self.sampled_textures |= 1u64 << (usize::from(id_plus_one) - 1);
        }
    }

    pub(crate) fn push(
        &mut self,
        v0: GpuVertex,
        v1: GpuVertex,
        v2: GpuVertex,
    ) -> Result<(), RenderLimit> {
        if self.budget.is_some() && self.vertices.capacity() - self.vertices.len() < 3 {
            reserve_vec(
                &mut self.vertices,
                3,
                &mut self.charge,
                self.budget.as_ref(),
            )?;
        }
        self.vertices.extend([v0, v1, v2]);
        self.note_sampled(v0);
        self.note_sampled(v1);
        self.note_sampled(v2);
        Ok(())
    }
}

// Capture scopes for RAII management of capture state
