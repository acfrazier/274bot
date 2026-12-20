use std::sync::{LazyLock, Mutex, MutexGuard};

use crate::config::Cache;
use crate::dash3d::client_player::{recol1d, recol2d, ClientPlayer};
use crate::dash3d::model::RenderModel;
use crate::dash3d::{AnimCopyFlags, AnimFrame, Model};
use crate::datastruct::LruCache;
use crate::render::budget::{ByteBudget, RenderLimit};

fn model_cache() -> MutexGuard<'static, LruCache<RenderModel>> {
    static CACHE: LazyLock<Mutex<LruCache<RenderModel>>> =
        LazyLock::new(|| Mutex::new(LruCache::new(200)));
    CACHE.lock().expect("player model cache lock poisoned")
}

fn sequence_frame(cache: &Cache, sequence: i32, frame: i32) -> i32 {
    cache
        .seq(sequence as usize)
        .frames
        .as_ref()
        .map(|frames| frames[frame as usize])
        .unwrap_or(-1)
}

fn transform_ids(player: &ClientPlayer, cache: &Cache) -> (i32, i32) {
    if player.primary_anim >= 0 && player.primary_anim_delay == 0 {
        let primary = sequence_frame(cache, player.primary_anim, player.primary_anim_frame);
        let secondary = if player.secondary_anim >= 0 && player.secondary_anim != player.readyanim {
            sequence_frame(cache, player.secondary_anim, player.secondary_anim_frame)
        } else {
            -1
        };
        (primary, secondary)
    } else {
        let primary = if player.secondary_anim >= 0 {
            sequence_frame(cache, player.secondary_anim, player.secondary_anim_frame)
        } else {
            -1
        };
        (primary, -1)
    }
}

fn transmog_transform(player: &ClientPlayer, cache: &Cache) -> i32 {
    if player.primary_anim >= 0 && player.primary_anim_delay == 0 {
        sequence_frame(cache, player.primary_anim, player.primary_anim_frame)
    } else if player.secondary_anim >= 0 {
        sequence_frame(cache, player.secondary_anim, player.secondary_anim_frame)
    } else {
        -1
    }
}

fn appearance_value(player: &ClientPlayer, slot: usize, hands: (i32, i32)) -> i32 {
    let (left, right) = hands;
    if right >= 0 && slot == 3 {
        right
    } else if left >= 0 && slot == 5 {
        left
    } else {
        player.appearance[slot] as i32
    }
}

fn appearance_hands(player: &ClientPlayer, cache: &Cache, hash: &mut i64) -> (i32, i32) {
    let mut hands = (-1, -1);
    if player.primary_anim >= 0 && player.primary_anim_delay == 0 {
        let sequence = cache.seq(player.primary_anim as usize);
        if sequence.replaceheldleft >= 0 {
            hands.0 = sequence.replaceheldleft;
            *hash = hash.wrapping_add((hands.0 as i64 - player.appearance[5] as i64) << 40);
        }
        if sequence.replaceheldright >= 0 {
            hands.1 = sequence.replaceheldright;
            *hash = hash.wrapping_add((hands.1 as i64 - player.appearance[3] as i64) << 48);
        }
    }
    hands
}

fn model_parts_missing(player: &ClientPlayer, cache: &Cache, hands: (i32, i32)) -> bool {
    let mut missing = false;
    for slot in 0..12 {
        let value = appearance_value(player, slot, hands);
        if (0x100..0x200).contains(&value) && !cache.idk((value - 0x100) as usize).check_model() {
            missing = true;
        }
        if value >= 0x200
            && !cache
                .obj((value - 0x200) as usize)
                .check_wear_model(player.gender)
        {
            missing = true;
        }
    }
    missing
}

fn recolour_with(player: &ClientPlayer, mut recolour: impl FnMut(i32, i32)) {
    for part in 0..5 {
        if player.colour[part] == 0 {
            continue;
        }
        recolour(
            recol1d()[part][0],
            recol1d()[part][player.colour[part] as usize],
        );
        if part == 1 {
            recolour(recol2d()[0], recol2d()[player.colour[part] as usize]);
        }
    }
}

