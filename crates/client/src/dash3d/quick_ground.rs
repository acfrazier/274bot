// Port of `~/experiments/Server/webclient/src/dash3d/QuickGround.ts`.
// `Copy` is for the render pass: `World::fill` passes the tile's quick
// ground by value to `render_quick_ground` (the TS passes the object).
#[derive(Clone, Copy)]
pub struct QuickGround {
    pub colour_sw: i32,
    pub colour_se: i32,
    pub colour_ne: i32,
    pub colour_nw: i32,
    pub texture: i32,
    pub minimap_rgb: i32,
    pub flat: bool,
}

#[derive(Clone, Copy)]
pub struct QuickGroundColours {
    pub sw: i32,
    pub se: i32,
    pub ne: i32,
    pub nw: i32,
}

impl QuickGround {
    pub fn new(colours: QuickGroundColours, texture: i32, minimap_rgb: i32, flat: bool) -> Self {
        QuickGround {
            colour_sw: colours.sw,
            colour_se: colours.se,
            colour_ne: colours.ne,
            colour_nw: colours.nw,
            texture,
            minimap_rgb,
            flat,
        }
    }
}
