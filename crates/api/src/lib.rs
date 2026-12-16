//! Kernel API: snapshot families, queries, interact/settle, ClientProt.
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

pub use domain::{
    lookup_key, to_raw_username, to_userhash, CheatAdmission, CheatRefusal, CheatSend, ClientGens,
    ClientRevision, CollisionFlag, JavaKeyCode, MiniMenuAction, Skill, Transport, APPLET_H,
    APPLET_W,
};
pub use obj_names::{ItemDefView, LocDefView, LocDefs, ObjNames};
pub use query::contains_ignore_ascii_case;
pub use random::{DetectedRandom, RandomClaim, RandomKind};
pub use snapshot::{LocalTile, WorldTile};

pub mod bank_memory;
pub mod build_info;
pub mod combination_lock;
pub mod condition;
pub mod content;
pub mod cook_locations;
pub mod crossing_dialogue;
pub mod debug_commands;
pub mod domain;
pub mod ent;
mod family_cache;
pub mod fishing_gear;
pub mod game_data;
pub mod gather_methods;
pub mod gather_tools;
pub mod hostlog;
pub mod identity;
pub mod interact;
pub mod json;
pub mod lifecycle;
pub mod line_of_sight;
pub mod loadout;
pub mod local_state;
pub mod named_banks;
pub mod native_input;
pub mod obj_names;
pub mod prayer;
pub mod prereq_knowledge;
pub mod prereq_steps;
pub mod process_condition;
pub mod prot;
pub mod query;
pub mod quest_facts;
pub mod quest_progress;
pub mod random;
pub mod recipes;
pub mod run_policy;
pub mod script_contract;
pub mod selected;
pub mod service_pick;
pub mod settle;
pub mod shop_facts;
pub mod snapshot;
pub mod spell_requirements;
pub mod stock;
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    expect(
        clippy::disallowed_macros,
        reason = "hosted-skip notices from test fixtures go to stderr, as libtest output does"
    )
)]
pub mod test_support;
pub mod tick_health;
pub mod work;
