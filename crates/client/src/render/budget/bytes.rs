/// Logical byte-owner totals used by the on-demand reconciliation census.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderBytes {
    pub(crate) cpu_surfaces: usize,
    pub(crate) cpu_retained_3d: usize,
    pub(crate) output_pixels: usize,
    pub(crate) capture: usize,
    pub(crate) nav_vertices: usize,
    pub(crate) nav_quads: usize,
    pub(crate) nav_edges: usize,
    pub(crate) nav_input: usize,
    pub(crate) head_models: usize,
    pub(crate) head_misc: usize,
    pub(crate) temp_models: usize,
    pub(crate) shared_models: usize,
    pub(crate) shared_sprites: usize,
    pub(crate) gpu_fixed_textures: usize,
    pub(crate) gpu_fixed_buffers: usize,
    pub(crate) gpu_vertex_live: usize,
    pub(crate) gpu_vertex_retired: usize,
    pub(crate) gpu_nav_target: usize,
    pub(crate) gpu_nav_vertices: usize,
    pub(crate) gpu_retained_present: usize,
    pub(crate) gpu_upload_scratch: usize,
    pub(crate) context_cpu: usize,
    pub(crate) context_gpu: usize,
    pub(crate) scalar_state: usize,
}

impl RenderBytes {
    pub const fn cpu_surfaces(self) -> usize {
        self.cpu_surfaces
    }
    pub const fn cpu_retained_3d(self) -> usize {
        self.cpu_retained_3d
    }
    pub const fn output_pixels(self) -> usize {
        self.output_pixels
    }
    pub const fn capture(self) -> usize {
        self.capture
    }
    pub const fn nav_vertices(self) -> usize {
        self.nav_vertices
    }
    pub const fn nav_quads(self) -> usize {
        self.nav_quads
    }
    pub const fn nav_edges(self) -> usize {
        self.nav_edges
    }
    pub const fn nav_input(self) -> usize {
        self.nav_input
    }
    pub const fn head_models(self) -> usize {
        self.head_models
    }
    pub const fn head_misc(self) -> usize {
        self.head_misc
    }
    pub const fn temp_models(self) -> usize {
        self.temp_models
    }
    pub const fn shared_models(self) -> usize {
        self.shared_models
    }
    pub const fn shared_sprites(self) -> usize {
        self.shared_sprites
    }
    pub const fn gpu_fixed_textures(self) -> usize {
        self.gpu_fixed_textures
    }
    pub const fn gpu_fixed_buffers(self) -> usize {
        self.gpu_fixed_buffers
    }
    /// Process-wide scene vertex storage. Count this snapshot once per process,
    /// like the shared context/store rows, never once per GPU head.
    pub const fn gpu_vertex_live(self) -> usize {
        self.gpu_vertex_live
    }
    pub const fn gpu_vertex_retired(self) -> usize {
        self.gpu_vertex_retired
    }
    pub const fn gpu_nav_target(self) -> usize {
        self.gpu_nav_target
    }
    pub const fn gpu_nav_vertices(self) -> usize {
        self.gpu_nav_vertices
    }
    pub const fn gpu_retained_present(self) -> usize {
        self.gpu_retained_present
    }
    pub const fn gpu_upload_scratch(self) -> usize {
        self.gpu_upload_scratch
    }
    pub const fn context_cpu(self) -> usize {
        self.context_cpu
    }
    pub const fn context_gpu(self) -> usize {
        self.context_gpu
    }
    pub const fn scalar_state(self) -> usize {
        self.scalar_state
    }

    /// Add storage whose lifetime is owned by the slot, not the Renderer:
    /// the CPU image, host nav input and render-backed world allocations.
    pub fn with_host_storage(
        mut self,
        output_pixels: usize,
        nav_input: usize,
        world_storage: usize,
    ) -> Self {
        self.output_pixels = output_pixels;
        self.nav_input = nav_input;
        self.head_misc += world_storage;
        self
    }

    /// Head-owned bytes only. These totals can be summed across heads.
    /// Add one deduplicated process snapshot separately with [`Self::process_total`].
    pub const fn head_total(self) -> usize {
        self.cpu_surfaces
            .saturating_add(self.cpu_retained_3d)
            .saturating_add(self.output_pixels)
            .saturating_add(self.capture)
            .saturating_add(self.nav_vertices)
            .saturating_add(self.nav_quads)
            .saturating_add(self.nav_edges)
            .saturating_add(self.nav_input)
            .saturating_add(self.head_models)
            .saturating_add(self.head_misc)
            .saturating_add(self.temp_models)
            .saturating_add(self.gpu_fixed_textures)
            .saturating_add(self.gpu_fixed_buffers)
            .saturating_add(self.gpu_nav_target)
            .saturating_add(self.gpu_nav_vertices)
            .saturating_add(self.gpu_retained_present)
            .saturating_add(self.gpu_upload_scratch)
            .saturating_add(self.scalar_state)
    }

    /// Shared process bytes, repeated in each head's census for observation.
    /// Count these rows once per process, never once per head.
    pub const fn process_total(self) -> usize {
        self.shared_models
            .saturating_add(self.shared_sprites)
            .saturating_add(self.gpu_vertex_live)
            .saturating_add(self.gpu_vertex_retired)
            .saturating_add(self.context_cpu)
            .saturating_add(self.context_gpu)
    }
}

pub(crate) fn vec_capacity_bytes<T>(values: &Vec<T>) -> usize {
    values.capacity() * std::mem::size_of::<T>()
}
