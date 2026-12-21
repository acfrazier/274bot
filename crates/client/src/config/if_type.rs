// Port of `~/experiments/Server/webclient/src/config/IfType.ts` (decode only).
// The interface `data` member lives in the `interface` jag, not `config`, so
// `unpack` of a config jag returns empty. Sprite loads (`graphic`/`graphic2`
// and the `invBackground` names are kept and depacked from the `media` jag by
// `draw_interface`); `font` keeps the font-array index for the same task.
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

use crate::config::Cache;
use crate::dash3d::model::RenderModel;
use crate::dash3d::{AnimCopyFlags, AnimFrame, ClientPlayer, Model};
use crate::datastruct::LruCache;
use crate::io::JagFile;
use crate::render::budget::{ByteBudget, RenderLimit};

mod mut_table;
mod unpack;

pub use mut_table::IfaceMutTable;

// Process-wide by design: an LRU of decoded, immutable models shared by
// every client (the TS `IfType.modelCache` static). Cache bookkeeping, not
// per-client draw state; eviction is LRU so clients only contend on the lock.
// Only a panic while the lock was held poisons it, and that panic carries on.
fn model_cache() -> MutexGuard<'static, LruCache<RenderModel>> {
    static CACHE: LazyLock<Mutex<LruCache<RenderModel>>> =
        LazyLock::new(|| Mutex::new(LruCache::new(30)));
    CACHE.lock().expect("IfType model cache lock poisoned")
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_cache_layout() -> Option<super::RenderTestCacheLayout> {
    super::render_test_cache_layout::<Model>(30)
}

/// `ComponentType` const enum from client-ts.
pub struct ComponentType;

impl ComponentType {
    pub const TYPE_LAYER: i32 = 0;
    pub const TYPE_UNUSED: i32 = 1;
    pub const TYPE_INV: i32 = 2;
    pub const TYPE_RECT: i32 = 3;
    pub const TYPE_TEXT: i32 = 4;
    pub const TYPE_GRAPHIC: i32 = 5;
    pub const TYPE_MODEL: i32 = 6;
    pub const TYPE_INV_TEXT: i32 = 7;
}

/// `ButtonType` const enum from client-ts.
pub struct ButtonType;

impl ButtonType {
    pub const BUTTON_OK: i32 = 1;
    pub const BUTTON_TARGET: i32 = 2;
    pub const BUTTON_CLOSE: i32 = 3;
    pub const BUTTON_TOGGLE: i32 = 4;
    pub const BUTTON_SELECT: i32 = 5;
    pub const BUTTON_CONTINUE: i32 = 6;
}

/// Decode-only interface component, unpacked from the `interface` jag.
/// The decode table is shared process-wide via `Arc` (`Client.ifaces`):
/// one unpack per `cache_dir`, fifty clients point at the same immutable
/// table. Every field here is never written at runtime; per-client live
/// state (hide, scroll, anim frames, inv slots, live text, server
/// `IF_SET*` writes) lives in the small dense [`IfTypeMut`] overlay each
/// `Client` keeps per slot.
#[derive(Clone)]
pub struct IfType {
    pub id: i32,
    pub layer_id: i32,
    pub r#type: i32,
    pub client_code: i32,
    pub width: i32,
    pub height: i32,
    pub trans: i32,
    pub over_layer_id: i32,
    pub scripts: Option<Vec<Vec<i32>>>,
    pub script_comparator: Option<Vec<i32>>,
    pub script_operand: Option<Vec<i32>>,
    pub children: Option<Vec<i32>>,
    pub child_x: Option<Vec<i32>>,
    pub child_y: Option<Vec<i32>>,
    pub obj_swap: bool,
    pub obj_ops: bool,
    pub obj_use: bool,
    pub obj_replace: bool,
    pub margin_x: i32,
    pub margin_y: i32,
    pub inv_background_x: Option<Vec<i32>>,
    pub inv_background_y: Option<Vec<i32>>,
    /// The `"name,index"` gjstr of each slot-frame sprite (Java
    /// `IfType.invBackground`, unpacked from the `media` jag at decode
    /// time). The Rust unpack holds no media jag, so the names are stored
    /// and depacked on demand by `draw_interface`.
    pub inv_background_name: Option<Vec<Option<String>>>,
    pub iop: [Option<String>; 5],
    pub fill: bool,
    pub centre: bool,
    pub font: i32,
    pub shadow: bool,
    pub text2: String,
    pub colour2: i32,
    pub colour_over: i32,
    pub colour2_over: i32,
    pub model2_type: i32,
    pub model2_id: i32,
    pub model_anim2: i32,
    pub graphic2_name: String,
    pub target_verb: String,
    pub target_base: String,
    pub target_mask: i32,
    pub button_text: String,
}

