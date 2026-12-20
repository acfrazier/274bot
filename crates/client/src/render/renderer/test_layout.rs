use crate::client::client::{APPLET_H, APPLET_W};
use crate::client::title_flames::TitleFlames;
use crate::dash3d::BuildArea;
use crate::graphics::{Pix32, Pix3DDraw, Pix8, PixMap};
use crate::io::{JagFile, Packet};
use crate::render::backend::CpuBackend;
use crate::render::budget::vec_capacity_bytes;
use crate::render::media::Media;

use super::Renderer;

const GAME_SURFACE_DIMS: [(i32, i32); 7] = [
    (512, 334),
    (172, 156),
    (190, 261),
    (479, 96),
    (496, 50),
    (269, 37),
    (249, 45),
];

const TITLE_SURFACE_DIMS: [(i32, i32); 9] = [
    (128, 265),
    (128, 265),
    (509, 171),
    (360, 132),
    (360, 200),
    (202, 238),
    (203, 238),
    (74, 94),
    (75, 94),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestRendererLayout {
    pub scalar_state_bytes: usize,
    pub cpu_surface_bytes: usize,
    pub game_surface_bytes: usize,
    pub title_surface_bytes: usize,
    pub pix3d_game_bytes: usize,
    pub texture_buffer_bytes: usize,
    pub tile_occupancy_bytes: usize,
    pub minimap_bytes: usize,
    pub minimap_mask_bytes: usize,
    pub active_map_function_slots: usize,
    pub active_map_function_bytes: usize,
    pub active_map_function_payload_bytes: usize,
    pub image_runes_bytes: usize,
    pub title_icon_bytes: usize,
    pub title_flames_bytes: usize,
    pub chat_slots: usize,
    pub chat_text_capacity_bytes: usize,
    pub max_chat_message_bytes: usize,
}

fn pixmap_bytes(width: i32, height: i32) -> Option<usize> {
    let map = PixMap::new(width, height);
    map.pixels
        .capacity()
        .checked_mul(std::mem::size_of::<i32>())
}

fn pix8_bytes(sprite: &Pix8) -> Option<usize> {
    sprite.data.capacity().checked_add(
        sprite
            .bpal
            .capacity()
            .checked_mul(std::mem::size_of::<i32>())?,
    )
}

fn surface_bytes(dimensions: &[(i32, i32)]) -> Option<usize> {
    dimensions
        .iter()
        .map(|&(width, height)| pixmap_bytes(width, height))
        .try_fold(0usize, |total, bytes| total.checked_add(bytes?))
}

fn measure_surfaces() -> Option<(usize, usize, usize)> {
    let applet_bytes = pixmap_bytes(APPLET_W, APPLET_H)?;
    let game_surface_bytes = surface_bytes(&GAME_SURFACE_DIMS)?;
    let title_surface_bytes = surface_bytes(&TITLE_SURFACE_DIMS)?;
    let cpu_surface_bytes =
        applet_bytes.checked_add(game_surface_bytes.max(title_surface_bytes))?;
    Some((cpu_surface_bytes, game_surface_bytes, title_surface_bytes))
}

fn measure_pix3d_game_bytes(textures: Option<&JagFile>) -> usize {
    let mut pix3d = Pix3DDraw::default();
    if let Some(textures) = textures {
        pix3d.unpack_textures(textures);
    }
    pix3d.set_clipping(512, 334);
    pix3d.init_pool(20);
    pix3d.init_texture_palettes(0.8);
    pix3d.retained_storage_bytes()
}

fn measure_minimap_mask_bytes() -> Option<usize> {
    [
        vec_capacity_bytes(&vec![0i32; 33]),
        vec_capacity_bytes(&vec![0i32; 33]),
        vec_capacity_bytes(&vec![0i32; 151]),
        vec_capacity_bytes(&vec![0i32; 151]),
    ]
    .into_iter()
    .try_fold(0usize, usize::checked_add)
}

fn measure_active_map_functions(media: &Media, slots: usize) -> Option<(usize, usize)> {
    let bytes = slots
        .checked_mul(std::mem::size_of::<Option<Pix32>>())?
        .checked_add(
            slots
                .checked_mul(std::mem::size_of::<i32>())?
                .checked_mul(2)?,
        )?;
    let max_sprite = media
        .mapfunction
        .iter()
        .flatten()
        .map(|sprite| vec_capacity_bytes(&sprite.data))
        .max()
        .unwrap_or(0);
    let payload_bytes = slots.checked_mul(max_sprite)?;
    Some((bytes, payload_bytes))
}

fn measure_title_media(media: &Media) -> Option<(usize, usize, usize)> {
    let image_runes_bytes = vec_capacity_bytes(&media.runes).checked_add(
        media
            .runes
            .iter()
            .map(pix8_bytes)
            .try_fold(0usize, |total, bytes| total.checked_add(bytes?))?,
    )?;
    let title_icon_bytes = [&media.titlebox, &media.titlebutton]
        .into_iter()
        .flatten()
        .map(pix8_bytes)
        .try_fold(0usize, |total, bytes| total.checked_add(bytes?))?;
    let title_left = PixMap::new(128, 265);
    let title_right = PixMap::new(128, 265);
    let mut title_flames = TitleFlames::new(media.runes.clone());
    title_flames.setup_fire(&title_left, &title_right);
    Some((
        image_runes_bytes,
        title_icon_bytes,
        title_flames.retained_storage_bytes(),
    ))
}

fn measure_chat_bytes() -> Option<(usize, usize)> {
    let max_chat_message_bytes = Packet::render_test_capacities().into_iter().max()?;
    let mut chat = String::new();
    chat.try_reserve_exact(max_chat_message_bytes).ok()?;
    let chat_text_capacity_bytes = 50usize.checked_mul(chat.capacity())?;
    Some((chat_text_capacity_bytes, max_chat_message_bytes))
}

pub fn render_test_content_layout(
    media: &Media,
    textures: Option<&JagFile>,
) -> Option<RenderTestRendererLayout> {
    let (cpu_surface_bytes, game_surface_bytes, title_surface_bytes) = measure_surfaces()?;
    let minimap_mask_bytes = measure_minimap_mask_bytes()?;
    let active_map_function_slots = 1000usize;
    let (active_map_function_bytes, active_map_function_payload_bytes) =
        measure_active_map_functions(media, active_map_function_slots)?;
    let (image_runes_bytes, title_icon_bytes, title_flames_bytes) = measure_title_media(media)?;
    let (chat_text_capacity_bytes, max_chat_message_bytes) = measure_chat_bytes()?;

    Some(RenderTestRendererLayout {
        scalar_state_bytes: std::mem::size_of::<Renderer>() + std::mem::size_of::<CpuBackend>(),
        cpu_surface_bytes,
        game_surface_bytes,
        title_surface_bytes,
        pix3d_game_bytes: measure_pix3d_game_bytes(textures),
        texture_buffer_bytes: vec_capacity_bytes(&vec![0i8; 128 * 128]),
        tile_occupancy_bytes: vec_capacity_bytes(&vec![
            0i32;
            (BuildArea::SIZE * BuildArea::SIZE) as usize
        ]),
        minimap_bytes: vec_capacity_bytes(&Pix32::new(512, 512).data),
        minimap_mask_bytes,
        active_map_function_slots,
        active_map_function_bytes,
        active_map_function_payload_bytes,
        image_runes_bytes,
        title_icon_bytes,
        title_flames_bytes,
        chat_slots: 50,
        chat_text_capacity_bytes,
        max_chat_message_bytes,
    })
}
