//! Common, allocation-free owner census for the drawing-memory A/B.
//!
//! Included capacities are the renderer's CPU `PixMap` pixels (draw area,
//! optional in-game areas, and title areas), optional minimap pixels, the
//! four minimap/compass mask vectors, tile-occupancy stamps, active map
//! function vectors and owned sprite pixels, the per-chat string buffers,
//! texture animation scratch, and title rune/icon storage. The map-function
//! sprite-slot and rune-slot fields measure their `Vec` element storage;
//! their nested pixel/palette fields measure only initialized sprites' owned
//! buffers. `renderer_inline_bytes` and `backend_inline_bytes` are scalar
//! layouts, not heap payload.
//!
//! This is deliberately a partial owner view. Shared `Media` allocations,
//! allocator metadata, `Pix3D`/`RenderWorld` internals, private retained
//! title/graphic caches, and backend-owned retained storage are excluded.
//! In particular it does not count the `graphic_sprites` cache because its
//! representation differs between the comparator and candidate. It never
//! treats a Rust descriptor or inline size as GPU payload. A CPU output is
//! measured only when the supplied `FrameOutput` is a `PixMap`; GPU texture
//! storage and handles are outside this census.

use std::mem::size_of;

use crate::graphics::{Pix32, Pix8, PixMap};
use crate::render::backend::{BackendKind, FrameOutput};
use crate::render::Renderer;

/// Fixed-storage, primitive-only snapshot of comparable drawing owners.
///
/// All byte capacities are actual `Vec::capacity()` values multiplied by
/// the element size, except `chat_string_capacity_bytes`, which sums the
/// byte capacities of the 50 owned chat strings. Optional owner fields are
/// `None` only when the corresponding owner is absent. Surface arrays use
/// `None` for absent `PixMap`s; their slot order is documented inline.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Census {
    /// Inline size of this fixed-storage result, useful for accounting for
    /// the diagnostic value itself when it is retained by the caller.
    pub diagnostic_inline_bytes: usize,
    /// `size_of::<Renderer>()`; includes inline descriptors and scalars,
    /// but is not a measure of pointees or other heap allocations.
    pub renderer_inline_bytes: usize,
    /// Concrete `RenderBackend` value size behind the renderer's box. This
    /// is a layout size only; it excludes the box allocation's metadata.
    pub backend_inline_bytes: usize,
    /// Renderer frame cycle at the instant of the census.
    pub scene_cycle: i32,
    /// Whether the renderer reports the GPU backend as selected.
    pub gpu_backend: bool,

    /// Capacity bytes for `Renderer::draw_area.pixels`.
    pub draw_area_pixel_capacity_bytes: usize,
    /// Capacities for `area_game`, `area_map`, `area_side`, `area_chat`,
    /// `area_backbase1`, `area_backbase2`, and `area_backhmid1`, in order.
    pub game_area_pixel_capacity_bytes: [Option<usize>; 7],
    /// Capacities for `image_title0` through `image_title8`, in order.
    pub title_area_pixel_capacity_bytes: [Option<usize>; 9],
    /// Capacity bytes for `minimap.data`, if the minimap exists.
    pub minimap_pixel_capacity_bytes: Option<usize>,

    /// Capacity bytes for the four per-row mask vectors.
    pub compass_mask_line_offsets_capacity_bytes: usize,
    pub compass_mask_line_lengths_capacity_bytes: usize,
    pub minimap_mask_line_offsets_capacity_bytes: usize,
    pub minimap_mask_line_lengths_capacity_bytes: usize,
    /// Capacity bytes for `tile_last_occupied_cycle`.
    pub tile_last_occupied_cycle_capacity_bytes: usize,

    /// Capacity bytes for the active map-function coordinate arrays.
    pub active_map_function_x_capacity_bytes: usize,
    pub active_map_function_z_capacity_bytes: usize,
    /// Capacity bytes of the `Vec<Option<Pix32>>` slot storage, including
    /// inline Rust descriptors but not nested pixel buffers.
    pub active_map_function_sprite_slots_capacity_bytes: usize,
    /// Sum of `Pix32::data` capacity bytes in initialized map-function
    /// sprite slots.
    pub active_map_function_sprite_pixels_capacity_bytes: usize,

    /// Sum of the allocated byte capacities of the 50 chat strings.
    pub chat_string_capacity_bytes: usize,
    /// Capacity bytes for the `i8` texture-animation scratch vector.
    pub texture_buffer_capacity_bytes: usize,

    /// Capacity bytes of the `Vec<Pix8>` rune slots, including inline
    /// descriptors, and of initialized rune pixel and palette buffers.
    pub image_runes_slots_capacity_bytes: usize,
    pub image_runes_data_capacity_bytes: usize,
    pub image_runes_palette_capacity_bytes: usize,
    /// Pixel-data and palette capacities of the optional title icons.
    pub image_titlebox_data_capacity_bytes: Option<usize>,
    pub image_titlebox_palette_capacity_bytes: Option<usize>,
    pub image_titlebutton_data_capacity_bytes: Option<usize>,
    pub image_titlebutton_palette_capacity_bytes: Option<usize>,

    /// CPU output measurements; all three are `None` for non-`PixMap`
    /// outputs, without inspecting backend-specific GPU handle fields.
    pub cpu_output_pixel_capacity_bytes: Option<usize>,
    pub cpu_output_width: Option<i32>,
    pub cpu_output_height: Option<i32>,
}