impl Default for IfType {
    fn default() -> Self {
        IfType {
            id: -1,
            layer_id: -1,
            r#type: -1,
            client_code: 0,
            width: 0,
            height: 0,
            trans: 0,
            over_layer_id: -1,
            scripts: None,
            script_comparator: None,
            script_operand: None,
            children: None,
            child_x: None,
            child_y: None,
            obj_swap: false,
            obj_ops: false,
            obj_use: false,
            obj_replace: false,
            margin_x: 0,
            margin_y: 0,
            inv_background_x: None,
            inv_background_y: None,
            inv_background_name: None,
            iop: Default::default(),
            fill: false,
            centre: false,
            font: 0,
            shadow: false,
            text2: String::new(),
            colour2: 0,
            colour_over: 0,
            colour2_over: 0,
            model2_type: 0,
            model2_id: 0,
            model_anim2: -1,
            graphic2_name: String::new(),
            target_verb: String::new(),
            target_base: String::new(),
            target_mask: -1,
            button_text: String::new(),
        }
    }
}

/// The per-client mutable overlay for one interface slot. Dense and small
/// on purpose: every field here is written at runtime (hide/scroll/anim,
/// inventory slot arrays, live text, `button_type`/`scroll_height` fills,
/// `IF_SETOBJECT/MODEL/ANIM/PLAYERHEAD/NPCHEAD/POSITION/COLOUR` writes),
/// so it lives in `Client.ifaces_mut` — one ~100-byte struct per slot,
/// never a copy of the decode's scripts/children/strings.
#[derive(Clone, Default)]
pub struct IfTypeMut {
    pub hide: bool,
    pub scroll_pos: i32,
    pub anim_frame: i32,
    pub anim_cycle: i32,
    pub link_obj_type: Option<Vec<i32>>,
    pub link_obj_number: Option<Vec<i32>>,
    /// Live text: the decoded label initially, replaced by `IF_SETTEXT` /
    /// `client_component` writes.
    pub text: String,
    pub button_type: i32,
    pub scroll_height: i32,
    pub model1_type: i32,
    pub model1_id: i32,
    pub model_xan: i32,
    pub model_yan: i32,
    /// Java 377 field700: signed x/y angular speeds packed into one int.
    pub model_rotation: i32,
    pub model_zoom: i32,
    pub model_anim: i32,
    pub graphic_name: String,
    pub colour: i32,
    pub x: i32,
    pub y: i32,
}

/// The combined view of one component: the shared decode (`Deref` target)
/// plus this client's `IfTypeMut` overlay values. Built by
/// [`crate::client::Client::if_`]; borrows only the table fields it reads.
pub struct IfTypeView<'a> {
    base: &'a IfType,
    pub hide: bool,
    pub scroll_pos: i32,
    pub anim_frame: i32,
    pub anim_cycle: i32,
    pub link_obj_type: &'a Option<Vec<i32>>,
    pub link_obj_number: &'a Option<Vec<i32>>,
    pub text: &'a str,
    pub button_type: i32,
    pub scroll_height: i32,
    pub model1_type: i32,
    pub model1_id: i32,
    pub model_xan: i32,
    pub model_yan: i32,
    pub model_rotation: i32,
    pub model_zoom: i32,
    pub model_anim: i32,
    pub graphic_name: &'a str,
    pub colour: i32,
    pub x: i32,
    pub y: i32,
}

impl<'a> IfTypeView<'a> {
    pub(crate) fn new(base: &'a IfType, m: &'a IfTypeMut) -> Self {
        IfTypeView {
            base,
            hide: m.hide,
            scroll_pos: m.scroll_pos,
            anim_frame: m.anim_frame,
            anim_cycle: m.anim_cycle,
            link_obj_type: &m.link_obj_type,
            link_obj_number: &m.link_obj_number,
            text: &m.text,
            button_type: m.button_type,
            scroll_height: m.scroll_height,
            model1_type: m.model1_type,
            model1_id: m.model1_id,
            model_xan: m.model_xan,
            model_yan: m.model_yan,
            model_rotation: m.model_rotation,
            model_zoom: m.model_zoom,
            model_anim: m.model_anim,
            graphic_name: &m.graphic_name,
            colour: m.colour,
            x: m.x,
            y: m.y,
        }
    }
}

