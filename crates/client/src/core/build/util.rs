use super::*;

impl ClientBuild {
    /// `fadeAdjacent(startZ, startX, endZ, endX)` from client-ts
    /// (ClientBuild.ts 543-565): smooth the level-0 seam around a map
    /// square with no ground data — the border tiles inherit their
    /// neighbour's height and the square's shadow is pinned at 127.
    pub fn fade_adjacent(
        &mut self,
        groundh: &mut LevelHeightmaps,
        start_z: i32,
        start_x: i32,
        end_z: i32,
        end_x: i32,
    ) {
        for z in start_z..=start_z + end_z {
            for x in start_x..=start_x + end_x {
                if (0..BuildArea::SIZE).contains(&x) && (0..BuildArea::SIZE).contains(&z) {
                    self.shadow[0][x as usize][z as usize] = 127;

                    if start_x == x && x > 0 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][(x - 1) as usize][z as usize];
                    }

                    if start_x + end_x == x && x < BuildArea::SIZE - 1 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][(x + 1) as usize][z as usize];
                    }

                    if start_z == z && z > 0 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][x as usize][(z - 1) as usize];
                    }

                    if start_z + end_z == z && z < BuildArea::SIZE - 1 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][x as usize][(z + 1) as usize];
                    }
                }
            }
        }
    }

    /// `getTable(hue, saturation, lightness)` from client-ts
    /// (ClientBuild.ts 1145-1158): the HSL-packed colour-table index.
    pub(super) fn get_table(hue: i32, mut saturation: i32, lightness: i32) -> i32 {
        if lightness > 179 {
            saturation /= 2;
        }
        if lightness > 192 {
            saturation /= 2;
        }
        if lightness > 217 {
            saturation /= 2;
        }
        if lightness > 243 {
            saturation /= 2;
        }
        ((hue / 4) << 10) + ((saturation / 32) << 7) + (lightness / 2)
    }

    /// `getUCol(hsl, lightness)` from client-ts (ClientBuild.ts 1397-1408):
    /// replace the low 7 lightness bits of an HSL colour, with the -1
    /// "no colour" sentinel and the 2..126 clamp.
    pub(super) fn get_ucol(hsl: i32, mut lightness: i32) -> i32 {
        if hsl == -1 {
            return 12345678;
        }

        lightness = (lightness * (hsl & 0x7f)) / 128;
        lightness = lightness.clamp(2, 126);

        (hsl & 0xff80) + lightness
    }

    /// `getOCol(hsl, scalar)` from client-ts (ClientBuild.ts 1412-1431):
    /// the overlay-colour variant of `getUCol`, with the -2 magenta
    /// sentinel and the -1 "scalar as grey" case.
    pub(super) fn get_ocol(hsl: i32, mut scalar: i32) -> i32 {
        if hsl == -2 {
            return 12345678;
        }

        if hsl == -1 {
            scalar = scalar.clamp(0, 127);
            return 127 - scalar;
        }

        scalar = (scalar * (hsl & 0x7f)) / 128;
        scalar = scalar.clamp(2, 126);

        (hsl & 0xff80) + scalar
    }

    /// `getVisBelowLevel(level, stx, stz)` from client-ts (ClientBuild.ts
    /// 1137-1142): which level's collision a loc belongs to.
    pub(super) fn get_vis_below_level(
        mapl: &[Vec<Vec<u8>>],
        level: i32,
        stx: i32,
        stz: i32,
    ) -> i32 {
        if mapl[level as usize][stx as usize][stz as usize] as i32 & MapFlag::VIS_BELOW == 0 {
            return if level <= 0
                || mapl[1][stx as usize][stz as usize] as i32 & MapFlag::LINK_BELOW == 0
            {
                level
            } else {
                level - 1
            };
        }

        0
    }
}