struct MaskAndMapCapacities {
    compass_mask_line_offsets: usize,
    compass_mask_line_lengths: usize,
    minimap_mask_line_offsets: usize,
    minimap_mask_line_lengths: usize,
    tile_last_occupied_cycle: usize,
    active_map_function_x: usize,
    active_map_function_z: usize,
    active_map_function_sprite_slots: usize,
    active_map_function_sprite_pixels: usize,
}

struct TitleIconCapacities {
    image_runes_slots: usize,
    image_runes_data: usize,
    image_runes_palette: usize,
    image_titlebox_data: Option<usize>,
    image_titlebox_palette: Option<usize>,
    image_titlebutton_data: Option<usize>,
    image_titlebutton_palette: Option<usize>,
}

/// Read the common owner fields from both the comparator and candidate.
///
/// `backend_inline_bytes` is supplied by the feature-gated `Renderer`
/// attachment because its boxed backend field is private to that module.
pub(crate) fn census(
    renderer: &Renderer,
    output: &FrameOutput,
    backend_inline_bytes: usize,
) -> Census {
    let masks = mask_and_map_capacities(renderer);
    let titles = title_icon_capacities(renderer);
    let (cpu_output_pixel_capacity_bytes, cpu_output_width, cpu_output_height) =
        cpu_output_metrics(output);

    Census {
        diagnostic_inline_bytes: size_of::<Census>(),
        renderer_inline_bytes: size_of::<Renderer>(),
        backend_inline_bytes,
        scene_cycle: renderer.scene_cycle,
        gpu_backend: renderer.backend_kind() == BackendKind::Gpu,
        draw_area_pixel_capacity_bytes: pixmap_pixel_capacity_bytes(&renderer.draw_area),
        game_area_pixel_capacity_bytes: game_area_capacities(renderer),
        title_area_pixel_capacity_bytes: title_area_capacities(renderer),
        minimap_pixel_capacity_bytes: opt_pix32_data_bytes(&renderer.minimap),
        compass_mask_line_offsets_capacity_bytes: masks.compass_mask_line_offsets,
        compass_mask_line_lengths_capacity_bytes: masks.compass_mask_line_lengths,
        minimap_mask_line_offsets_capacity_bytes: masks.minimap_mask_line_offsets,
        minimap_mask_line_lengths_capacity_bytes: masks.minimap_mask_line_lengths,
        tile_last_occupied_cycle_capacity_bytes: masks.tile_last_occupied_cycle,
        active_map_function_x_capacity_bytes: masks.active_map_function_x,
        active_map_function_z_capacity_bytes: masks.active_map_function_z,
        active_map_function_sprite_slots_capacity_bytes: masks.active_map_function_sprite_slots,
        active_map_function_sprite_pixels_capacity_bytes: masks.active_map_function_sprite_pixels,
        chat_string_capacity_bytes: chat_string_bytes(&renderer.chats),
        texture_buffer_capacity_bytes: vec_bytes(&renderer.texture_buffer),
        image_runes_slots_capacity_bytes: titles.image_runes_slots,
        image_runes_data_capacity_bytes: titles.image_runes_data,
        image_runes_palette_capacity_bytes: titles.image_runes_palette,
        image_titlebox_data_capacity_bytes: titles.image_titlebox_data,
        image_titlebox_palette_capacity_bytes: titles.image_titlebox_palette,
        image_titlebutton_data_capacity_bytes: titles.image_titlebutton_data,
        image_titlebutton_palette_capacity_bytes: titles.image_titlebutton_palette,
        cpu_output_pixel_capacity_bytes,
        cpu_output_width,
        cpu_output_height,
    }
}

