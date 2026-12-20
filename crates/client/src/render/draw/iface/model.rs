use crate::client::client::Client;
use crate::config::if_type::IfTypeView;
use crate::dash3d::model::RenderModel;
use crate::graphics::{Pix2D, Pix3D};
use crate::render::budget::{RenderBudget, RenderLimit, RenderResource};
use crate::render::Renderer;

struct ModelFrame {
    primary: i32,
    secondary: i32,
}

struct ModelEye {
    y: i32,
    z: i32,
}

pub(super) struct ModelPlacement {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) clip: (i32, i32, i32, i32),
}

pub(super) fn draw_model(
    renderer: &mut Renderer,
    client: &Client,
    child: &IfTypeView<'_>,
    placement: ModelPlacement,
    surface: &mut Pix2D,
) -> Result<(), RenderLimit> {
    let saved_origin_x = renderer.pix3d.origin_x;
    let saved_origin_y = renderer.pix3d.origin_y;
    renderer.pix3d.origin_x = placement.x + child.width / 2;
    renderer.pix3d.origin_y = placement.y + child.height / 2;
    let result = draw_model_inner(renderer, client, child, surface);
    renderer.pix3d.origin_x = saved_origin_x;
    renderer.pix3d.origin_y = saved_origin_y;
    if result.is_err() {
        surface.set_clipping(
            placement.clip.0,
            placement.clip.1,
            placement.clip.2,
            placement.clip.3,
        );
    }
    result
}

fn draw_model_inner(
    renderer: &mut Renderer,
    client: &Client,
    child: &IfTypeView<'_>,
    surface: &mut Pix2D,
) -> Result<(), RenderLimit> {
    let eye = model_eye(child);
    let active = Renderer::get_if_active(client, child.id);
    let model_anim = if active {
        child.model_anim2
    } else {
        child.model_anim
    };
    let model = model_result(client, child, model_anim, active)?;
    if let Some(model) = model {
        model.obj_render(
            &mut renderer.pix3d,
            surface,
            [0, child.model_yan, 0],
            child.model_xan,
            [0, eye.y, eye.z],
        )?;
    }
    Ok(())
}

fn model_eye(child: &IfTypeView<'_>) -> ModelEye {
    let sin_xan = Pix3D::sin_table()
        .get(child.model_xan as usize)
        .copied()
        .unwrap_or(0);
    let cos_xan = Pix3D::cos_table()
        .get(child.model_xan as usize)
        .copied()
        .unwrap_or(0);
    ModelEye {
        y: sin_xan.wrapping_mul(child.model_zoom) >> 16,
        z: cos_xan.wrapping_mul(child.model_zoom) >> 16,
    }
}

fn model_result(
    client: &Client,
    child: &IfTypeView<'_>,
    model_anim: i32,
    active: bool,
) -> Result<Option<RenderModel>, RenderLimit> {
    if model_anim == -1 {
        return get_model(
            client,
            child,
            ModelFrame {
                primary: -1,
                secondary: -1,
            },
            active,
        );
    }
    if (model_anim as usize) >= client.cache.seqs.len() {
        return Ok(None);
    }
    let seq = &client.cache.seqs[model_anim as usize];
    let frame = child.anim_frame as usize;
    match (seq.frames.as_ref(), seq.iframes.as_ref()) {
        (Some(frames), Some(iframes)) if frame < frames.len() && frame < iframes.len() => {
            get_model(
                client,
                child,
                ModelFrame {
                    primary: frames[frame],
                    secondary: iframes[frame],
                },
                active,
            )
        }
        _ => Ok(None),
    }
}

fn get_model(
    client: &Client,
    child: &IfTypeView<'_>,
    frame: ModelFrame,
    active: bool,
) -> Result<Option<RenderModel>, RenderLimit> {
    let local_player = client.local_player.as_ref();
    match RenderBudget::current_resource(RenderResource::HeadModels).as_ref() {
        Some(budget) => child.try_get_temp_model_for_render(
            &client.cache,
            local_player,
            frame.primary,
            frame.secondary,
            active,
            budget,
        ),
        None => Ok(child
            .get_temp_model(
                &client.cache,
                local_player,
                frame.primary,
                frame.secondary,
                active,
            )
            .map(Into::into)),
    }
}
