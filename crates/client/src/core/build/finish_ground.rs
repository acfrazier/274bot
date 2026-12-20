use super::*;

pub(super) fn run(
    build: &mut ClientBuild,
    cache: &Cache,
    texture_averages: &[i32; 50],
    world: &mut World,
    groundh: &LevelHeightmaps,
    mapl: &[Vec<Vec<u8>>],
) {
    GroundPass::new(build, cache, texture_averages, world, groundh, mapl).run();
}

struct FloorTotals {
    huetot: [i32; BUILD_SIZE],
    sattot: [i32; BUILD_SIZE],
    ligtot: [i32; BUILD_SIZE],
    comtot: [i32; BUILD_SIZE],
    tot: [i32; BUILD_SIZE],
}

impl FloorTotals {
    fn new() -> Self {
        Self {
            huetot: [0; BUILD_SIZE],
            sattot: [0; BUILD_SIZE],
            ligtot: [0; BUILD_SIZE],
            comtot: [0; BUILD_SIZE],
            tot: [0; BUILD_SIZE],
        }
    }

    fn clear(&mut self) {
        self.huetot.fill(0);
        self.sattot.fill(0);
        self.ligtot.fill(0);
        self.comtot.fill(0);
        self.tot.fill(0);
    }
}

#[derive(Default)]
struct BlendTotals {
    hue: i32,
    sat: i32,
    lig: i32,
    com: i32,
    tot: i32,
}

#[derive(Clone, Copy)]
struct CornerLights {
    sw: i32,
    se: i32,
    ne: i32,
    nw: i32,
}

#[derive(Clone, Copy)]
struct GroundTile {
    level: i32,
    x: i32,
    z: i32,
    heights: CornerHeights,
    lights: CornerLights,
    t1_colour: i32,
    underlay: i32,
}

struct GroundPass<'a> {
    build: &'a mut ClientBuild,
    cache: &'a Cache,
    texture_averages: &'a [i32; 50],
    world: &'a mut World,
    groundh: &'a LevelHeightmaps,
    mapl: &'a [Vec<Vec<u8>>],
    lightmap: Vec<[i32; BUILD_SIZE_PLUS]>,
    totals: FloorTotals,
}

impl<'a> GroundPass<'a> {
    fn new(
        build: &'a mut ClientBuild,
        cache: &'a Cache,
        texture_averages: &'a [i32; 50],
        world: &'a mut World,
        groundh: &'a LevelHeightmaps,
        mapl: &'a [Vec<Vec<u8>>],
    ) -> Self {
        Self {
            build,
            cache,
            texture_averages,
            world,
            groundh,
            mapl,
            lightmap: vec![[0; BUILD_SIZE_PLUS]; BUILD_SIZE_PLUS],
            totals: FloorTotals::new(),
        }
    }

    fn run(&mut self) {
        self.jitter();
        for level in 0..BuildArea::LEVELS {
            self.prepare_level(level);
            self.totals.clear();
            self.ground_level(level);
            self.set_layers(level);
        }
    }

    fn jitter(&mut self) {
        self.build.hue_off += ((random_float() * 5.0) as i32) - 2;
        self.build.hue_off = self.build.hue_off.clamp(-8, 8);
        self.build.lig_off += ((random_float() * 5.0) as i32) - 2;
        self.build.lig_off = self.build.lig_off.clamp(-16, 16);
    }