fn game_area_capacities(renderer: &Renderer) -> [Option<usize>; 7] {
    [
        opt_pixmap_bytes(&renderer.area_game),
        opt_pixmap_bytes(&renderer.area_map),
        opt_pixmap_bytes(&renderer.area_side),
        opt_pixmap_bytes(&renderer.area_chat),
        opt_pixmap_bytes(&renderer.area_backbase1),
        opt_pixmap_bytes(&renderer.area_backbase2),
        opt_pixmap_bytes(&renderer.area_backhmid1),
    ]
}

fn title_area_capacities(renderer: &Renderer) -> [Option<usize>; 9] {
    [
        opt_pixmap_bytes(&renderer.image_title0),
        opt_pixmap_bytes(&renderer.image_title1),
        opt_pixmap_bytes(&renderer.image_title2),
        opt_pixmap_bytes(&renderer.image_title3),
        opt_pixmap_bytes(&renderer.image_title4),
        opt_pixmap_bytes(&renderer.image_title5),
        opt_pixmap_bytes(&renderer.image_title6),
        opt_pixmap_bytes(&renderer.image_title7),
        opt_pixmap_bytes(&renderer.image_title8),
    ]
}

fn mask_and_map_capacities(renderer: &Renderer) -> MaskAndMapCapacities {
    MaskAndMapCapacities {
        compass_mask_line_offsets: vec_bytes(&renderer.compass_mask_line_offsets),
        compass_mask_line_lengths: vec_bytes(&renderer.compass_mask_line_lengths),
        minimap_mask_line_offsets: vec_bytes(&renderer.minimap_mask_line_offsets),
        minimap_mask_line_lengths: vec_bytes(&renderer.minimap_mask_line_lengths),
        tile_last_occupied_cycle: vec_bytes(&renderer.tile_last_occupied_cycle),
        active_map_function_x: vec_bytes(&renderer.active_map_function_x),
        active_map_function_z: vec_bytes(&renderer.active_map_function_z),
        active_map_function_sprite_slots: vec_bytes(&renderer.active_map_functions),
        active_map_function_sprite_pixels: active_map_function_pixel_bytes(
            &renderer.active_map_functions,
        ),
    }
}

fn title_icon_capacities(renderer: &Renderer) -> TitleIconCapacities {
    let (image_titlebox_data, image_titlebox_palette) = opt_pix8_bytes(&renderer.image_titlebox);
    let (image_titlebutton_data, image_titlebutton_palette) =
        opt_pix8_bytes(&renderer.image_titlebutton);
    let (image_runes_data, image_runes_palette) = pix8_slice_bytes(&renderer.image_runes);
    TitleIconCapacities {
        image_runes_slots: vec_bytes(&renderer.image_runes),
        image_runes_data,
        image_runes_palette,
        image_titlebox_data,
        image_titlebox_palette,
        image_titlebutton_data,
        image_titlebutton_palette,
    }
}

