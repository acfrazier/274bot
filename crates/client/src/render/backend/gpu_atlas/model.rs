use super::ScratchBytes;
use crate::graphics::Pix8;
use crate::render::budget::{BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource};

pub(super) const MODEL_LAYERS: u32 = 50;
pub(super) const MODEL_CELL: u32 = 128;
pub(super) const MODEL_MIP_LEVELS: u32 = 8;
const MODEL_COPY_ALIGN: u32 = 256;

pub(super) struct ModelResources {
    pub storage: crate::profiling::Allocation,
    pub charge: Option<BudgetCharge>,
    pub atlas: wgpu::Texture,
    pub bind_group_layout: wgpu::BindGroupLayout,
    pub bind_group: wgpu::BindGroup,
}

fn create_model_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("r274 model sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

fn create_model_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("r274 model texture array layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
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

pub(super) fn create_model_resources(device: &wgpu::Device) -> Result<ModelResources, RenderLimit> {
    let context_gpu_budget = RenderBudget::current_resource(RenderResource::ContextGpu);
    let model_bytes =
        super::rgba_texture_bytes(MODEL_CELL, MODEL_CELL, MODEL_LAYERS, MODEL_MIP_LEVELS)
            .ok_or_else(|| {
                super::resource_overflow(RenderResource::ContextGpu, context_gpu_budget.as_ref())
            })?;
    let charge = context_gpu_budget
        .as_ref()
        .map(|budget| budget.reserve(model_bytes))
        .transpose()?;
    let atlas = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("r274 model texture array"),
        size: wgpu::Extent3d {
            width: MODEL_CELL,
            height: MODEL_CELL,
            depth_or_array_layers: MODEL_LAYERS,
        },
        mip_level_count: MODEL_MIP_LEVELS,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = atlas.create_view(&Default::default());
    let sampler = create_model_sampler(device);
    let bind_group_layout = create_model_bind_group_layout(device);
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("r274 model texture array group"),
        layout: &bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let storage = crate::profiling::Allocation::new(0, crate::profiling::texture_bytes(&atlas));
    Ok(ModelResources {
        storage,
        charge,
        atlas,
        bind_group_layout,
        bind_group,
    })
}

pub(super) fn downsample_rgba(src: &[u8], width: u32) -> Vec<u8> {
    let side = width as usize / 2;
    let mut dst = vec![0u8; side * side * 4];
    downsample_rgba_into(src, width, &mut dst);
    dst
}

fn downsample_rgba_into(src: &[u8], width: u32, dst: &mut [u8]) {
    let w = width as usize;
    let hw = w / 2;
    for y in 0..hw {
        for x in 0..hw {
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut a = 0u32;
            for oy in 0..2 {
                for ox in 0..2 {
                    let i = ((y * 2 + oy) * w + (x * 2 + ox)) * 4;
                    r += src[i] as u32;
                    g += src[i + 1] as u32;
                    b += src[i + 2] as u32;
                    a += src[i + 3] as u32;
                }
            }
            let o = (y * hw + x) * 4;
            dst[o] = (r / 4) as u8;
            dst[o + 1] = (g / 4) as u8;
            dst[o + 2] = (b / 4) as u8;
            dst[o + 3] = (a / 4) as u8;
        }
    }
}

pub(super) fn rgba_mip_chain(lod0: &[u8], mut width: u32) -> Vec<(u32, Vec<u8>)> {
    let mut chain = vec![(width, lod0.to_vec())];
    let mut src = lod0.to_vec();
    while width > 1 {
        src = downsample_rgba(&src, width);
        width /= 2;
        chain.push((width, src.clone()));
    }
    chain
}

fn palette_lookup(palette: &[i32], data: i8) -> i32 {
    let idx = data as i32;
    if idx < 0 {
        0
    } else {
        palette.get(idx as usize).copied().unwrap_or(0)
    }
}

pub(super) fn rasterize_model_texture(texture: &Pix8, palette: &[i32], dst: &mut [u8]) {
    let cell = MODEL_CELL as usize;
    let high_mem = texture.wi == 128;
    for y in 0..cell {
        for x in 0..cell {
            let src_idx = if high_mem {
                x + y * cell
            } else {
                (x >> 1) + ((y >> 1) << 6)
            };
            let data = texture.data.get(src_idx).copied().unwrap_or(0);
            let rgb = palette_lookup(palette, data);
            let i = (y * cell + x) * 4;
            dst[i] = ((rgb >> 16) & 0xff) as u8;
            dst[i + 1] = ((rgb >> 8) & 0xff) as u8;
            dst[i + 2] = (rgb & 0xff) as u8;
            dst[i + 3] = if rgb != 0 { 255 } else { 0 };
        }
    }
}

struct MipUpload<'a> {
    layer: u32,
    level: u32,
    width: u32,
    bytes_per_row: u32,
    data: &'a [u8],
}

fn padded_row_bytes(width: u32) -> (u32, u32) {
    let unpadded = width * 4;
    let padded = unpadded.div_ceil(MODEL_COPY_ALIGN) * MODEL_COPY_ALIGN;
    (unpadded, padded)
}

fn copy_padded_rows(src: &[u8], dst: &mut [u8], height: usize, unpadded: usize, padded: usize) {
    for y in 0..height {
        dst[y * padded..y * padded + unpadded]
            .copy_from_slice(&src[y * unpadded..(y + 1) * unpadded]);
    }
}

fn upload_model_mip(queue: &wgpu::Queue, model_atlas: &wgpu::Texture, upload: MipUpload<'_>) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: model_atlas,
            mip_level: upload.level,
            origin: wgpu::Origin3d {
                x: 0,
                y: 0,
                z: upload.layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        upload.data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(upload.bytes_per_row),
            rows_per_image: Some(upload.width),
        },
        wgpu::Extent3d {
            width: upload.width,
            height: upload.width,
            depth_or_array_layers: 1,
        },
    );
}