fn recolour(model: &mut Model, player: &ClientPlayer) {
    recolour_with(player, |source, destination| {
        model.recolour(source, destination);
    });
}

fn recolour_render(model: &mut RenderModel, player: &ClientPlayer) {
    recolour_with(player, |source, destination| {
        model.recolour(source, destination);
    });
}

fn combined_appearance(player: &ClientPlayer, cache: &Cache, hands: (i32, i32)) -> Model {
    let mut models: Vec<Option<Model>> = Vec::new();
    let mut model_count = 0;
    for part in 0..12 {
        let value = appearance_value(player, part, hands);
        if (256..512).contains(&value) {
            if let Some(model) = cache.idk((value - 256) as usize).get_model_no_check() {
                models.push(Some(model));
                model_count += 1;
            }
        }
        if value >= 512 {
            if let Some(model) = cache
                .obj((value - 512) as usize)
                .get_wear_model_no_check(player.gender)
            {
                models.push(Some(model));
                model_count += 1;
            }
        }
    }
    let mut combined = Model::combine_for_anim(&models, model_count);
    recolour(&mut combined, player);
    combined.prepare_anim();
    combined.calculate_normals(64, 850, -30, -50, -30, true);
    combined
}

fn combined_appearance_render(
    player: &ClientPlayer,
    cache: &Cache,
    hands: (i32, i32),
    budget: &ByteBudget,
) -> Result<RenderModel, RenderLimit> {
    let mut models: [Option<RenderModel>; 12] = std::array::from_fn(|_| None);
    let mut model_count = 0;
    for part in 0..12 {
        let value = appearance_value(player, part, hands);
        if (256..512).contains(&value) {
            if let Some(model) = cache
                .idk((value - 256) as usize)
                .try_get_model_no_check_for_render(budget)?
            {
                models[model_count] = Some(model);
                model_count += 1;
            }
        }
        if value >= 512 {
            if let Some(model) = cache
                .obj((value - 512) as usize)
                .try_get_wear_model_no_check_for_render(player.gender, budget)?
            {
                models[model_count] = Some(model);
                model_count += 1;
            }
        }
    }
    let mut combined = Model::try_combine_for_anim(&models[..model_count], model_count, budget)?;
    recolour_render(&mut combined, player);
    combined.try_prepare_anim_for_render(budget)?;
    combined.try_calculate_normals_for_render(64, 850, [-30, -50, -30], true, budget)?;
    Ok(combined)
}

fn base_model(
    player: &mut ClientPlayer,
    cache: &Cache,
    hash: i64,
    hands: (i32, i32),
) -> Option<Model> {
    let mut model = model_cache().find(hash).map(|model| model.as_ref().clone());
    if model.is_none() && model_parts_missing(player, cache, hands) {
        if player.model_cache_key == -1 {
            return None;
        }
        model = model_cache()
            .find(player.model_cache_key)
            .map(|model| model.as_ref().clone());
        model.as_ref()?;
    }
    if model.is_none() {
        let combined = combined_appearance(player, cache, hands);
        model_cache().put(combined.clone().into(), hash);
        player.model_cache_key = hash;
        model = Some(combined);
    }
    model
}

fn base_model_render(
    player: &mut ClientPlayer,
    cache: &Cache,
    hash: i64,
    hands: (i32, i32),
    budget: &ByteBudget,
) -> Result<Option<RenderModel>, RenderLimit> {
    let mut model = model_cache()
        .find(hash)
        .map(|model| model.try_clone_for_render(budget));
    if model.is_none() && model_parts_missing(player, cache, hands) {
        if player.model_cache_key != -1 {
            model = model_cache()
                .find(player.model_cache_key)
                .map(|model| model.try_clone_for_render(budget));
        }
        let Some(cached) = model.take() else {
            return Ok(None);
        };
        model = Some(Ok(cached?));
    }
    if model.is_none() {
        let combined = combined_appearance_render(player, cache, hands, budget)?;
        let cached = combined
            .try_clone_for_render(&crate::dash3d::model_source::shared_model_budget(budget))?;
        model_cache().put(cached, hash);
        player.model_cache_key = hash;
        model = Some(Ok(combined));
    }
    match model {
        Some(model) => model.map(Some),
        None => Ok(None),
    }
}

