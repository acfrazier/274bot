use std::ops::{Deref, DerefMut};
use std::sync::{Arc, MutexGuard};

use crate::config::Cache;
use crate::dash3d::model::RenderModel;
use crate::dash3d::store::ModelStore;
use crate::graphics::{Pix2D, Pix32, Pix3D, Pix3DDraw};
use crate::render::budget::{BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource};

use super::ObjType;

fn model_store() -> MutexGuard<'static, ModelStore> {
    ModelStore::instance()
        .lock()
        .expect("model store lock poisoned")
}

pub(crate) struct BudgetedSprite {
    sprite: Pix32,
    _charge: Option<BudgetCharge>,
}

impl BudgetedSprite {
    pub(crate) fn pix32(&self) -> &Pix32 {
        &self.sprite
    }
}

struct SpriteRasterState<'a> {
    pix3d: &'a mut Pix3DDraw,
    origin_x: i32,
    origin_y: i32,
    scanline: Vec<i32>,
    low_detail: bool,
}

impl<'a> SpriteRasterState<'a> {
    fn new(pix3d: &'a mut Pix3DDraw) -> Self {
        let origin_x = pix3d.origin_x;
        let origin_y = pix3d.origin_y;
        let scanline = std::mem::take(&mut pix3d.scanline);
        let low_detail = pix3d.low_detail;
        Self {
            pix3d,
            origin_x,
            origin_y,
            scanline,
            low_detail,
        }
    }
}

impl Deref for SpriteRasterState<'_> {
    type Target = Pix3DDraw;

    fn deref(&self) -> &Self::Target {
        self.pix3d
    }
}

impl DerefMut for SpriteRasterState<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.pix3d
    }
}

impl Drop for SpriteRasterState<'_> {
    fn drop(&mut self) {
        self.pix3d.origin_x = self.origin_x;
        self.pix3d.origin_y = self.origin_y;
        self.pix3d.scanline = std::mem::take(&mut self.scanline);
        self.pix3d.low_detail = self.low_detail;
    }
}

#[derive(Clone, Copy)]
struct SpriteBudgets<'a> {
    shared_sprites: &'a ByteBudget,
    head_misc: &'a ByteBudget,
    temp_models: &'a ByteBudget,
}

#[derive(Clone, Copy)]
struct SpriteRequest {
    id: i32,
    outline_rgb: i32,
    count: i32,
}

pub(super) fn pix32_bytes_for_pixels(pixels: usize) -> Option<usize> {
    std::mem::size_of::<Pix32>().checked_add(pixels.checked_mul(std::mem::size_of::<i32>())?)
}

fn pix32_clone_bytes(sprite: &Pix32) -> Option<usize> {
    pix32_bytes_for_pixels(sprite.data.len())
}

fn reserve_head_misc_bytes(
    head_misc: &ByteBudget,
    bytes: Option<usize>,
) -> Result<BudgetCharge, RenderLimit> {
    let bytes = bytes.ok_or_else(|| {
        RenderLimit::new(RenderResource::HeadMisc, usize::MAX, head_misc.maximum())
    })?;
    head_misc.reserve(bytes)
}

fn ensure_render_sprite_charge(
    store: &mut ModelStore,
    id: i32,
    sprite: &Arc<Pix32>,
    budget: &ByteBudget,
) -> Result<(), RenderLimit> {
    if crate::render::store::render_sprite_is_charged(sprite, budget) {
        return Ok(());
    }
    let bytes = crate::render::store::shared_sprite_bytes(sprite)
        .ok_or_else(|| RenderLimit::new(budget.resource(), usize::MAX, budget.maximum()))?;
    let charge = crate::render::store::reserve_shared_sprite_bytes(store, budget, bytes)?;
    crate::render::store::prepare_render_sprite_slot(store, budget)?;
    let cached = store
        .sprite(id)
        .is_some_and(|cached| Arc::ptr_eq(&cached, sprite));
    if !cached {
        store.put_sprite(Arc::clone(sprite), id);
    }
    crate::render::store::track_render_sprite(id, sprite, charge);
    crate::render::store::forget_dead_render_sprites();
    Ok(())
}