fn cpu_output_metrics(output: &FrameOutput) -> (Option<usize>, Option<i32>, Option<i32>) {
    match output {
        FrameOutput::PixMap(pixmap) => (
            Some(pixmap_pixel_capacity_bytes(pixmap)),
            Some(pixmap.width),
            Some(pixmap.height),
        ),
        _ => (None, None, None),
    }
}

fn capacity_bytes<T>(capacity: usize) -> usize {
    capacity * size_of::<T>()
}

fn vec_bytes<T>(values: &Vec<T>) -> usize {
    capacity_bytes::<T>(values.capacity())
}

fn pixmap_pixel_capacity_bytes(pixmap: &PixMap) -> usize {
    capacity_bytes::<i32>(pixmap.pixels.capacity())
}

fn opt_pixmap_bytes(pixmap: &Option<PixMap>) -> Option<usize> {
    pixmap.as_ref().map(pixmap_pixel_capacity_bytes)
}

fn opt_pix32_data_bytes(sprite: &Option<Pix32>) -> Option<usize> {
    sprite.as_ref().map(|pixmap| vec_bytes(&pixmap.data))
}

fn opt_pix8_bytes(sprite: &Option<Pix8>) -> (Option<usize>, Option<usize>) {
    match sprite {
        Some(sprite) => (Some(vec_bytes(&sprite.data)), Some(vec_bytes(&sprite.bpal))),
        None => (None, None),
    }
}

fn pix8_slice_bytes(sprites: &[Pix8]) -> (usize, usize) {
    let data = sprites.iter().map(|sprite| vec_bytes(&sprite.data)).sum();
    let palette = sprites.iter().map(|sprite| vec_bytes(&sprite.bpal)).sum();
    (data, palette)
}

fn active_map_function_pixel_bytes(sprites: &[Option<Pix32>]) -> usize {
    sprites
        .iter()
        .flatten()
        .map(|pixmap| vec_bytes(&pixmap.data))
        .sum()
}

fn chat_string_bytes(chats: &[String]) -> usize {
    chats.iter().map(String::capacity).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{Pix32, Pix8};

    #[test]
    fn census_reports_common_owner_capacities_and_cpu_output() {
        let mut renderer = Renderer::new_prefer(false, BackendKind::Cpu);
        renderer.area_game = Some(PixMap::new(3, 5));
        renderer.image_title4 = Some(PixMap::new(4, 6));
        renderer.minimap = Some(Pix32::new(7, 8));
        renderer.texture_buffer = Vec::with_capacity(11);
        renderer.image_runes = vec![Pix8::new(2, 3, vec![0; 4])];
        let output = FrameOutput::PixMap(PixMap::new(9, 10));

        let sample = renderer.memory_case_census(&output);

        assert_eq!(sample.diagnostic_inline_bytes, size_of::<Census>());
        assert_eq!(sample.renderer_inline_bytes, size_of::<Renderer>());
        assert_eq!(sample.scene_cycle, renderer.scene_cycle);
        assert!(!sample.gpu_backend);
        assert_eq!(
            sample.game_area_pixel_capacity_bytes[0],
            Some(capacity_bytes::<i32>(
                renderer.area_game.as_ref().unwrap().pixels.capacity()
            ))
        );
        assert_eq!(
            sample.title_area_pixel_capacity_bytes[4],
            Some(capacity_bytes::<i32>(
                renderer.image_title4.as_ref().unwrap().pixels.capacity()
            ))
        );
        assert_eq!(
            sample.minimap_pixel_capacity_bytes,
            Some(capacity_bytes::<i32>(
                renderer.minimap.as_ref().unwrap().data.capacity()
            ))
        );
        assert_eq!(
            sample.texture_buffer_capacity_bytes,
            capacity_bytes::<i8>(renderer.texture_buffer.capacity())
        );
        assert_eq!(sample.cpu_output_width, Some(9));
        assert_eq!(sample.cpu_output_height, Some(10));
        assert_eq!(
            sample.cpu_output_pixel_capacity_bytes,
            Some(capacity_bytes::<i32>(match &output {
                FrameOutput::PixMap(pixmap) => pixmap.pixels.capacity(),
                _ => unreachable!(),
            }))
        );
    }
}
