use crate::render::budget::RenderLimit;

use super::context::FillCtx;

#[derive(Clone, Copy)]
enum ColumnSide {
    Right,
    Left,
}

impl FillCtx<'_, '_> {
    pub fn run_fill_passes(&mut self) -> Result<bool, RenderLimit> {
        for check_adjacent in [true, false] {
            for level in self.world.min_level..self.world.max_tile_level {
                for dx in -25..=0 {
                    if self.run_fill_ring((level, dx, check_adjacent))? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn run_fill_ring(&mut self, ring: (i32, i32, bool)) -> Result<bool, RenderLimit> {
        let (level, dx, check_adjacent) = ring;
        let right_tile_x = self.gx + dx;
        let left_tile_x = self.gx - dx;
        if right_tile_x < self.min_x && left_tile_x >= self.max_x {
            return Ok(false);
        }
        for dz in -25..=0 {
            let forward_tile_z = self.gz + dz;
            let backward_tile_z = self.gz - dz;
            self.fill_column(
                (right_tile_x, level, forward_tile_z, backward_tile_z),
                check_adjacent,
                ColumnSide::Right,
            )?;
            self.fill_column(
                (left_tile_x, level, forward_tile_z, backward_tile_z),
                check_adjacent,
                ColumnSide::Left,
            )?;
            if self.render.fill_left == 0 {
                self.world.click = false;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn fill_column(
        &mut self,
        positions: (i32, i32, i32, i32),
        check_adjacent: bool,
        side: ColumnSide,
    ) -> Result<(), RenderLimit> {
        let (x, level, forward_z, backward_z) = positions;
        let in_bounds = match side {
            ColumnSide::Right => x >= self.min_x,
            ColumnSide::Left => x < self.max_x,
        };
        if !in_bounds {
            return Ok(());
        }
        if forward_z >= self.min_z {
            self.fill_tile_if_visible((level, x, forward_z), check_adjacent)?;
        }
        if backward_z < self.max_z {
            self.fill_tile_if_visible((level, x, backward_z), check_adjacent)?;
        }
        Ok(())
    }

    fn fill_tile_if_visible(
        &mut self,
        pos: (i32, i32, i32),
        check_adjacent: bool,
    ) -> Result<(), RenderLimit> {
        let (level, x, z) = pos;
        if self.tile(level, x, z).is_some_and(|tile| tile.draw_front) {
            super::traversal::fill(self, pos, check_adjacent)?;
        }
        Ok(())
    }
}