fn cache_sprite_copy(
    store: &mut ModelStore,
    budget: &ByteBudget,
    id: i32,
    sprite: &Pix32,
    owi: i32,
    ohi: i32,
) -> Result<(), RenderLimit> {
    let bytes = crate::render::store::shared_sprite_copy_bytes(sprite)
        .ok_or_else(|| RenderLimit::new(budget.resource(), usize::MAX, budget.maximum()))?;
    let charge = crate::render::store::reserve_shared_sprite_bytes(store, budget, bytes)?;
    crate::render::store::prepare_render_sprite_slot(store, budget)?;
    let mut cached = sprite.clone();
    cached.owi = owi;
    cached.ohi = ohi;
    let cached = Arc::new(cached);
    store.put_sprite(Arc::clone(&cached), id);
    crate::render::store::track_render_sprite(id, &cached, charge);
    crate::render::store::forget_dead_render_sprites();
    Ok(())
}

fn clone_cached_sprite(
    store: &mut ModelStore,
    id: i32,
    cached: &Arc<Pix32>,
    budgets: Option<SpriteBudgets<'_>>,
) -> Result<BudgetedSprite, RenderLimit> {
    let charge = if let Some(budgets) = budgets {
        ensure_render_sprite_charge(store, id, cached, budgets.shared_sprites)?;
        Some(reserve_head_misc_bytes(
            budgets.head_misc,
            pix32_clone_bytes(cached),
        )?)
    } else {
        None
    };
    Ok(BudgetedSprite {
        sprite: (**cached).clone(),
        _charge: charge,
    })
}

fn lookup_cached_sprite(
    req: SpriteRequest,
    budgets: Option<SpriteBudgets<'_>>,
) -> Result<Option<BudgetedSprite>, RenderLimit> {
    if req.outline_rgb != 0 {
        return Ok(None);
    }
    let mut store = model_store();
    let Some(cached) = store.sprite(req.id) else {
        return Ok(None);
    };
    if cached.ohi == req.count || cached.ohi == -1 {
        return clone_cached_sprite(&mut store, req.id, &cached, budgets).map(Some);
    }
    if budgets.is_some() {
        store.remove_sprite(req.id);
    } else {
        store.unlink_sprite(req.id);
    }
    Ok(None)
}

fn resolve_sprite_obj(cache: &Cache, id: i32, count: i32) -> Option<(&ObjType, i32)> {
    let mut obj = cache.objs.get(id as usize)?;
    let count = if obj.countobj.is_none() { -1 } else { count };
    if let Some(variant) = obj.count_variant_id(count) {
        obj = cache.objs.get(variant)?;
    }
    Some((obj, count))
}

fn load_sprite_model(
    obj: &ObjType,
    cache: &Cache,
    budgets: Option<SpriteBudgets<'_>>,
) -> Result<Option<RenderModel>, RenderLimit> {
    if let Some(budgets) = budgets {
        return obj.try_get_model_lit_for_render(cache, 1, budgets.temp_models);
    }
    Ok(obj.get_model_lit(cache, 1).map(Into::into))
}

fn render_obj_model(
    obj: &ObjType,
    model: &RenderModel,
    raster_state: &mut Pix3DDraw,
    target: &mut Pix2D<'_>,
    outline_rgb: i32,
) -> Result<(), RenderLimit> {
    let mut zoom = obj.zoom2d;
    if outline_rgb == -1 {
        zoom = (zoom as f64 * 1.5) as i32;
    }
    if outline_rgb > 0 {
        zoom = (zoom as f64 * 1.04) as i32;
    }
    let sin_xan = Pix3D::sin_table()
        .get(obj.xan2d as usize)
        .copied()
        .unwrap_or(0);
    let cos_xan = Pix3D::cos_table()
        .get(obj.xan2d as usize)
        .copied()
        .unwrap_or(0);
    let var22 = sin_xan.wrapping_mul(zoom) >> 16;
    let var23 = cos_xan.wrapping_mul(zoom) >> 16;
    model.obj_render(
        raster_state,
        target,
        [0, obj.yan2d, obj.zan2d],
        obj.xan2d,
        [
            obj.xof2d,
            var22 + model.min_y / 2 + obj.yof2d,
            var23 + obj.yof2d,
        ],
    )
}

