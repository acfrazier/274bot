use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::shaders::{CHROME_SHADER, NAV_SHADER, SCENE_SHADER};
use super::{FRAME_H, FRAME_W, SCENE_H, SCENE_W};
use crate::render::backend::gpu_atlas::GpuAssets;
use crate::render::budget::{RenderBudget, RenderLimit, RenderResource};
use crate::render::nav_debug::NavVertex;
use crate::render::world::GpuVertex;

static CONTEXT: OnceLock<Result<Arc<GpuContext>, String>> = OnceLock::new();
#[cfg(test)]
pub(super) static TEST_ADAPTER_INFO: OnceLock<wgpu::AdapterInfo> = OnceLock::new();
static FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);
pub(super) static GPU_BACKEND_TRIED: AtomicUsize = AtomicUsize::new(0);
pub(super) static SHADER_MODULES_CREATED: AtomicUsize = AtomicUsize::new(0);

fn format_context_limit(error: RenderLimit) -> String {
    error.to_string()
}

fn init_context(device: wgpu::Device, queue: wgpu::Queue) -> Result<Arc<GpuContext>, String> {
    GpuContext::new(device, queue).map_err(format_context_limit)
}

/// Shared-device seam (campaign task 3): hand the host's wgpu device/queue
/// to the process-wide GPU context so the client renders on the host's
/// device and the host binds the frame texture directly (no read-back
/// round-trip). Call before any `GpuBackend` exists; the first context
/// wins — an injection arriving after a self-init (or vice versa) is a
/// no-op, so a slot renderer can never create its own device once the host
/// injected. The headless host never injects and falls back to `init_gpu`.
pub fn inject_device(device: wgpu::Device, queue: wgpu::Queue) {
    CONTEXT.get_or_init(|| init_context(device, queue));
}

pub(super) struct GpuContext {
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) assets: Arc<Mutex<GpuAssets>>,
    pub(super) render_budget: Option<RenderBudget>,
    pub(super) model_bind_group: wgpu::BindGroup,
    pub(super) scene_data_layout: wgpu::BindGroupLayout,
    pub(super) pipeline_scene: wgpu::RenderPipeline,
    pub(super) chrome_layout: wgpu::BindGroupLayout,
    pub(super) chrome_pipeline: wgpu::RenderPipeline,
    pub(super) nav_pipeline: wgpu::RenderPipeline,
}

impl GpuContext {
    pub(super) fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Result<Arc<GpuContext>, RenderLimit> {
        SHADER_MODULES_CREATED.fetch_add(1, Ordering::Relaxed);
        let render_budget = RenderBudget::current();
        let assets = GpuAssets::new(&device, &queue)?;
        let model_bind_group = assets.model_bind_group.clone();
        let model_bind_group_layout = assets.model_bind_group_layout.clone();
        let assets = Arc::new(Mutex::new(assets));

        let scene_data_layout = make_scene_data_layout(&device);
        let pipeline_scene =
            make_scene_pipeline(&device, &model_bind_group_layout, &scene_data_layout);
        let nav_pipeline = make_nav_pipeline(&device);
        let chrome_layout = make_chrome_layout(&device);
        let chrome_pipeline = make_chrome_pipeline(&device, &chrome_layout);

        Ok(Arc::new(GpuContext {
            device,
            queue,
            assets,
            render_budget,
            model_bind_group,
            scene_data_layout,
            pipeline_scene,
            nav_pipeline,
            chrome_layout,
            chrome_pipeline,
        }))
    }

    pub(super) fn scene_bind_group(
        &self,
        brightness: &wgpu::Buffer,
        vertices: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("r274 scene data group"),
            layout: &self.scene_data_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: brightness.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: vertices.as_entire_binding(),
                },
            ],
        })
    }

    pub(super) fn budget_matches_current(&self) -> bool {
        let Some(current) = RenderBudget::current() else {
            return true;
        };
        self.render_budget.as_ref().is_some_and(|configured| {
            configured
                .for_resource(RenderResource::ContextCpu)
                .expect("ContextCpu is a byte-budget resource")
                .same_budget(
                    current
                        .for_resource(RenderResource::ContextCpu)
                        .expect("ContextCpu is a byte-budget resource"),
                )
                && configured
                    .for_resource(RenderResource::ContextGpu)
                    .expect("ContextGpu is a byte-budget resource")
                    .same_budget(
                        current
                            .for_resource(RenderResource::ContextGpu)
                            .expect("ContextGpu is a byte-budget resource"),
                    )
        })
    }
}

