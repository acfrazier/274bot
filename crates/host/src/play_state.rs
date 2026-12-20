//! Cohesive groups of [`crate::Play`]'s internal state. `Play` owns one of
//! each; the fields are crate-visible so the `play_*` modules keep working
//! on them directly.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::SlotWake;
use client_adapter::config::{Cache, IfType, IfTypeMut};
use nav_planner::world::NavWorld;
use vault::Profile;

use crate::play_login::SlotArm;
use crate::script_runtime::{NavWall, ScriptWall};

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use crate::{catalog_core, paired_core};
use crate::{local_state, quest_pair, slot_bank_memory, WalkGlobals, WireCmd};

/// Immutable content shared by every slot: generated facts, the cache and
/// the interface tables built from it.
pub(crate) struct PlayWorldAssets {
    /// Generated facts only when the profile cache matches a checked-in asset.
    pub(crate) game_data: Option<Arc<api::game_data::SelectedGameData>>,
    /// Frozen roster resolved once from selected access placements and the
    /// bound walk surface; the selector and isolates share these exact rows.
    pub(crate) named_banks: Arc<api::named_banks::NamedBankFacts>,
    pub(crate) cache: Arc<Cache>,
    /// The shared obj-id → name table every script ctx resolves `has_item`
    /// against (built once from `cache.objs`).
    pub(crate) obj_names: Arc<api::obj_names::ObjNames>,
    pub(crate) ifaces: Arc<Vec<Option<Box<IfType>>>>,
    pub(crate) ifaces_mut_template: Arc<Vec<Option<Arc<IfTypeMut>>>>,
}

/// Per-slot worker bookkeeping: threads, control arms, vault credentials,
/// focus and wake ends.
pub(crate) struct PlaySlots {
    pub(crate) handles: HashMap<String, thread::JoinHandle<()>>,
    /// Stop-requested workers awaiting a non-blocking [`JoinHandle::is_finished`]
    /// reap. UI callers never join these while they are live.
    pub(crate) retiring: HashMap<String, thread::JoinHandle<()>>,
    pub(crate) spawned: HashSet<String>,
    pub(crate) arms: HashMap<String, Arc<SlotArm>>,
    /// Vault profiles keyed by username (a later spawn/reconnect looks up
    /// the password/uid here).
    pub(crate) profiles: HashMap<String, Profile>,
    /// The slot the panel currently samples (the old channel head). Pure
    /// bookkeeping: every slot is a full `Client` on its own thread.
    pub(crate) focused: Option<String>,
    /// Per-slot control wake ends: [`SlotWake::wake`] kicks a parked slot
    /// thread (focus/draw/stop/spawn), which re-reads the shared state on
    /// its next tick. Inserted at spawn, removed after `stop_slot` joins.
    pub(crate) wakes: HashMap<String, SlotWake>,
}

/// Navigation world, per-uid nav bots and the walk permission state.
pub(crate) struct PlayNav {
    /// Per-uid nav cells: `ctx.walk` stores a route in the uid's bot and
    /// the slot pump polls `Traveller::follow` with it one step per
    /// player-info tick. One struct per bot on the pump — no per-bot nav
    /// thread. The wall serves only cold lifecycle lookup, insert and remove;
    /// each slot keeps its own cell and locks only that.
    pub(crate) navs: NavWall,
    /// One coherent global permission snapshot, shared by every slot admission.
    pub(crate) walk_globals: Arc<Mutex<WalkGlobals>>,
    /// The shared preferences the globals are read from at each admission,
    /// when a frontend bound them.
    pub(crate) walk_globals_store: Option<local_state::Preferences>,
    /// Host-scope nav world (collision + transport graph) baked from the
    /// pack at construction (see [`crate::default_pack_path`]); `None` when no
    /// pack loads, and `ctx.walk` then refuses to arm.
    pub(crate) world: Option<Arc<NavWorld>>,
    /// Shared wilderness rules from the loaded pack.
    #[cfg(feature = "js")]
    pub(crate) wilderness_rules: Arc<dyn script::surface::WildernessLevels>,
    /// Shared user preference; slot threads read it at the takeover fence.
    pub(crate) pause_script_on_manual_walk_abort: Arc<std::sync::atomic::AtomicBool>,
}

/// Compiled scripts and the per-slot queues and memories the slot threads
/// service alongside them.
pub(crate) struct PlayScripting {
    /// Per-slot compiled scripts: the slot threads drive `on_is_up` /
    /// `on_game_tick` on each drain, the panel arms them via the
    /// [`crate::Play::script_start`] family. Keyed by username (the identity the
    /// status rows and arms use).
    pub(crate) scripts: ScriptWall,
    /// The one team hub every slot of this `Play` rendezvous through.
    pub(crate) teams: Arc<script::team::TeamHub>,
    /// Shared friend-or-foe registry combining vault profiles and external friendly names.
    pub(crate) friendly: Arc<crate::friendly::FriendlyRegistry>,
    /// Feature-flagged pure-Rust recurrent GRU combat hub across slots.
    #[cfg(feature = "neural-combat")]
    pub(crate) neural_combat: Arc<crate::neural_combat::NeuralCombatHub>,
    /// Shared by operator and slot-thread starts; the copy scope owns its token.
    pub(crate) script_start_hold: Arc<Mutex<std::sync::Weak<String>>>,
    /// Same-process, same-world BroadcastChannel broker for paired parties.
    #[cfg(feature = "js")]
    pub(crate) channels: crate::script_channels::ChannelBroker,
    /// Per-slot cheat commands the panel queued; each slot thread runs
    /// `api::interact::cheat` on its own Driver and flushes the socket.
    pub(crate) cheats: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    /// Per-slot wire commands the TUI queued (chat Continue/Answer, WASD
    /// walk); each slot thread runs them through `Interactions` on its own
    /// Driver and flushes the socket.
    pub(crate) wires: Arc<Mutex<HashMap<String, VecDeque<WireCmd>>>>,
    /// Per-slot reasons the slot thread refused a queued target action or
    /// scene walk, newest last, for the operator view to show
    /// ([`crate::Play::take_wire_refusals`]).
    pub(crate) wire_refusals: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    /// One last-seen bank per account (design-bank-snapshot §1.2), keyed
    /// by the account's login identity ([`slot_bank_memory::memory_key`]),
    /// not the typed username the arms are keyed by: every spelling the
    /// client logs in as one account shares one memory, as it shares one
    /// hint file. The slot thread is the only writer; the map outlives a
    /// slot so a stop and respawn keeps the memory. The panel/TUI read it
    /// through [`crate::Play::bank_rows`].
    pub(crate) bank_memories: HashMap<String, slot_bank_memory::SharedBankMemory>,
}

/// Proof and test-harness handles; every one is dormant unless a caller
/// explicitly configures it.
pub(crate) struct PlayHarnesses {
    /// Dormant unless a visible catalog proof explicitly configures it.
    /// Slot threads feed it from the same snapshot publication used by scripts.
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub(crate) catalog_core: catalog_core::CoreWatch,
    /// Dormant unless a visible pair proof explicitly configures it.
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub(crate) paired_core: paired_core::PairWatch,
    pub(crate) quest_pairs: Arc<quest_pair::QuestPairCoordinator>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) file_scenario: Arc<std::sync::OnceLock<crate::scenario_luau::FileRun>>,
    #[cfg(feature = "render-test-hooks")]
    pub(crate) render_test_controls:
        HashMap<String, Arc<dyn crate::render_head::test_hooks::RenderTestControl>>,
}
