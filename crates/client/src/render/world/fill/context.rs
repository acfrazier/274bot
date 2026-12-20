use crate::config::Cache;
use crate::core::world::{tile_at, World};
use crate::dash3d::{EyeTrig, Square, WorldRenderArgs};
use crate::graphics::{Pix2D, Pix3DDraw};
use crate::render::budget::RenderLimit;

use super::super::diagnostics::dump_loc_shades;
use super::super::types::{GroundPick, ModelContext};
use super::super::RenderWorld;
#[cfg(test)]
use super::fill_trace;

pub(super) struct FillCtx<'a, 'b> {
    pub render: &'a mut RenderWorld,
    pub world: &'a mut World,
    pub pix: &'a mut Pix3DDraw,
    pub surface: &'a mut Pix2D<'b>,
    pub cache: &'a Cache,
    pub loop_cycle: i32,
    pub varps: &'a [i32],
    pub gx: i32,
    pub gz: i32,
    pub cx: i32,
    pub cy: i32,
    pub cz: i32,
    pub cycle_no: i32,
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub eye: EyeTrig,
    pub tile_drawn: bool,
}

#[derive(Clone, Copy)]
pub(super) struct TilePos {
    pub level: i32,
    pub x: i32,
    pub z: i32,
    pub original_level: i32,
}

#[derive(Clone, Copy)]
pub(super) struct WallData {
    pub angle1: i32,
    pub angle2: i32,
    pub typecode: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[derive(Clone, Copy)]
pub(super) struct DecorData {
    pub wshape: i32,
    pub angle: i32,
    pub typecode: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[derive(Clone, Copy)]
pub(super) enum WallSlot {
    First,
    Second,
    LinkedFirst,
}

#[derive(Clone, Copy)]
pub(super) enum WallTrace {
    None,
    Record,
    Shades,
}

#[derive(Clone, Copy)]
pub(super) enum ObjectPhase {
    Flat,
    Stacked,
}

impl<'a, 'b> FillCtx<'a, 'b> {
    pub fn new(
        render: &'a mut RenderWorld,
        world: &'a mut World,
        pix: &'a mut Pix3DDraw,
        surface: &'a mut Pix2D<'b>,
        models: ModelContext<'a>,
    ) -> Self {
        Self {
            gx: render.gx,
            gz: render.gz,
            cx: render.cx,
            cy: render.cy,
            cz: render.cz,
            cycle_no: render.cycle_no,
            min_x: render.min_x,
            max_x: render.max_x,
            min_z: render.min_z,
            max_z: render.max_z,
            eye: EyeTrig {
                sin_pitch: render.camera_sin_x,
                cos_pitch: render.camera_cos_x,
                sin_yaw: render.camera_sin_y,
                cos_yaw: render.camera_cos_y,
            },
            render,
            world,
            pix,
            surface,
            cache: models.cache,
            loop_cycle: models.loop_cycle,
            varps: models.varps,
            tile_drawn: false,
        }
    }

    pub fn tile(&self, level: i32, x: i32, z: i32) -> Option<&Square> {
        tile_at(&self.world.squares, level, x, z)
    }

    pub fn original_level(&self, pos: TilePos) -> i32 {
        pos.original_level
    }

    pub fn wall_data(&self, pos: TilePos) -> Option<WallData> {
        self.tile(pos.level, pos.x, pos.z)
            .and_then(|tile| tile.wall.as_deref())
            .map(|wall| WallData {
                angle1: wall.angle1,
                angle2: wall.angle2,
                typecode: wall.typecode,
                x: wall.x - self.cx,
                y: wall.y - self.cy,
                z: wall.z - self.cz,
            })
    }

    pub fn decor_data(&self, pos: TilePos) -> Option<DecorData> {
        self.tile(pos.level, pos.x, pos.z)
            .and_then(|tile| tile.decor.as_deref())
            .map(|decor| DecorData {
                wshape: decor.wshape,
                angle: decor.angle,
                typecode: decor.typecode,
                x: decor.x - self.cx,
                y: decor.y - self.cy,
                z: decor.z - self.cz,
            })
    }

    pub fn render_wall(
        &mut self,
        pos: TilePos,
        wall: WallData,
        slot: WallSlot,
        trace: WallTrace,
    ) -> Result<bool, RenderLimit> {
        let models = match slot {
            WallSlot::LinkedFirst => self.render.linked_wall_models_mut(
                self.world,
                self.cache,
                self.loop_cycle,
                pos.level,
                pos.x,
                pos.z,
            )?,
            _ => self.render.wall_models_mut(
                self.world,
                self.cache,
                self.loop_cycle,
                pos.level,
                pos.x,
                pos.z,
            )?,
        };
        let model = match slot {
            WallSlot::Second => models.1,
            _ => models.0,
        };
        let Some(model) = model.as_mut() else {
            return Ok(false);
        };
        if matches!(trace, WallTrace::Record | WallTrace::Shades) {
            #[cfg(test)]
            fill_trace::record(pos.x, pos.z, fill_trace::FillKind::Wall, wall.typecode);
        }
        if matches!(trace, WallTrace::Shades) {
            dump_loc_shades(
                pos.x,
                pos.z,
                wall.typecode,
                if matches!(slot, WallSlot::Second) {
                    "wall2"
                } else {
                    "wall"
                },
                model,
            );
        }
        model.try_world_render(
            self.cache,
            self.loop_cycle,
            self.varps,
            self.pix,
            self.surface,
            WorldRenderArgs {
                yaw: 0,
                eye: self.eye,
                relative: [wall.x, wall.y, wall.z],
                typecode: wall.typecode,
            },
        )?;
        Ok(true)
    }