pub(super) fn context() -> Option<Arc<GpuContext>> {
    let result = CONTEXT.get_or_init(|| {
        if std::env::var_os("R274_TEST_FORCE_NO_GPU").is_some() {
            return Err("GPU init disabled by R274_TEST_FORCE_NO_GPU (test hook)".into());
        }
        init_gpu()
    });
    match result {
        Ok(ctx) => Some(ctx.clone()),
        Err(err) => {
            if !FAILURE_LOGGED.swap(true, Ordering::Relaxed) {
                eprintln!("gpu: {err}; falling back to the CPU backend");
            }
            None
        }
    }
}

pub(super) fn check_vertex_storage(
    flags: wgpu::DownlevelFlags,
    max_storage_buffers_per_shader_stage: u32,
) -> Result<(), &'static str> {
    if !flags.contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
        || max_storage_buffers_per_shader_stage == 0
    {
        return Err("adapter does not support vertex-stage storage buffers");
    }
    Ok(())
}

fn backend_attempts() -> Vec<wgpu::Backends> {
    if let Some(backends) = wgpu::Backends::from_env() {
        return vec![backends];
    }
    if cfg!(windows) {
        vec![wgpu::Backends::VULKAN, wgpu::Backends::DX12]
    } else {
        vec![wgpu::Backends::default()]
    }
}

fn device_on(
    backends: wgpu::Backends,
    power_preference: wgpu::PowerPreference,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    let instance = wgpu::Instance::new(
        wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        }
        .with_env(),
    );
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .map_err(|e| format!("no adapter: {e}"))?;
    check_vertex_storage(
        adapter.get_downlevel_capabilities().flags,
        adapter.limits().max_storage_buffers_per_shader_stage,
    )?;
    let device_and_queue = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("r274 client"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        experimental_features: wgpu::ExperimentalFeatures::default(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::default(),
    }))
    .map_err(|e| format!("device: {e}"))?;
    #[cfg(test)]
    TEST_ADAPTER_INFO.get_or_init(|| adapter.get_info());
    Ok(device_and_queue)
}

fn init_gpu() -> Result<Arc<GpuContext>, String> {
    let power_preference =
        wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
    let mut last_error = String::new();
    for backends in backend_attempts() {
        match device_on(backends, power_preference) {
            Ok((device, queue)) => return init_context(device, queue),
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ChromeVertex {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
}

fn alpha_blend_target() -> [Option<wgpu::ColorTargetState>; 1] {
    [Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        }),
        write_mask: wgpu::ColorWrites::ALL,
    })]
}

fn triangle_primitive() -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        topology: wgpu::PrimitiveTopology::TriangleList,
        strip_index_format: None,
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: None,
        unclipped_depth: false,
        polygon_mode: wgpu::PolygonMode::Fill,
        conservative: false,
    }
}

fn make_scene_data_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("r274 scene data layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        3 * std::mem::size_of::<GpuVertex>() as u64,
                    ),
                },
                count: None,
            },
        ],
    })
}

fn make_scene_pipeline(
    device: &wgpu::Device,
    model_layout: &wgpu::BindGroupLayout,
    scene_data_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("r274 scene shader"),
        source: wgpu::ShaderSource::Wgsl(SCENE_SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("r274 scene layout"),
        bind_group_layouts: &[Some(model_layout), Some(scene_data_layout)],
        immediate_size: 0,
    });
    let targets = alpha_blend_target();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("r274 scene"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GpuVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![
                    0 => Sint16x4,
                    1 => Sint16x2,
                    2 => Uint32,
                ],
            }],
        },
        primitive: triangle_primitive(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn make_nav_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("r274 nav overlay shader"),
        source: wgpu::ShaderSource::Wgsl(NAV_SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("r274 nav overlay layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("r274 nav overlay"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<NavVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Unorm8x4],
            }],
        },
        primitive: triangle_primitive(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn make_chrome_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("r274 chrome composite layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn make_chrome_pipeline(
    device: &wgpu::Device,
    chrome_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("r274 chrome composite shader"),
        source: wgpu::ShaderSource::Wgsl(CHROME_SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("r274 chrome composite pipeline layout"),
        bind_group_layouts: &[Some(chrome_layout)],
        immediate_size: 0,
    });
    let targets = alpha_blend_target();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("r274 chrome composite"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ChromeVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2],
            }],
        },
        primitive: triangle_primitive(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) struct QuadLayerSpec {
    pub(super) tex_label: &'static str,
    pub(super) group_label: &'static str,
    pub(super) buf_label: &'static str,
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) width: u32,
    pub(super) height: u32,
}