impl std::ops::Deref for IfTypeView<'_> {
    type Target = IfType;
    fn deref(&self) -> &Self::Target {
        self.base
    }
}

/// O(1) handle to one component for walk paths that mutate `Client`
/// while holding it: clones only the shared decode-table `Arc` and the
/// single per-slot overlay `Arc`, never the decode or the `ifaces_mut`
/// table itself.
#[derive(Clone)]
pub struct IfTypeOwned {
    ifaces: Arc<Vec<Option<Box<IfType>>>>,
    overlay: Option<Arc<IfTypeMut>>,
    id: usize,
}

impl IfTypeOwned {
    pub(crate) fn new(
        ifaces: &Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: &IfaceMutTable,
        id: usize,
    ) -> Option<Self> {
        ifaces.get(id).and_then(|o| o.as_deref())?;
        let overlay = ifaces_mut.get_arc(id).cloned();
        Some(Self {
            ifaces: Arc::clone(ifaces),
            overlay,
            id,
        })
    }

    pub(crate) fn view(&self) -> Option<IfTypeView<'_>> {
        let base = self.ifaces.get(self.id).and_then(|o| o.as_deref())?;
        let m: &IfTypeMut = match &self.overlay {
            Some(ov) => ov.as_ref(),
            None => default_mut(),
        };
        Some(IfTypeView::new(base, m))
    }
}

/// The fallback overlay for a decode slot with no `ifaces_mut` entry
/// (a decode-only client, or test seeding that skipped the overlay).
pub(crate) fn default_mut() -> &'static IfTypeMut {
    static D: OnceLock<IfTypeMut> = OnceLock::new();
    D.get_or_init(IfTypeMut::default)
}

impl IfTypeMut {
    /// `swapSlots` from client-ts IfType.ts 350-361: exchange the object
    /// id and count of two inventory slots.
    pub fn swap_slots(&mut self, src: usize, dst: usize) {
        let (Some(t), Some(n)) = (self.link_obj_type.as_mut(), self.link_obj_number.as_mut())
        else {
            return;
        };
        t.swap(src, dst);
        n.swap(src, dst);
    }

    fn inv_slot(&self, slot: usize) -> Option<(i32, i32)> {
        Some((
            *self.link_obj_type.as_ref()?.get(slot)?,
            *self.link_obj_number.as_ref()?.get(slot)?,
        ))
    }

    fn inv_slot_differs(&self, slot: usize, value: (i32, i32)) -> bool {
        matches!(self.inv_slot(slot), Some(current) if current != value)
    }

    fn inv_update_differs(&self, (slot, object, count): (i32, i32, i32)) -> bool {
        let Ok(slot) = usize::try_from(slot) else {
            return false;
        };
        self.inv_slot_differs(slot, (object, count))
    }

    /// True when any in-range `(slot, object, count)` update would change
    /// this inventory; out-of-range slots are ignored like the writers do.
    pub fn inv_differs(&self, updates: impl IntoIterator<Item = (i32, i32, i32)>) -> bool {
        updates
            .into_iter()
            .any(|update| self.inv_update_differs(update))
    }

    /// True when a full-inventory write would change this inventory: slot
    /// `i` takes the `i`th `(object, count)` entry, missing entries are empty.
    pub fn inv_full_differs(&self, entries: impl IntoIterator<Item = (i32, i32)>) -> bool {
        let len = self.link_obj_type.as_ref().map_or(0, Vec::len);
        let mut entries = entries.into_iter();
        (0..len).any(|slot| self.inv_slot_differs(slot, entries.next().unwrap_or_default()))
    }

    /// True when the object array exists and every slot is already empty.
    pub fn inv_cleared(&self) -> bool {
        matches!(self.link_obj_type.as_deref(), Some(types) if types.iter().all(|&t| t == 0))
    }
}

type UnpackedIfaces = (Vec<Option<Box<IfType>>>, Vec<Option<Box<IfTypeMut>>>);

impl IfType {
    /// Component ids are sparse, so this returns the decode table and the
    /// mut-overlay template, both `Vec<Option<Box<_>>>` indexed by
    /// component id. Unused ids are 8-byte Nones (not a 688-byte `IfType`);
    /// ~11k slots × 50 clients was the fat-hole clone cost. The template's
    /// `IfTypeMut` carries the decoded initials (hide, text labels,
    /// colours, model ids, zero inv arrays) — the per-client live values.
    pub fn unpack(jag: &JagFile) -> UnpackedIfaces {
        unpack::unpack(jag)
    }