fn apply_transforms(
    model: &Model,
    player: &ClientPlayer,
    cache: &Cache,
    primary: i32,
    secondary: i32,
) -> Model {
    let mut temp = Model::temp_model();
    temp.set(
        model,
        AnimFrame::animate_transparencies(primary) && AnimFrame::animate_transparencies(secondary),
    );
    if primary != -1 && secondary != -1 {
        let walkmerge = cache.seq(player.primary_anim as usize).walkmerge.clone();
        temp.mask_animate(primary, secondary, walkmerge.as_deref());
    } else if primary != -1 {
        temp.animate(primary);
    }
    temp.calc_bounding_cylinder();
    temp.label_faces = None;
    temp.label_vertices = None;
    temp
}

fn apply_transforms_render(
    model: &RenderModel,
    player: &ClientPlayer,
    cache: &Cache,
    primary: i32,
    secondary: i32,
    budget: &ByteBudget,
) -> Result<RenderModel, RenderLimit> {
    let mut temp = Model::try_temp_model_for_render(budget)?;
    temp.try_set_for_render(
        model,
        AnimFrame::animate_transparencies(primary) && AnimFrame::animate_transparencies(secondary),
        budget,
    )?;
    if primary != -1 && secondary != -1 {
        let walkmerge = cache.seq(player.primary_anim as usize).walkmerge.as_deref();
        temp.mask_animate(primary, secondary, walkmerge);
    } else if primary != -1 {
        temp.animate(primary);
    }
    temp.calc_bounding_cylinder();
    temp.label_faces = None;
    temp.label_vertices = None;
    Ok(temp)
}

fn append_spotanim(player: &ClientPlayer, cache: &Cache, model: Model) -> Model {
    if player.spotanim_id == -1 || player.spotanim_frame == -1 {
        return model;
    }
    let spot = cache.spot(player.spotanim_id as usize);
    let Some(spot_model) = spot.get_temp_model2(cache) else {
        return model;
    };
    let mut temp = Model::copy_for_anim(
        &spot_model,
        AnimCopyFlags {
            share_colours: true,
            share_alpha: AnimFrame::animate_transparencies(player.spotanim_frame),
            share_vertices: false,
        },
    );
    temp.translate(-player.spotanim_height, 0, 0);
    temp.prepare_anim();
    if let Some(sequence) = spot.seq {
        if let Some(frames) = &cache.seq(sequence).frames {
            let frame = frames[player.spotanim_frame as usize];
            temp.animate(frame);
        }
    }
    temp.label_faces = None;
    temp.label_vertices = None;
    if spot.resizeh != 128 || spot.resizev != 128 {
        temp.resize(spot.resizev, spot.resizeh, spot.resizeh);
    }
    temp.calculate_normals(spot.ambient + 64, spot.contrast + 850, -30, -50, -30, true);
    Model::combine(&[model, temp], 2)
}

fn append_spotanim_render(
    player: &ClientPlayer,
    cache: &Cache,
    model: RenderModel,
    budget: &ByteBudget,
) -> Result<RenderModel, RenderLimit> {
    if player.spotanim_id == -1 || player.spotanim_frame == -1 {
        return Ok(model);
    }
    let spot = cache.spot(player.spotanim_id as usize);
    let Some(spot_model) = spot.try_get_temp_model2_for_render(budget)? else {
        return Ok(model);
    };
    let mut temp = Model::try_copy_for_anim(
        &spot_model,
        AnimCopyFlags {
            share_colours: true,
            share_alpha: AnimFrame::animate_transparencies(player.spotanim_frame),
            share_vertices: false,
        },
        budget,
    )?;
    temp.translate(-player.spotanim_height, 0, 0);
    temp.try_prepare_anim_for_render(budget)?;
    if let Some(sequence) = spot.seq {
        if let Some(frames) = &cache.seq(sequence).frames {
            let frame = frames[player.spotanim_frame as usize];
            temp.animate(frame);
        }
    }
    temp.label_faces = None;
    temp.label_vertices = None;
    if spot.resizeh != 128 || spot.resizev != 128 {
        temp.resize(spot.resizev, spot.resizeh, spot.resizeh);
    }
    temp.try_calculate_normals_for_render(
        spot.ambient + 64,
        spot.contrast + 850,
        [-30, -50, -30],
        true,
        budget,
    )?;
    Model::try_combine(&[model, temp], 2, budget)
}