pub(super) struct QuadLayer {
    pub(super) texture: wgpu::Texture,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) vertex_buf: wgpu::Buffer,
    pub(super) rgba: Vec<u8>,
}

pub(super) fn make_scene_target(device: &wgpu::Device) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("r274 scene"),
        size: wgpu::Extent3d {
            width: SCENE_W,
            height: SCENE_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

pub(super) fn make_frame_target(
    device: &wgpu::Device,
    label: &'static str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: FRAME_W,
            height: FRAME_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

pub(super) fn make_nearest_sampler(device: &wgpu::Device, label: &'static str) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

pub(super) fn make_texture_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    label: &'static str,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

pub(super) fn make_quad_layer(
    context: &GpuContext,
    spec: QuadLayerSpec,
    sampler: &wgpu::Sampler,
) -> QuadLayer {
    let texture = context.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(spec.tex_label),
        size: wgpu::Extent3d {
            width: spec.width,
            height: spec.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let bind_group = make_texture_bind_group(
        &context.device,
        &context.chrome_layout,
        spec.group_label,
        &view,
        sampler,
    );
    let x0 = spec.x as f32;
    let y0 = spec.y as f32;
    let x1 = (spec.x + spec.width) as f32;
    let y1 = (spec.y + spec.height) as f32;
    let vertices: [ChromeVertex; 6] = [
        ChromeVertex {
            x: x0,
            y: y0,
            u: 0.0,
            v: 0.0,
        },
        ChromeVertex {
            x: x1,
            y: y0,
            u: 1.0,
            v: 0.0,
        },
        ChromeVertex {
            x: x0,
            y: y1,
            u: 0.0,
            v: 1.0,
        },
        ChromeVertex {
            x: x0,
            y: y1,
            u: 0.0,
            v: 1.0,
        },
        ChromeVertex {
            x: x1,
            y: y0,
            u: 1.0,
            v: 0.0,
        },
        ChromeVertex {
            x: x1,
            y: y1,
            u: 1.0,
            v: 1.0,
        },
    ];
    let vertex_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(spec.buf_label),
        size: std::mem::size_of_val(&vertices) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    context
        .queue
        .write_buffer(&vertex_buf, 0, bytemuck::cast_slice(&vertices));
    let bytes_per_row = (spec.width * 4).div_ceil(256) * 256;
    QuadLayer {
        texture,
        bind_group,
        vertex_buf,
        rgba: vec![0u8; (bytes_per_row * spec.height) as usize],
    }
}

fn mip_level_bytes(
    texture: &wgpu::Texture,
    mip: u32,
    block_dims: (u32, u32),
    bytes_per_block: u64,
) -> Option<u64> {
    let width = u64::from((texture.width() >> mip).max(1).div_ceil(block_dims.0));
    let height = u64::from((texture.height() >> mip).max(1).div_ceil(block_dims.1));
    let layers = if texture.dimension() == wgpu::TextureDimension::D3 {
        u64::from((texture.depth_or_array_layers() >> mip).max(1))
    } else {
        u64::from(texture.depth_or_array_layers())
    };
    width
        .checked_mul(height)?
        .checked_mul(layers)?
        .checked_mul(bytes_per_block)?
        .checked_mul(u64::from(texture.sample_count()))
}

pub(crate) fn logical_texture_bytes(texture: &wgpu::Texture) -> usize {
    let format = texture.format();
    let bytes_per_block = u64::from(
        format
            .block_copy_size(None)
            .expect("GPU texture format has a known block size"),
    );
    let block_dims = format.block_dimensions();
    let bytes = (0..texture.mip_level_count())
        .try_fold(0u64, |total, mip| {
            total.checked_add(mip_level_bytes(texture, mip, block_dims, bytes_per_block)?)
        })
        .expect("GPU texture logical byte size fits u64");
    usize::try_from(bytes).expect("GPU texture logical byte size fits usize")
}
