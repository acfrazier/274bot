//! Typed Path, compiler, colour-only runner, and the Quester card.
pub mod card;
pub mod choices;
pub mod compat_quests;
pub mod compile;
pub mod eligibility;
pub mod families;
pub mod gang;
pub mod handlers;
pub mod loadouts;
mod nav_coverage;
pub mod npc_pin;
pub mod pair;
pub mod path;
mod poison_stop;
pub mod prereq;
#[cfg(any(test, feature = "test-hooks"))]
pub mod probe;
pub mod progress;
pub mod provision;
pub mod queue;
pub mod registry;
pub mod runner;
pub mod schema;
pub mod select;
mod survival;
pub mod watchdog;

pub use card::CARD;
pub use runner::Quester;
pub use survival::FoodRoute;

/// Slot-owned run memory, using the same retention lifecycle as Gatherer.
/// Server quest evidence is reread after recreation; a local cursor is not
/// retained as progress. Operator Stop discards this cell, with any bank lease.
#[derive(Default)]
pub struct QuesterRetained {
    pub anchor: Option<api::WorldTile>,
    pub death_seq: Option<i32>,
    pub deaths: u16,
    pub completed: u16,
    /// The bank this run's provisioning opened and has not closed. An
    /// automatic restart reads it, so the new instance closes that bank before
    /// it reads the journal. The lease names its login session and bank
    /// generation, and a relog or another bank session voids it.
    pub bank_lease: Option<provision::BankLease>,
    /// The Underground Pass grid step's route and trap count for this run
    /// (`handlers::upass`). The route is stored in the player's `ibanmulti`
    /// varp, which the server never sends, and the runner drops the step for
    /// survival and builds it again: this cell keeps what the step learned
    /// (and that the 8-trap bound has been partly spent) across that. The
    /// account's saved route (`handlers::upass_store`, one SQLite knowledge
    /// fact) is the cross-run copy; operator Stop and completion discard this
    /// cell, and a new run reads the fact. Eight bytes.
    pub upass_grid: handlers::GridRun,
    /// The NPC the last `interact` or `use_on` click chose, with the scope it
    /// was chosen in ([`npc_pin`]). A repeated operation in the same scope
    /// (one sequence or the prelude of one Path, in one login session) keeps
    /// that NPC while it is the same instance (slot index, type, level and a
    /// tile near its last sighting), is in the scene, offers the operation,
    /// lies in the step's area and is reachable, instead of picking the
    /// nearest again (a Sheep Herder Prod moves its sheep, and three sheep of
    /// a kind stand together: `diseased_sheep.rs2:88`). The Quester clears it
    /// at every scope change, and admits it only in its own scope. Its
    /// 12 bytes grow this cell from 56 to 64 bytes, which uses the 8 bytes of
    /// headroom of the Gatherer exclusive-heap tripwire
    /// (`gatherer_exclusive_heap_stays_inside_the_measured_native_bound`).
    pub npc_pin: npc_pin::NpcPin,
}