    fn prepare_level(&mut self, level: i32) {
        const LIGHT_AMBIENT: i32 = 96;
        const LIGHT_ATTENUATION: i32 = 768;
        const LIGHT_X: i32 = -50;
        const LIGHT_Y: i32 = -10;
        const LIGHT_Z: i32 = -50;
        let light_mag =
            (f64::sqrt((LIGHT_X * LIGHT_X + LIGHT_Y * LIGHT_Y + LIGHT_Z * LIGHT_Z) as f64)) as i32;
        let light_magnitude = (LIGHT_ATTENUATION * light_mag) >> 8;
        for row in &mut self.lightmap {
            row.fill(0);
        }
        for z in 1..BuildArea::SIZE - 1 {
            for x in 1..BuildArea::SIZE - 1 {
                let dx = self.groundh[level as usize][(x + 1) as usize][z as usize]
                    - self.groundh[level as usize][(x - 1) as usize][z as usize];
                let dz = self.groundh[level as usize][x as usize][(z + 1) as usize]
                    - self.groundh[level as usize][x as usize][(z - 1) as usize];
                let len = (f64::sqrt((dx * dx + 65536 + dz * dz) as f64)) as i32;
                let normal_x = (dx << 8) / len;
                let normal_y = 65536 / len;
                let normal_z = (dz << 8) / len;
                let light = LIGHT_AMBIENT
                    + ((LIGHT_X * normal_x + LIGHT_Y * normal_y + LIGHT_Z * normal_z)
                        / light_magnitude);
                let shade = (self.build.shadow[level as usize][(x - 1) as usize][z as usize] >> 2)
                    as i32
                    + (self.build.shadow[level as usize][(x + 1) as usize][z as usize] >> 3) as i32
                    + (self.build.shadow[level as usize][x as usize][(z - 1) as usize] >> 2) as i32
                    + (self.build.shadow[level as usize][x as usize][(z + 1) as usize] >> 3) as i32
                    + (self.build.shadow[level as usize][x as usize][z as usize] >> 1) as i32;
                self.lightmap[x as usize][z as usize] = light - shade;
            }
        }
    }

    fn ground_level(&mut self, level: i32) {
        for x0 in -5..BuildArea::SIZE + 5 {
            self.accumulate_column(level, x0);
            if (1..BuildArea::SIZE - 1).contains(&x0) {
                self.blend_column(level, x0);
            }
        }
    }

    fn accumulate_column(&mut self, level: i32, x0: i32) {
        let cache = self.cache;
        for z0 in 0..BuildArea::SIZE {
            let x1 = x0 + 5;
            if (0..BuildArea::SIZE).contains(&x1) {
                let t1 = self.build.floort1[level as usize][x1 as usize][z0 as usize] as i32;
                if t1 > 0 {
                    let flo = cache.flo((t1 - 1) as usize);
                    self.totals.huetot[z0 as usize] += flo.underlay_hue;
                    self.totals.sattot[z0 as usize] += flo.saturation;
                    self.totals.ligtot[z0 as usize] += flo.lightness;
                    self.totals.comtot[z0 as usize] += flo.chroma;
                    self.totals.tot[z0 as usize] += 1;
                }
            }
            let x2 = x0 - 5;
            if (0..BuildArea::SIZE).contains(&x2) {
                let t1 = self.build.floort1[level as usize][x2 as usize][z0 as usize] as i32;
                if t1 > 0 {
                    let flo = cache.flo((t1 - 1) as usize);
                    self.totals.huetot[z0 as usize] -= flo.underlay_hue;
                    self.totals.sattot[z0 as usize] -= flo.saturation;
                    self.totals.ligtot[z0 as usize] -= flo.lightness;
                    self.totals.comtot[z0 as usize] -= flo.chroma;
                    self.totals.tot[z0 as usize] -= 1;
                }
            }
        }
    }

    fn blend_column(&mut self, level: i32, x0: i32) {
        let mut blend = BlendTotals::default();
        for z0 in -5..BuildArea::SIZE + 5 {
            self.update_blend(z0, &mut blend);
            if ClientBuild::ground_tile_visible(
                self.mapl,
                level,
                x0,
                z0,
                self.build.low_mem,
                self.build.minusedlevel,
            ) {
                self.ground_tile(level, x0, z0, &blend);
            }
        }
    }