fn has_neighbor(pixels: &[i32], x: usize, y: usize, pred: &impl Fn(i32) -> bool) -> bool {
    let index = x + y * 32;
    (x > 0 && pred(pixels[index - 1]))
        || (y > 0 && pred(pixels[index - 32]))
        || (x < 31 && pred(pixels[index + 1]))
        || (y < 31 && pred(pixels[index + 32]))
}

fn fill_sprite_outline(pixels: &mut [i32], fill_rgb: i32, pred: impl Fn(i32) -> bool) {
    for y in (0..32).rev() {
        for x in (0..32).rev() {
            let index = x + y * 32;
            if pixels[index] == 0 && has_neighbor(pixels, x, y, &pred) {
                pixels[index] = fill_rgb;
            }
        }
    }
}

fn apply_sprite_shadow(pixels: &mut [i32]) {
    for y in (0..32).rev() {
        for x in (0..32).rev() {
            let index = x + y * 32;
            if pixels[index] == 0 && x > 0 && y > 0 && pixels[index - 33] > 0 {
                pixels[index] = 3153952;
            }
        }
    }
}

fn apply_sprite_outline_and_shadow(pixels: &mut [i32], outline_rgb: i32) {
    fill_sprite_outline(pixels, 1, |pixel| pixel > 1);
    if outline_rgb > 0 {
        fill_sprite_outline(pixels, outline_rgb, |pixel| pixel == 1);
    } else if outline_rgb == 0 {
        apply_sprite_shadow(pixels);
    }
}

fn rasterize_sprite(
    cache: &Cache,
    pix3d: &mut Pix3DDraw,
    obj: &ObjType,
    model: &RenderModel,
    outline_rgb: i32,
    budgets: Option<SpriteBudgets<'_>>,
) -> Result<Option<Pix32>, RenderLimit> {
    let mut var10 = Pix32::new(32, 32);
    let mut raster_state = SpriteRasterState::new(pix3d);
    raster_state.pix3d.low_detail = false;

    {
        let mut target = Pix2D::with_pixels(&mut var10.data, 32, 32);
        target.fill_rect(0, 0, 32, 32, 0);
        raster_state.set_render_clipping(&target);
        render_obj_model(obj, model, &mut raster_state, &mut target, outline_rgb)?;
        apply_sprite_outline_and_shadow(target.pixels, outline_rgb);

        if obj.certtemplate != -1 {
            let cert_req = SpriteRequest {
                id: obj.certlink,
                outline_rgb: -1,
                count: 10,
            };
            let Some(cert) =
                ObjType::get_sprite_inner(cache, &mut raster_state, cert_req, budgets)?
            else {
                return Ok(None);
            };
            cert.pix32().plot_sprite(&mut target, 0, 0);
        }
    }
    drop(raster_state);
    Ok(Some(var10))
}

fn store_rendered_sprite(
    id: i32,
    sprite: &Pix32,
    owi: i32,
    ohi: i32,
    budgets: Option<SpriteBudgets<'_>>,
) {
    if let Some(budgets) = budgets {
        let mut store = model_store();
        // Cache retention is optional; a full shared cache does not
        // discard or alter the complete sprite returned for this draw.
        if let Err(limit) =
            cache_sprite_copy(&mut store, budgets.shared_sprites, id, sprite, owi, ohi)
        {
            debug_assert_eq!(limit.resource(), RenderResource::SharedSprites);
        }
        return;
    }
    let mut cached = sprite.clone();
    cached.owi = owi;
    cached.ohi = ohi;
    model_store().put_sprite(Arc::new(cached), id);
}

