//! Read-only model references of the process-wide client config cache.
//!
//! The viewport and the inventory grid draw feature-edge wireframes of the
//! cache's models. They need to know which model ids an NPC, a loc shape or
//! an item uses, and nothing else: this handle answers that from the same
//! cache the running clients decoded, so a reader never loads a second copy
//! of the config tables. The handle is a reference count on the cache; it
//! mutates nothing.

use std::sync::Arc;

use client::config::Cache;
use client::dash3d::LocShape;

use super::client_adapter_cache::shared_cache;

/// Model ids carry a mirror flag above the low 16 bits.
const MODEL_MASK: i32 = 0xffff;
/// Stack variants and note templates nest at most this deep.
const MAX_HOPS: usize = 4;

/// A read-only view of the config cache's model references.
#[derive(Clone)]
pub struct ConfigModels(Arc<Cache>);

/// The shared config cache, `None` until a client has published one.
pub fn config_models() -> Option<ConfigModels> {
    shared_cache().map(ConfigModels)
}

impl ConfigModels {
    /// The model ids of NPC type `id`; empty for an unknown or modelless type.
    pub fn npc_models(&self, id: usize) -> Vec<i32> {
        let models = self.0.npcs.get(id).and_then(|npc| npc.model.as_deref());
        models.map_or_else(Vec::new, masked)
    }

    /// The model ids loc type `id` shows in `shape`: the model its shape
    /// table pairs with `shape`, or, for a type without a shape table, every
    /// model of a centrepiece (shape 10). Empty when it has none.
    pub fn loc_models(&self, id: usize, shape: i32) -> Vec<i32> {
        let Some(loc) = self.0.locs.get(id) else {
            return Vec::new();
        };
        let Some(models) = loc.model.as_deref() else {
            return Vec::new();
        };
        match loc.shape.as_deref() {
            Some(shapes) => shapes
                .iter()
                .position(|&s| s == shape)
                .and_then(|index| models.get(index))
                .map_or_else(Vec::new, |&model| masked(&[model])),
            None if shape == LocShape::CENTREPIECE_STRAIGHT => masked(models),
            None => Vec::new(),
        }
    }

    /// The model item `id` shows at stack size `count`: the stack variant the
    /// count selects, and for a note the note template's model.
    pub fn obj_model(&self, id: usize, count: i32) -> Option<i32> {
        let mut id = id;
        let mut count = count;
        for _ in 0..MAX_HOPS {
            let obj = self.0.objs.get(id)?;
            if let Some(variant) = stack_variant(obj, count) {
                id = variant;
                count = 1;
                continue;
            }
            if obj.certtemplate >= 0 {
                id = obj.certtemplate as usize;
                count = 1;
                continue;
            }
            return (obj.model >= 0).then_some(obj.model & MODEL_MASK);
        }
        None
    }
}

fn masked(models: &[i32]) -> Vec<i32> {
    models
        .iter()
        .filter(|&&model| model >= 0)
        .map(|&model| model & MODEL_MASK)
        .collect()
}

/// The obj a stack of `count` shows as, per the client's count table.
fn stack_variant(obj: &client::config::ObjType, count: i32) -> Option<usize> {
    if count <= 1 {
        return None;
    }
    let (objs, counts) = (obj.countobj.as_deref()?, obj.countco.as_deref()?);
    let mut found = None;
    for (&variant, &threshold) in objs.iter().zip(counts).take(10) {
        if threshold != 0 && count >= i32::from(threshold) {
            found = Some(usize::from(variant));
        }
    }
    found
}

#[cfg(test)]
#[path = "config_models_tests.rs"]
mod tests;
