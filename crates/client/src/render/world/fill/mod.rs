pub(super) mod context;
mod scene;
mod scene_fill;
pub(super) mod traversal;

#[cfg(test)]
pub(crate) mod fill_trace;

#[cfg(test)]
pub(crate) fn fill_for_test(
    render: &mut super::RenderWorld,
    world: &mut crate::core::world::World,
    pix: &mut crate::graphics::Pix3DDraw,
    surface: &mut crate::graphics::Pix2D,
    models: crate::render::world::ModelContext<'_>,
    next: (i32, i32, i32),
    check_adjacent: bool,
) -> Result<(), crate::render::budget::RenderLimit> {
    let mut ctx = context::FillCtx::new(render, world, pix, surface, models);
    traversal::fill(&mut ctx, next, check_adjacent)
}

#[cfg(test)]
pub(crate) use fill_trace::{FillEvent, FillKind};