    fn update_blend(&self, z0: i32, blend: &mut BlendTotals) {
        let dz1 = z0 + 5;
        if (0..BuildArea::SIZE).contains(&dz1) {
            blend.hue += self.totals.huetot[dz1 as usize];
            blend.sat += self.totals.sattot[dz1 as usize];
            blend.lig += self.totals.ligtot[dz1 as usize];
            blend.com += self.totals.comtot[dz1 as usize];
            blend.tot += self.totals.tot[dz1 as usize];
        }
        let dz2 = z0 - 5;
        if (0..BuildArea::SIZE).contains(&dz2) {
            blend.hue -= self.totals.huetot[dz2 as usize];
            blend.sat -= self.totals.sattot[dz2 as usize];
            blend.lig -= self.totals.ligtot[dz2 as usize];
            blend.com -= self.totals.comtot[dz2 as usize];
            blend.tot -= self.totals.tot[dz2 as usize];
        }
    }

    fn ground_tile(&mut self, level: i32, x0: i32, z0: i32, blend: &BlendTotals) {
        let t1 = self.build.floort1[level as usize][x0 as usize][z0 as usize] as i32;
        let t2 = self.build.floort2[level as usize][x0 as usize][z0 as usize] as i32;
        if t1 <= 0 && t2 <= 0 {
            return;
        }
        let heights = CornerHeights {
            sw: self.groundh[level as usize][x0 as usize][z0 as usize],
            se: self.groundh[level as usize][(x0 + 1) as usize][z0 as usize],
            ne: self.groundh[level as usize][(x0 + 1) as usize][(z0 + 1) as usize],
            nw: self.groundh[level as usize][x0 as usize][(z0 + 1) as usize],
        };
        let lights = CornerLights {
            sw: self.lightmap[x0 as usize][z0 as usize],
            se: self.lightmap[(x0 + 1) as usize][z0 as usize],
            ne: self.lightmap[(x0 + 1) as usize][(z0 + 1) as usize],
            nw: self.lightmap[x0 as usize][(z0 + 1) as usize],
        };
        let (t1_colour, t1_rand_colour) = self.t1_colours(t1, blend);
        if level > 0 {
            self.mark_ground_occlusion(level, x0, z0, t1, t2, heights);
        }
        let underlay = self.underlay(t1_colour, t1_rand_colour);
        let tile = GroundTile {
            level,
            x: x0,
            z: z0,
            heights,
            lights,
            t1_colour,
            underlay,
        };
        self.set_ground(tile, t2);
    }

    fn t1_colours(&self, t1: i32, blend: &BlendTotals) -> (i32, i32) {
        if t1 <= 0 {
            return (-1, -1);
        }
        let hue = (blend.hue * 256) / blend.com;
        let sat = blend.sat / blend.tot;
        let lig = blend.lig / blend.tot;
        let colour = ClientBuild::get_table(hue, sat, lig);
        let random_hue = (hue + self.build.hue_off) & 0xff;
        let random_lig = (lig + self.build.lig_off).clamp(0, 255);
        let random_colour = ClientBuild::get_table(random_hue, sat, random_lig);
        (colour, random_colour)
    }

    fn mark_ground_occlusion(
        &mut self,
        level: i32,
        x0: i32,
        z0: i32,
        t1: i32,
        t2: i32,
        heights: CornerHeights,
    ) {
        let mut occludes = t1 != 0
            || self.build.floors[level as usize][x0 as usize][z0 as usize]
                == TerrainOverlayShape::PLAIN as u8;
        if t2 > 0 && !self.cache.flo((t2 - 1) as usize).occlude {
            occludes = false;
        }
        if occludes
            && heights.sw == heights.se
            && heights.sw == heights.ne
            && heights.sw == heights.nw
        {
            self.build.mapo[level as usize][x0 as usize][z0 as usize] |= 0x924;
        }
    }

    fn underlay(&self, t1_colour: i32, t1_rand_colour: i32) -> i32 {
        if t1_colour == -1 {
            return 0;
        }
        Pix3D::colour_table()[ClientBuild::get_ucol(t1_rand_colour, 96) as usize]
    }

