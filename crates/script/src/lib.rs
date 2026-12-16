//! Native script runner and shared gameplay state.
//!
//! The slot owns compiled scripts and drives external runtimes through
//! the `surface` contract.
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

/// Inventory-first acquisition shared by native consumers.
pub mod acquire;
pub(crate) mod acquire_dag_steps;
pub mod api_combat;
pub mod api_gather;
pub mod api_progress;
pub mod api_world;

/// Shared native bank selector and transfer machines.
pub mod bank;
/// The persisted per-account bank hint file (design-bank-snapshot §1.4).
pub mod bank_hints;
/// Native boost-potion descriptors, planning and sip selection.
pub mod boost_potions;
pub mod canvas;
pub mod card;
pub mod cast;
pub mod channel;
pub mod combat;
mod combat_session;
/// Quest records exposed to JS/catalog scripts from selected content and Quester v2 docs.
pub mod compat_quests;
/// Curated script site configuration and the hostile-attacker predicate.
pub mod content;
pub mod ctx;
/// Shared native dialogue continuation driver.
pub mod dialogue;

pub mod duel_arena;
pub mod economy;
/// Script-side Ent tile lookup over caller-supplied rows.
pub mod ent;
pub mod escape_runes;
/// Fishing gear buy-plan calculations over caller-owned pieces.
pub mod fishing_gear;

pub mod food_policy;
/// Route-measured poison-clock ticks for food sizing.
pub mod food_route;
/// Shield of Arrav gang evidence resolution.
pub mod gang;
/// Borrowed preset-location helpers for compiled and compatibility callers.
pub mod gather_locations;
/// Native gather-tool selection over the posted `api::gather_tools` rows.
pub mod gather_tools;
/// Native woodcutting and mining gatherer card.
pub mod gatherer;
/// Native anchored holiday-item collector.
pub mod grinch;
pub mod ground_take;
/// Surface-neutral hunting gameplay: the fight, lair, leave, key, cell and
/// bank steppers (fence F09) and the scene lens they read.
pub mod hunt;

pub mod identity;
pub mod interact;

pub mod isolated_env;

pub mod keep_list;

pub mod loadout_plan;
pub mod loadouts_store;
pub mod local_state;
pub mod manifest;
/// Shared gear, food, inventory juggling, and preflight planners for Quester v2 and scripts.
pub mod prep;
/// Questionable-style thin quest choreography engine backed by shared host capabilities.
pub mod quester_v2;

pub mod native;
pub mod native_bank;
pub mod native_equipment;
pub mod native_production;
pub mod native_shop;
#[cfg(feature = "neural-combat")]
pub mod neural_combat;
/// Compact per-scope NPC sighting pin shared by native reach.
pub mod npc_pin;
pub mod paint;
/// Reciprocal two-account pair coordination contract.
pub mod pair;
pub mod preparation;
/// Content-witnessed navigation prerequisite runner and action wrappers.
pub mod prereq;
/// Pure ranged supply predicate (`rangeSupplyEmpty`).
pub mod ranged;
/// Native reach/door/ground-take machines and approach recovery.
pub mod reach;
/// The reach capability: whether a loc, NPC or ground item can be operated from
/// here, where to stand, and the walk there; plus the posted-flood readers.
pub mod reach_rules;
pub mod registry;
pub(crate) mod source_pick;

pub mod settings_store;
pub mod shop_open;
pub mod sliding_puzzle;
pub mod slot;
/// Sealed external-script authority and shared server-ordered host input.
pub mod surface;
/// Pure condition derivation and survival arithmetic.
pub mod survival;
/// Surface-neutral task cores that surface step-machine hosts drive.
pub mod task;
pub mod team;
pub mod trade_screen;
/// Surface-neutral walk and travel gameplay: the `walkResilient` ladder,
/// `walkOpening`, `DirectNavigator`, `Traversal.walkTo` with the boat-fare
/// recovery, the tool-vendor walk and return-to-anchor (fence F09).
pub mod travel;
pub mod watchdog;
pub mod work_admission;

pub use card::{
    ItemOptionCandidate, ItemOptionSpec, RegistryCard, ScriptKind, ScriptSel, ScriptSource,
    SettingDef,
};
pub use ctx::{CompiledTick, DetectedRandom, FindOptions, RandomClaim, ScriptCtx};
pub use duel_arena::{duel_name, duel_partner_name};
pub use identity::{
    card_assignment, card_identity_id, card_identity_key, claim_legacy_overrides,
    combine_fingerprints, compiled_assignment, compiled_identity_key, file_identity,
    migrate_legacy_setting_value, migrate_overrides, missing_file_assignment, parse_source_kind,
    paths_match, raw_sha, source_kind, NOTHING_CHANGED_CATALOG, NOTHING_CHANGED_RELOAD,
};
pub use isolated_env::{bot_file, bot_home, rs2b0t_env, IsolatedEnv};

pub use loadouts_store::{
    copy_equipment_preserving_supplies, resolve_setting_options,
    resolve_setting_options_with_labels, unique_loadout_name, LoadoutsBacking, LoadoutsBaseline,
    LoadoutsSaveError, LoadoutsStore, ResolvedSettingOptions,
};
pub use registry::{compiled_card, compiled_cards, compiled_id, CompiledId};

pub use settings_store::{
    card_key, coerce_setting_value, format_setting_value, merge_bag, parameter_rows,
    setting_default_value, setting_visible, validate_saved_setting_value, SavedSettingValueError,
    SavedSettingValueErrorKind, CLUE_DUEL_PARTNER,
};
pub use slot::StartLoadError;
pub use slot::{
    CompiledDelivery, InteractionWait, RetirementTicket, RunState, ScriptLifecycleReceipt,
    ScriptTerminalState, SlotExecutionObservation, SlotExecutionRef, SlotScript, StartOutcome,
    StartPoll, StopAuthorization,
};
pub use watchdog::{
    ProgressWatchdog, RestartReason, ScriptProgress, Tile as WatchdogTile, WatchdogAction,
    WatchdogState, SKILL_SLOTS,
};

pub mod cake_stall;
pub mod clue;

pub mod dialogue_outcome;

pub mod melee_weapons;

/// Shared Make-X selection and count sequencing for runtime adapters.
pub mod production;
pub mod quest_journal;