fn write_model_mips_unbudgeted(
    queue: &wgpu::Queue,
    model_atlas: &wgpu::Texture,
    layer: u32,
    lod0: &[u8],
) {
    for (level, (width, rgba)) in rgba_mip_chain(lod0, MODEL_CELL).into_iter().enumerate() {
        let (unpadded, padded) = padded_row_bytes(width);
        let data = if padded == unpadded {
            rgba
        } else {
            let mut buf = vec![0u8; (padded * width) as usize];
            copy_padded_rows(
                &rgba,
                &mut buf,
                width as usize,
                unpadded as usize,
                padded as usize,
            );
            buf
        };
        upload_model_mip(
            queue,
            model_atlas,
            MipUpload {
                layer,
                level: level as u32,
                width,
                bytes_per_row: padded,
                data: &data,
            },
        );
    }
}

fn pad_mip_budgeted(
    rgba: &[u8],
    width: u32,
    budget: &ByteBudget,
) -> Result<(u32, Option<ScratchBytes>), RenderLimit> {
    let (unpadded, padded) = padded_row_bytes(width);
    if padded == unpadded {
        return Ok((padded, None));
    }
    let len = (padded as usize)
        .checked_mul(width as usize)
        .ok_or_else(|| super::budget_error(budget))?;
    let mut scratch = ScratchBytes::zeroed(len, Some(budget))?;
    copy_padded_rows(
        rgba,
        &mut scratch.bytes,
        width as usize,
        unpadded as usize,
        padded as usize,
    );
    Ok((padded, Some(scratch)))
}

fn downsample_mip_budgeted(
    rgba: &[u8],
    width: u32,
    budget: &ByteBudget,
) -> Result<ScratchBytes, RenderLimit> {
    let next_width = width / 2;
    let next_len = (next_width as usize)
        .checked_mul(next_width as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| super::budget_error(budget))?;
    let mut next = ScratchBytes::zeroed(next_len, Some(budget))?;
    downsample_rgba_into(rgba, width, &mut next.bytes);
    Ok(next)
}

fn write_model_mips_budgeted(
    queue: &wgpu::Queue,
    model_atlas: &wgpu::Texture,
    layer: u32,
    lod0: &[u8],
    budget: &ByteBudget,
) -> Result<(), RenderLimit> {
    let mut previous: Option<ScratchBytes> = None;
    let mut width = MODEL_CELL;
    for level in 0..MODEL_MIP_LEVELS {
        let rgba = previous
            .as_ref()
            .map_or(lod0, |scratch| scratch.bytes.as_slice());
        let (padded, padded_data) = pad_mip_budgeted(rgba, width, budget)?;
        let data = padded_data
            .as_ref()
            .map_or(rgba, |scratch| scratch.bytes.as_slice());
        upload_model_mip(
            queue,
            model_atlas,
            MipUpload {
                layer,
                level,
                width,
                bytes_per_row: padded,
                data,
            },
        );
        if width == 1 {
            break;
        }
        let next = downsample_mip_budgeted(rgba, width, budget)?;
        previous = Some(next);
        width /= 2;
    }
    Ok(())
}

pub(super) fn write_model_mips(
    queue: &wgpu::Queue,
    model_atlas: &wgpu::Texture,
    layer: u32,
    lod0: &[u8],
    budget: Option<&ByteBudget>,
) -> Result<(), RenderLimit> {
    match budget {
        Some(budget) => write_model_mips_budgeted(queue, model_atlas, layer, lod0, budget),
        None => {
            write_model_mips_unbudgeted(queue, model_atlas, layer, lod0);
            Ok(())
        }
    }
}