    pub fn render_decor(
        &mut self,
        pos: TilePos,
        decor: DecorData,
        yaw: i32,
        relative: [i32; 3],
    ) -> Result<bool, RenderLimit> {
        let Some(model) = self
            .render
            .decor_model_mut(
                self.world,
                self.cache,
                self.loop_cycle,
                pos.level,
                pos.x,
                pos.z,
            )?
            .as_mut()
        else {
            return Ok(false);
        };
        dump_loc_shades(pos.x, pos.z, decor.typecode, "decor", model);
        model.try_world_render(
            self.cache,
            self.loop_cycle,
            self.varps,
            self.pix,
            self.surface,
            WorldRenderArgs {
                yaw,
                eye: self.eye,
                relative,
                typecode: decor.typecode,
            },
        )?;
        Ok(true)
    }

    pub fn render_sprite(
        &mut self,
        index: usize,
        yaw: i32,
        relative: [i32; 3],
        typecode: i32,
        trace_pos: Option<TilePos>,
    ) -> Result<bool, RenderLimit> {
        let Some(model) = self
            .render
            .sprite_model_mut(self.world, self.cache, self.loop_cycle, index)?
            .as_mut()
        else {
            return Ok(false);
        };
        #[cfg(test)]
        if let Some(pos) = trace_pos {
            fill_trace::record(pos.x, pos.z, fill_trace::FillKind::Sprite, typecode);
        }
        #[cfg(not(test))]
        let _ = trace_pos;
        model.try_world_render(
            self.cache,
            self.loop_cycle,
            self.varps,
            self.pix,
            self.surface,
            WorldRenderArgs {
                yaw,
                eye: self.eye,
                relative,
                typecode,
            },
        )?;
        Ok(true)
    }

    pub fn render_ground_decor(
        &mut self,
        pos: TilePos,
        typecode: i32,
        relative: [i32; 3],
    ) -> Result<(), RenderLimit> {
        let Some(model) = self
            .render
            .gd_model_mut(
                self.world,
                self.cache,
                self.loop_cycle,
                pos.level,
                pos.x,
                pos.z,
            )?
            .as_mut()
        else {
            return Ok(());
        };
        model.try_world_render(
            self.cache,
            self.loop_cycle,
            self.varps,
            self.pix,
            self.surface,
            WorldRenderArgs {
                yaw: 0,
                eye: self.eye,
                relative,
                typecode,
            },
        )
    }

    pub fn render_ground_object(
        &mut self,
        pos: TilePos,
        typecode: i32,
        relative: [i32; 3],
        phase: ObjectPhase,
    ) -> Result<(), RenderLimit> {
        let height = self.render.ground_object_height(
            self.world,
            self.cache,
            self.loop_cycle,
            pos.level,
            pos.x,
            pos.z,
        )?;
        let draw = match phase {
            ObjectPhase::Flat => height == 0,
            ObjectPhase::Stacked => height != 0,
        };
        if !draw {
            return Ok(());
        }
        let (bottom, middle, top) = self
            .render
            .obj_models_mut(self.world, pos.level, pos.x, pos.z)?;
        let relative = match phase {
            ObjectPhase::Flat => relative,
            ObjectPhase::Stacked => [relative[0], relative[1] - height, relative[2]],
        };
        for model in [bottom, middle, top].into_iter().flatten() {
            model.try_world_render(
                self.cache,
                self.loop_cycle,
                self.varps,
                self.pix,
                self.surface,
                WorldRenderArgs {
                    yaw: 0,
                    eye: self.eye,
                    relative,
                    typecode,
                },
            )?;
        }
        Ok(())
    }

    pub fn render_ground(&mut self, pos: TilePos, linked: bool) -> Result<bool, RenderLimit> {
        let World {
            squares,
            click,
            click_x,
            click_y,
            ground_x,
            ground_z,
            ..
        } = &mut *self.world;
        let ground = if linked {
            tile_at(squares, pos.level, pos.x, pos.z)
                .and_then(|tile| tile.linked_square.as_ref())
                .and_then(|square| square.ground.as_deref())
        } else {
            tile_at(squares, pos.level, pos.x, pos.z).and_then(|tile| tile.ground.as_deref())
        };
        let Some(ground) = ground else {
            return Ok(false);
        };
        let mut pick = GroundPick {
            click: *click,
            click_x: *click_x,
            click_y: *click_y,
            ground_x,
            ground_z,
        };
        self.render
            .render_ground(&mut pick, self.pix, self.surface, pos.x, pos.z, ground)?;
        Ok(true)
    }

    pub fn enqueue(&mut self, level: i32, x: i32, z: i32) -> Result<(), RenderLimit> {
        self.render.enqueue_fill(self.world, level, x, z)
    }
}