impl ObjType {
    /// Java `ObjType.spriteCache.clear()` from `clientVar` brightness. The
    /// rendered sprites live in the shared `ModelStore` (Task 5).
    pub fn clear_sprite_cache() {
        model_store().clear_sprites();
        crate::render::store::forget_dead_render_sprites();
    }

    /// Compatibility form of Java `ObjType.getSprite(id, outlineRgb, count)`.
    /// It preserves legacy unscoped allocations; scoped renderer callers use
    /// `try_get_sprite_for_render` so their model and sprite charges propagate.
    pub fn get_sprite(
        cache: &Cache,
        pix3d: &mut Pix3DDraw,
        id: i32,
        outline_rgb: i32,
        count: i32,
    ) -> Option<Pix32> {
        let req = SpriteRequest {
            id,
            outline_rgb,
            count,
        };
        Self::get_sprite_inner(cache, pix3d, req, None)
            .expect("unscoped sprite rendering has no budget failure")
            .map(|sprite| sprite.sprite)
    }

    /// Budgeted sprite path used only while the explicit render fixture scope
    /// is active. The returned wrapper keeps its HeadMisc charge alive through
    /// the caller's draw.
    pub(crate) fn try_get_sprite_for_render(
        cache: &Cache,
        pix3d: &mut Pix3DDraw,
        id: i32,
        outline_rgb: i32,
        count: i32,
    ) -> Result<Option<BudgetedSprite>, RenderLimit> {
        let req = SpriteRequest {
            id,
            outline_rgb,
            count,
        };
        let Some(shared_sprites) = RenderBudget::current_resource(RenderResource::SharedSprites)
        else {
            return Self::get_sprite_inner(cache, pix3d, req, None);
        };
        let head_misc = RenderBudget::current_resource(RenderResource::HeadMisc)
            .ok_or_else(|| RenderLimit::new(RenderResource::HeadMisc, usize::MAX, 0))?;
        let temp_models = RenderBudget::current_resource(RenderResource::TempModels)
            .ok_or_else(|| RenderLimit::new(RenderResource::TempModels, usize::MAX, 0))?;
        let budgets = SpriteBudgets {
            shared_sprites: &shared_sprites,
            head_misc: &head_misc,
            temp_models: &temp_models,
        };
        Self::get_sprite_inner(cache, pix3d, req, Some(budgets))
    }

    fn get_sprite_inner(
        cache: &Cache,
        pix3d: &mut Pix3DDraw,
        req: SpriteRequest,
        budgets: Option<SpriteBudgets<'_>>,
    ) -> Result<Option<BudgetedSprite>, RenderLimit> {
        if let Some(cached) = lookup_cached_sprite(req, budgets)? {
            return Ok(Some(cached));
        }

        let Some((obj, count)) = resolve_sprite_obj(cache, req.id, req.count) else {
            return Ok(None);
        };
        let Some(model) = load_sprite_model(obj, cache, budgets)? else {
            return Ok(None);
        };

        let output_charge = if let Some(budgets) = budgets {
            Some(reserve_head_misc_bytes(
                budgets.head_misc,
                pix32_bytes_for_pixels(32 * 32),
            )?)
        } else {
            None
        };
        let Some(mut sprite) =
            rasterize_sprite(cache, pix3d, obj, &model, req.outline_rgb, budgets)?
        else {
            return Ok(None);
        };

        let owi = if obj.stackable { 33 } else { 32 };
        let ohi = count;
        sprite.owi = owi;
        sprite.ohi = ohi;
        if req.outline_rgb == 0 {
            store_rendered_sprite(req.id, &sprite, owi, ohi, budgets);
        }

        Ok(Some(BudgetedSprite {
            sprite,
            _charge: output_charge,
        }))
    }
}