fn rotate_loc(loc: &mut Model, yaw: i32) {
    if yaw == 512 {
        loc.rotate90();
        loc.rotate90();
        loc.rotate90();
    } else if yaw == 1024 {
        loc.rotate90();
        loc.rotate90();
    } else if yaw == 1536 {
        loc.rotate90();
    }
}

fn rotate_loc_render(loc: &mut RenderModel, yaw: i32) {
    if yaw == 512 {
        loc.rotate90();
        loc.rotate90();
        loc.rotate90();
    } else if yaw == 1024 {
        loc.rotate90();
        loc.rotate90();
    } else if yaw == 1536 {
        loc.rotate90();
    }
}

fn append_loc_model(player: &mut ClientPlayer, model: Model, loop_cycle: i32) -> Model {
    if player.loc_model.is_none() {
        return model;
    }
    if loop_cycle >= player.loc_stop_cycle {
        player.loc_model = None;
    }
    if loop_cycle < player.loc_start_cycle || loop_cycle >= player.loc_stop_cycle {
        return model;
    }
    let Some(loc_model) = player.loc_model.as_deref() else {
        return model;
    };
    let mut loc = loc_model.as_ref().clone();
    loc.translate(
        player.loc_offset_y - player.y,
        player.loc_offset_x - player.x,
        player.loc_offset_z - player.z,
    );
    rotate_loc(&mut loc, player.dst_yaw);
    let model = Model::combine(&[model, loc.clone()], 2);
    if player.dst_yaw == 512 {
        loc.rotate90();
    } else if player.dst_yaw == 1024 {
        loc.rotate90();
        loc.rotate90();
    } else if player.dst_yaw == 1536 {
        loc.rotate90();
        loc.rotate90();
        loc.rotate90();
    }
    loc.translate(
        player.y - player.loc_offset_y,
        player.x - player.loc_offset_x,
        player.z - player.loc_offset_z,
    );
    player.loc_model = Some(Box::new(loc.into()));
    model
}

fn append_loc_model_render(
    player: &mut ClientPlayer,
    model: RenderModel,
    loop_cycle: i32,
    budget: &ByteBudget,
) -> Result<RenderModel, RenderLimit> {
    if loop_cycle < player.loc_start_cycle || loop_cycle >= player.loc_stop_cycle {
        return Ok(model);
    }
    let Some(loc_model) = player.loc_model.as_deref() else {
        return Ok(model);
    };
    let mut loc = loc_model.try_clone_for_render(budget)?;
    loc.translate(
        player.loc_offset_y - player.y,
        player.loc_offset_x - player.x,
        player.loc_offset_z - player.z,
    );
    rotate_loc_render(&mut loc, player.dst_yaw);
    Model::try_combine(&[model, loc], 2, budget)
}

fn head_models_missing(player: &ClientPlayer, cache: &Cache) -> bool {
    let mut missing = false;
    for index in 0..12 {
        let part = player.appearance[index] as i32;
        if (0x100..0x200).contains(&part) && !cache.idk((part - 0x100) as usize).check_head() {
            missing = true;
        }
        if part >= 0x200
            && !cache
                .obj((part - 0x200) as usize)
                .check_head_model(player.gender)
        {
            missing = true;
        }
    }
    missing
}

fn head_appearance(player: &ClientPlayer, cache: &Cache) -> Model {
    let mut models: Vec<Option<Model>> = Vec::new();
    let mut model_count = 0;
    for part in 0..12 {
        let value = player.appearance[part] as i32;
        if (256..512).contains(&value) {
            if let Some(model) = cache.idk((value - 256) as usize).get_head_no_check() {
                models.push(Some(model));
                model_count += 1;
            }
        }
        if value >= 512 {
            if let Some(model) = cache
                .obj((value - 512) as usize)
                .get_head_model_no_check(player.gender)
            {
                models.push(Some(model));
                model_count += 1;
            }
        }
    }
    let mut model = Model::combine_for_anim(&models, model_count);
    recolour(&mut model, player);
    model
}

