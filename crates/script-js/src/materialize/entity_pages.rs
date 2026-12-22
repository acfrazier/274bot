//! Private per-context pairing between materialized entity rows and native facts.

use crate::js_engine::{RootObj, Scope};
use crate::runtime::v8_runtime::Runtime;
use crate::scene::scene_query::{EntityCategory, EntityGeneration};
use std::cell::RefCell;
use std::rc::Rc;

/// The last successful public-row/native-fact pair for each scene category.
///
/// Only the exact materialized row objects and shared native page owners live
/// here. The mutable JavaScript arrays and
/// wrapper/query objects are not cached.
#[derive(Default)]
pub(crate) struct EntityPages {
    pub generation: EntityGeneration,
    pub npcs: Vec<RootObj>,
    pub locs: Vec<RootObj>,
    pub players: Vec<RootObj>,
    pub ground: Vec<RootObj>,
}

impl EntityPages {
    pub(super) fn rows(&self, category: EntityCategory) -> &[RootObj] {
        match category {
            EntityCategory::Npcs => &self.npcs,
            EntityCategory::Players => &self.players,
            EntityCategory::Locs => &self.locs,
            EntityCategory::Ground => &self.ground,
        }
    }
}

/// Stage the changed entity categories until the whole snapshot is published.
#[derive(Default)]
pub(crate) struct StagedEntityPages {
    pub(crate) generation: Option<EntityGeneration>,
    pub(crate) npcs: Option<Vec<RootObj>>,
    pub(crate) locs: Option<Vec<RootObj>>,
    pub(crate) players: Option<Vec<RootObj>>,
    pub(crate) ground: Option<Vec<RootObj>>,
    pub(crate) self_slot: Option<i32>,
}

impl StagedEntityPages {
    /// Publish every changed row/fact pair together after snapshot success.
    pub(crate) fn commit(self, state: &Rc<RefCell<EntityPages>>) {
        let Self {
            generation,
            npcs,
            locs,
            players,
            ground,
            self_slot,
        } = self;
        if generation.is_none()
            && npcs.is_none()
            && locs.is_none()
            && players.is_none()
            && ground.is_none()
            && self_slot.is_none()
        {
            return;
        }

        let generation = generation
            .expect("entity page or local-origin updates capture their posting generation");
        let here = generation.here;
        let EntityGeneration {
            npcs: native_npcs,
            locs: native_locs,
            players: native_players,
            ground: native_ground,
            ..
        } = generation;

        let mut retired = EntityPages::default();
        {
            let mut current = state.borrow_mut();
            if let Some(next) = npcs {
                retired.npcs = std::mem::replace(&mut current.npcs, next);
                retired.generation.npcs =
                    std::mem::replace(&mut current.generation.npcs, native_npcs);
            }
            if let Some(next) = locs {
                retired.locs = std::mem::replace(&mut current.locs, next);
                retired.generation.locs =
                    std::mem::replace(&mut current.generation.locs, native_locs);
            }
            if let Some(next) = players {
                retired.players = std::mem::replace(&mut current.players, next);
                retired.generation.players =
                    std::mem::replace(&mut current.generation.players, native_players);
            }
            if let Some(next) = ground {
                retired.ground = std::mem::replace(&mut current.ground, next);
                retired.generation.ground =
                    std::mem::replace(&mut current.generation.ground, native_ground);
            }
            if let Some(next) = self_slot {
                retired.generation.self_slot =
                    std::mem::replace(&mut current.generation.self_slot, next);
            }
            current.generation.here = here;
        }
        drop(retired);
    }
}

/// Install an empty native mapping in this context's private slot.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    if runtime.set_slot(Rc::new(RefCell::new(EntityPages::default()))) {
        Ok(())
    } else {
        Err("entity page mapping already installed".into())
    }
}

/// Read the private mapping slot without exposing it to JavaScript.
pub(crate) fn state(scope: &Scope<'_>) -> Option<Rc<RefCell<EntityPages>>> {
    crate::runtime::v8_runtime::slot::<RefCell<EntityPages>>(scope)
}

/// Ensure standalone Runtime materialization has a mapping.
pub(crate) fn ensure(runtime: &mut Runtime) -> Result<(), String> {
    if runtime.slot::<RefCell<EntityPages>>().is_some() {
        return Ok(());
    }
    install(runtime)
}

/// Clear all row roots and native owners while the context is still alive.
pub(crate) fn reset(runtime: &mut Runtime) {
    let Some(state) = runtime.slot::<RefCell<EntityPages>>() else {
        return;
    };
    let retired = {
        let mut current = state.borrow_mut();
        std::mem::take(&mut *current)
    };
    drop(retired);
}