    /// `getModel(type, id)` from Java IfType.java 482-506: the cached base
    /// model for a TYPE_MODEL component. LRU key `(type << 16) + id`; type 1
    /// loads a model, 2 an NPC head, 3 the local player's head, 4 an obj's
    /// unlit model (count 50), anything else (5) is null.
    pub fn get_model(
        cache: &Cache,
        local_player: Option<&ClientPlayer>,
        r#type: i32,
        id: i32,
    ) -> Option<Model> {
        let key = ((r#type as i64) << 16) + id as i64;
        {
            let mut model_cache = model_cache();
            if let Some(model) = model_cache.find(key) {
                return Some(model.as_ref().clone());
            }
        }

        let model = match r#type {
            1 => Model::load(id),
            2 => {
                if (id as usize) < cache.npcs.len() {
                    cache.npc(id as usize).get_head()
                } else {
                    None
                }
            }
            3 => local_player.and_then(|p| p.get_head_model(cache)),
            4 => {
                if (id as usize) < cache.objs.len() {
                    cache.obj(id as usize).get_model_unlit(cache, 50)
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some(model) = &model {
            model_cache().put(model.clone().into(), key);
        }
        model
    }

    pub fn try_get_model_for_render(
        cache: &Cache,
        local_player: Option<&ClientPlayer>,
        r#type: i32,
        id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let key = ((r#type as i64) << 16) + id as i64;
        {
            let mut model_cache = model_cache();
            if let Some(model) = model_cache.find(key) {
                return model.try_clone_for_render(budget).map(Some);
            }
        }

        let model = load_model_for_render(cache, local_player, r#type, id, budget)?;

        if let Some(model) = &model {
            let cache_budget = crate::dash3d::model_source::shared_model_budget(budget);
            let cached = model.try_clone_for_render(&cache_budget)?;
            model_cache().put(cached, key);
        }
        Ok(model)
    }

    /// `cacheModel(model, type, id)` from IfType.ts 424-430: clear the whole
    /// model cache, then put the temp model under `(type << 16) + id` (type 4
    /// is skipped). The design-preview arm caches under `(5 << 16) + 0`,
    /// which `get_model(5, 0)` finds before its `_ => None` arm (TS
    /// `getModel` type 5 reads the cache the same way).
    pub fn cache_model(model: Model, r#type: i32, id: i32) {
        let mut model_cache = model_cache();
        model_cache.clear();
        if r#type != 4 {
            model_cache.put(model.into(), ((r#type as i64) << 16) + id as i64);
        }
    }
}

fn load_model_for_render(
    cache: &Cache,
    local_player: Option<&ClientPlayer>,
    r#type: i32,
    id: i32,
    budget: &ByteBudget,
) -> Result<Option<RenderModel>, RenderLimit> {
    match r#type {
        1 => Model::try_load_for_render(id, budget),
        2 => Ok(cache
            .npcs
            .get(id as usize)
            .map(|npc| npc.try_get_head_for_render(budget))
            .transpose()?
            .flatten()),
        3 => Ok(local_player
            .map(|player| player.try_get_head_model_for_render(cache, budget))
            .transpose()?
            .flatten()),
        4 => Ok(cache
            .objs
            .get(id as usize)
            .map(|obj| obj.try_get_model_unlit_for_render(cache, 50, budget))
            .transpose()?
            .flatten()),
        _ => Ok(None),
    }
}

impl IfTypeView<'_> {
    /// `getTempModel(primaryFrame, secondaryFrame, active)` from Java
    /// IfType.java 454-478 (TS IfType.ts 364-394): the animated model for a
    /// TYPE_MODEL component, picked from the active (`model2`, decode) or
    /// inactive (`model1`, live) slot. With no frame ids and no face
    /// colours the base model returns directly; otherwise a copy animates
    /// both frames and re-lights. Lives on the combined view because the
    /// model-1 slot is per-client (`IF_SETOBJECT/MODEL` writes).
    pub fn get_temp_model(
        &self,
        cache: &Cache,
        local_player: Option<&ClientPlayer>,
        primary: i32,
        secondary: i32,
        active: bool,
    ) -> Option<Model> {
        let base = if active {
            IfType::get_model(cache, local_player, self.model2_type, self.model2_id)
        } else {
            IfType::get_model(cache, local_player, self.model1_type, self.model1_id)
        }?;

        if primary == -1 && secondary == -1 && base.face_colour.is_none() {
            return Some(base);
        }

        let mut tmp = Model::copy_for_anim(
            &base,
            AnimCopyFlags {
                share_colours: true,
                share_alpha: AnimFrame::animate_transparencies(primary)
                    && AnimFrame::animate_transparencies(secondary),
                share_vertices: false,
            },
        );
        if primary != -1 || secondary != -1 {
            tmp.prepare_anim();
        }
        if primary != -1 {
            tmp.animate(primary);
        }
        if secondary != -1 {
            tmp.animate(secondary);
        }
        tmp.calculate_normals(64, 768, -50, -10, -50, true);
        Some(tmp)
    }

    pub fn try_get_temp_model_for_render(
        &self,
        cache: &Cache,
        local_player: Option<&ClientPlayer>,
        primary: i32,
        secondary: i32,
        active: bool,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let Some(base) = IfType::try_get_model_for_render(
            cache,
            local_player,
            if active {
                self.model2_type
            } else {
                self.model1_type
            },
            if active {
                self.model2_id
            } else {
                self.model1_id
            },
            budget,
        )?
        else {
            return Ok(None);
        };

        if primary == -1 && secondary == -1 && base.face_colour.is_none() {
            return Ok(Some(base));
        }

        let mut tmp = Model::try_copy_for_anim(
            &base,
            AnimCopyFlags {
                share_colours: true,
                share_alpha: AnimFrame::animate_transparencies(primary)
                    && AnimFrame::animate_transparencies(secondary),
                share_vertices: false,
            },
            budget,
        )?;
        if primary != -1 || secondary != -1 {
            tmp.try_prepare_anim_for_render(budget)?;
        }
        if primary != -1 {
            tmp.animate(primary);
        }
        if secondary != -1 {
            tmp.animate(secondary);
        }
        tmp.try_calculate_normals_for_render(64, 768, [-50, -10, -50], true, budget)?;
        Ok(Some(tmp))
    }
}

#[cfg(test)]
mod iface_size_tests {
    use super::*;
    use crate::io::JagFile;

    #[test]
    fn iface_holes_are_pointer_sized() {
        assert_eq!(std::mem::size_of::<Option<Box<IfType>>>(), 8);
        assert_eq!(std::mem::size_of::<Option<Box<IfTypeMut>>>(), 8);
    }

    /// The per-client mut overlay must stay a small dense struct: it holds
    /// only runtime-written fields, never the decode's scripts/children/
    /// strings. Mutating hide or an inv slot therefore never copies decode
    /// bytes onto the overlay.
    #[test]
    fn mut_overlay_is_much_smaller_than_the_decode() {
        assert!(
            std::mem::size_of::<IfTypeMut>() * 3 < std::mem::size_of::<IfType>(),
            "mut overlay {}B must stay far smaller than the decode {}B",
            std::mem::size_of::<IfTypeMut>(),
            std::mem::size_of::<IfType>()
        );
    }

    /// Spawn clones the mut template once per Client. A single TYPE_INV
    /// with a huge width*height would be tens of MB × 50 heads.
    #[test]
    fn mut_template_inv_arrays_are_bounded() {
        let Ok(bytes) = std::fs::read(crate::cache_dir().join("interface")) else {
            return;
        };
        let (decode, muts) = IfType::unpack(&JagFile::new(bytes));
        let mut occupied = 0usize;
        let mut inv_slots = 0usize;
        let mut max_inv = 0usize;
        let mut max_inv_id = -1i32;
        let mut text_bytes = 0usize;
        for (id, slot) in muts.iter().enumerate() {
            let Some(m) = slot else { continue };
            occupied += 1;
            text_bytes += m.text.len() + m.graphic_name.len();
            let n = m.link_obj_type.as_ref().map(|v| v.len()).unwrap_or(0);
            inv_slots += n;
            if n > max_inv {
                max_inv = n;
                max_inv_id = id as i32;
            }
        }
        let inv_bytes = inv_slots * 8 * 2; // type + number i32s
        eprintln!(
            "ifaces n={} occupied={} inv_slots={} max_inv={}@{} inv_bytes={} text_bytes={}",
            decode.len(),
            occupied,
            inv_slots,
            max_inv,
            max_inv_id,
            inv_bytes,
            text_bytes
        );
        assert!(
            inv_bytes < 8 * 1024 * 1024,
            "mut template inv arrays {inv_bytes} B would clone per Client"
        );
    }
}
