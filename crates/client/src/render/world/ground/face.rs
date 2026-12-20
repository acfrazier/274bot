//! GPU model-face capture.

use crate::dash3d::Model;
use crate::graphics::Pix3DDraw;
use crate::render::budget::RenderLimit;

use super::super::types::{ClipVertex, SCENE_VIEW_W};
use super::capture::{clip_near_plane, compute_face_uvs, face_winding_passes};
use super::vertex::{GpuVertex, SceneMesh};

#[derive(Clone, Copy)]
struct FaceTexture {
    id: u32,
    u: [u32; 3],
    v: [u32; 3],
}

#[derive(Clone, Copy)]
struct FaceAttributes {
    shades: [i32; 3],
    alpha: u8,
    texture: Option<FaceTexture>,
}

impl FaceAttributes {
    fn new(model: &Model, face: usize, abc: [i32; 3]) -> Option<Self> {
        let (Some(fca), Some(fcb), Some(fcc)) = (
            &model.face_colour_a,
            &model.face_colour_b,
            &model.face_colour_c,
        ) else {
            return None;
        };
        let render_type = model
            .face_render_type
            .as_ref()
            .and_then(|types| types.get(face))
            .copied()
            .unwrap_or(0);
        let r#type = render_type & 0x3;
        let shades = face_shades(fca, fcb, fcc, face, r#type);
        let trans = model
            .face_alpha
            .as_ref()
            .and_then(|alphas| alphas.get(face))
            .copied()
            .unwrap_or(0);
        let alpha = if trans == 0 {
            255
        } else {
            (256 - trans).clamp(0, 255) as u8
        };
        let texture = if r#type == 2 || r#type == 3 {
            Some(face_texture(model, face, abc, render_type)?)
        } else {
            None
        };
        Some(Self {
            shades,
            alpha,
            texture,
        })
    }
}

pub(super) fn capture_model_face_impl(
    model: &Model,
    face: usize,
    abc: [i32; 3],
    view: [(i32, i32, i32); 3],
    pix: &mut Pix3DDraw,
) -> Result<(), RenderLimit> {
    let Some(attributes) = FaceAttributes::new(model, face, abc) else {
        return Ok(());
    };
    let vertices = make_vertices(view, attributes.shades, attributes.texture);
    let near_clipped = vertices.iter().any(|vertex| vertex.z < 50);
    let mut clipped = [vertices[0]; 4];
    let clipped_len = if near_clipped {
        clip_near_plane(vertices, &mut clipped)
    } else {
        clipped[..3].copy_from_slice(&vertices);
        3
    };
    let clipped = &clipped[..clipped_len];
    if clipped.len() < 3 || (near_clipped && !face_winding_passes(pix, clipped)) {
        return Ok(());
    }
    let polygon_hclip = attributes.texture.is_some()
        && near_clipped
        && clipped.iter().any(|vertex| {
            let x = pix.origin_x + vertex.x.wrapping_shl(9) / vertex.z;
            !(0..SCENE_VIEW_W).contains(&x)
        });
    let Some(mesh) = pix.capture.as_mut() else {
        return Ok(());
    };
    emit_polygon(mesh, clipped, attributes, polygon_hclip)
}

fn face_shades(fca: &[i32], fcb: &[i32], fcc: &[i32], face: usize, r#type: i32) -> [i32; 3] {
    if r#type == 1 || r#type == 3 {
        let shade = fca.get(face).copied().unwrap_or(0);
        [shade, shade, shade]
    } else {
        [
            fca.get(face).copied().unwrap_or(0),
            fcb.get(face).copied().unwrap_or(0),
            fcc.get(face).copied().unwrap_or(0),
        ]
    }
}

fn face_texture(
    model: &Model,
    face: usize,
    abc: [i32; 3],
    render_type: i32,
) -> Option<FaceTexture> {
    let tex_id = model
        .face_colour
        .as_ref()
        .and_then(|colours| colours.get(face))?;
    let tex_id = (*tex_id).clamp(0, 49) as u32;
    let textured_face = (render_type >> 2) as usize;
    let [a, b, c] = abc.map(|vertex| vertex as usize);
    let (u, v) = model_uvs(model, textured_face, [a, b, c]);
    Some(FaceTexture {
        id: tex_id + 1,
        u,
        v,
    })
}

fn model_uvs(model: &Model, textured_face: usize, face: [usize; 3]) -> ([u32; 3], [u32; 3]) {
    match (
        &model.point_x,
        &model.point_y,
        &model.point_z,
        &model.face_texture_p,
        &model.face_texture_m,
        &model.face_texture_n,
    ) {
        (Some(px), Some(py), Some(pz), Some(tex_p), Some(tex_m), Some(tex_n)) => {
            match (
                tex_p.get(textured_face),
                tex_m.get(textured_face),
                tex_n.get(textured_face),
            ) {
                (Some(&t_a), Some(&t_b), Some(&t_c)) => {
                    compute_face_uvs(px, py, pz, face, [t_a as usize, t_b as usize, t_c as usize])
                }
                _ => ([0, 255, 0], [0, 0, 255]),
            }
        }
        _ => ([0, 255, 0], [0, 0, 255]),
    }
}

fn texture_u(texture: Option<FaceTexture>, index: usize) -> u32 {
    match texture {
        Some(texture) => texture.u[index],
        None => 0,
    }
}

fn texture_v(texture: Option<FaceTexture>, index: usize) -> u32 {
    match texture {
        Some(texture) => texture.v[index],
        None => 0,
    }
}

fn make_vertex(
    view: [(i32, i32, i32); 3],
    shades: [i32; 3],
    texture: Option<FaceTexture>,
    index: usize,
) -> ClipVertex {
    ClipVertex {
        x: view[index].0,
        y: view[index].1,
        z: view[index].2,
        shade: shades[index],
        u: texture_u(texture, index),
        v: texture_v(texture, index),
    }
}

fn make_vertices(
    view: [(i32, i32, i32); 3],
    shades: [i32; 3],
    texture: Option<FaceTexture>,
) -> [ClipVertex; 3] {
    [
        make_vertex(view, shades, texture, 0),
        make_vertex(view, shades, texture, 1),
        make_vertex(view, shades, texture, 2),
    ]
}

fn emit_polygon(
    mesh: &mut SceneMesh,
    clipped: &[ClipVertex],
    attributes: FaceAttributes,
    polygon_hclip: bool,
) -> Result<(), RenderLimit> {
    for i in 1..clipped.len() - 1 {
        let v0 = capture_vertex(&clipped[0], attributes, polygon_hclip)?;
        let v1 = capture_vertex(&clipped[i], attributes, polygon_hclip)?;
        let v2 = capture_vertex(&clipped[i + 1], attributes, polygon_hclip)?;
        mesh.push(v0, v1, v2)?;
    }
    Ok(())
}

fn capture_vertex(
    vertex: &ClipVertex,
    attributes: FaceAttributes,
    polygon_hclip: bool,
) -> Result<GpuVertex, RenderLimit> {
    let mut captured = match attributes.texture {
        Some(texture) => GpuVertex::textured(
            [vertex.x, vertex.y, vertex.z],
            [vertex.u, vertex.v],
            vertex.shade,
            attributes.alpha,
            texture.id,
        )?,
        None => GpuVertex::new(vertex.x, vertex.y, vertex.z, vertex.shade, attributes.alpha)?,
    };
    if polygon_hclip {
        captured.attributes |= GpuVertex::POLYGON_HCLIP;
    }
    Ok(captured)
}