fn head_appearance_render(
    player: &ClientPlayer,
    cache: &Cache,
    budget: &ByteBudget,
) -> Result<RenderModel, RenderLimit> {
    let mut models: [Option<RenderModel>; 12] = std::array::from_fn(|_| None);
    let mut model_count = 0;
    for part in 0..12 {
        let value = player.appearance[part] as i32;
        if (256..512).contains(&value) {
            if let Some(model) = cache
                .idk((value - 256) as usize)
                .try_get_head_no_check_for_render(budget)?
            {
                models[model_count] = Some(model);
                model_count += 1;
            }
        }
        if value >= 512 {
            if let Some(model) = cache
                .obj((value - 512) as usize)
                .try_get_head_model_no_check_for_render(player.gender, budget)?
            {
                models[model_count] = Some(model);
                model_count += 1;
            }
        }
    }
    let mut model = Model::try_combine_for_anim(&models[..model_count], model_count, budget)?;
    recolour_render(&mut model, player);
    Ok(model)
}

impl ClientPlayer {
    pub fn get_temp_model(&mut self, cache: &Cache, loop_cycle: i32) -> Option<Model> {
        if !self.ready {
            return None;
        }
        let mut model = self.base_model_for_render(cache, loop_cycle)?;
        self.height = model.min_y;
        model.use_aabb_mouse_check = true;
        if self.low_memory {
            return Some(model);
        }
        model = append_spotanim(self, cache, model);
        model = append_loc_model(self, model, loop_cycle);
        model.use_aabb_mouse_check = true;
        Some(model)
    }

    pub fn try_get_temp_model_for_render(
        &mut self,
        cache: &Cache,
        loop_cycle: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        if !self.ready {
            return Ok(None);
        }
        let Some(mut model) = self.base_model_for_render_charged(cache, budget)? else {
            return Ok(None);
        };
        self.height = model.min_y;
        model.use_aabb_mouse_check = true;
        if loop_cycle >= self.loc_stop_cycle {
            self.loc_model = None;
        }
        if self.low_memory {
            return Ok(Some(model));
        }
        model = append_spotanim_render(self, cache, model, budget)?;
        model = append_loc_model_render(self, model, loop_cycle, budget)?;
        model.use_aabb_mouse_check = true;
        Ok(Some(model))
    }

    fn base_model_for_render(&mut self, cache: &Cache, _loop_cycle: i32) -> Option<Model> {
        if let Some(npc_id) = self.transmog {
            let transform = transmog_transform(self, cache);
            return cache.npc(npc_id).get_temp_model(cache, transform, -1, None);
        }
        let mut hash = self.base_id;
        let (primary, secondary) = transform_ids(self, cache);
        let hands = appearance_hands(self, cache, &mut hash);
        let model = base_model(self, cache, hash, hands)?;
        if self.low_memory {
            return Some(model);
        }
        Some(apply_transforms(&model, self, cache, primary, secondary))
    }

    fn base_model_for_render_charged(
        &mut self,
        cache: &Cache,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        if let Some(npc_id) = self.transmog {
            let transform = transmog_transform(self, cache);
            return cache
                .npc(npc_id)
                .try_get_temp_model_for_render(transform, -1, None, budget);
        }
        let mut hash = self.base_id;
        let (primary, secondary) = transform_ids(self, cache);
        let hands = appearance_hands(self, cache, &mut hash);
        let Some(model) = base_model_render(self, cache, hash, hands, budget)? else {
            return Ok(None);
        };
        if self.low_memory {
            return Ok(Some(model));
        }
        apply_transforms_render(&model, self, cache, primary, secondary, budget).map(Some)
    }

    pub fn get_head_model(&self, cache: &Cache) -> Option<Model> {
        if !self.ready || head_models_missing(self, cache) {
            return None;
        }
        Some(head_appearance(self, cache))
    }

    pub fn try_get_head_model_for_render(
        &self,
        cache: &Cache,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        if !self.ready || head_models_missing(self, cache) {
            return Ok(None);
        }
        head_appearance_render(self, cache, budget).map(Some)
    }
}