    fn set_ground(&mut self, tile: GroundTile, t2: i32) {
        if t2 == 0 {
            self.set_plain_ground(tile);
        } else {
            self.set_overlay_ground(tile, t2);
        }
    }

    fn set_plain_ground(&mut self, tile: GroundTile) {
        self.world.set_ground(
            tile.level,
            tile.x,
            tile.z,
            GroundStamp {
                shape: TerrainOverlayShape::PLAIN,
                rotation: LocAngle::WEST,
                texture: -1,
                height_sw: tile.heights.sw,
                height_se: tile.heights.se,
                height_ne: tile.heights.ne,
                height_nw: tile.heights.nw,
                colour_sw: ClientBuild::get_ucol(tile.t1_colour, tile.lights.sw),
                colour_se: ClientBuild::get_ucol(tile.t1_colour, tile.lights.se),
                colour_ne: ClientBuild::get_ucol(tile.t1_colour, tile.lights.ne),
                colour_nw: ClientBuild::get_ucol(tile.t1_colour, tile.lights.nw),
                colour2_sw: Colour::BLACK,
                colour2_se: Colour::BLACK,
                colour2_ne: Colour::BLACK,
                colour2_nw: Colour::BLACK,
                overlay: tile.underlay,
                underlay: Colour::BLACK,
            },
        );
    }

    fn set_overlay_ground(&mut self, tile: GroundTile, t2: i32) {
        let shape =
            self.build.floors[tile.level as usize][tile.x as usize][tile.z as usize] as i32 + 1;
        let rotation =
            self.build.floorr[tile.level as usize][tile.x as usize][tile.z as usize] as i32;
        let flo = self.cache.flo((t2 - 1) as usize);
        let mut texture = flo.texture;
        let t2_colour;
        let overlay;
        if texture >= 0 {
            overlay = self
                .texture_averages
                .get(texture as usize)
                .copied()
                .unwrap_or(0);
            t2_colour = -1;
        } else if flo.colour == Colour::MAGENTA {
            overlay = 0;
            t2_colour = -2;
            texture = -1;
        } else {
            t2_colour = ClientBuild::get_table(flo.hue, flo.saturation, flo.lightness);
            overlay = Pix3D::colour_table()[ClientBuild::get_ocol(flo.overlay_hsl, 96) as usize];
        }
        self.world.set_ground(
            tile.level,
            tile.x,
            tile.z,
            GroundStamp {
                shape,
                rotation,
                texture,
                height_sw: tile.heights.sw,
                height_se: tile.heights.se,
                height_ne: tile.heights.ne,
                height_nw: tile.heights.nw,
                colour_sw: ClientBuild::get_ucol(tile.t1_colour, tile.lights.sw),
                colour_se: ClientBuild::get_ucol(tile.t1_colour, tile.lights.se),
                colour_ne: ClientBuild::get_ucol(tile.t1_colour, tile.lights.ne),
                colour_nw: ClientBuild::get_ucol(tile.t1_colour, tile.lights.nw),
                colour2_sw: ClientBuild::get_ocol(t2_colour, tile.lights.sw),
                colour2_se: ClientBuild::get_ocol(t2_colour, tile.lights.se),
                colour2_ne: ClientBuild::get_ocol(t2_colour, tile.lights.ne),
                colour2_nw: ClientBuild::get_ocol(t2_colour, tile.lights.nw),
                overlay: tile.underlay,
                underlay: overlay,
            },
        );
    }

    fn set_layers(&mut self, level: i32) {
        for stz in 1..BuildArea::SIZE - 1 {
            for stx in 1..BuildArea::SIZE - 1 {
                self.world.set_layer(
                    level,
                    stx,
                    stz,
                    ClientBuild::get_vis_below_level(self.mapl, level, stx, stz),
                );
            }
        }
    }
}
