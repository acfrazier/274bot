//! Rust-native gathering for woodcutting, mining and fishing.
//!
//! Start, Site, Custom and bounded Auto use observed resource identity and content.
//! Power drops selected products; Bank mode deposits products and maintains
//! supplies from loaded bank observations. Death recovery verifies respawn,
//! reprovisioning, equipment, return and fresh yield; combat is not admitted.

mod area;
mod card;
mod drop;
pub(crate) mod gather;
pub(crate) mod oneop;
mod runner;
pub(crate) mod select;
pub mod settings;
pub mod status;
pub(crate) mod supply;
mod technique;
mod widen;

pub use area::{AreaMode, WorkArea};
pub use card::CARD;
/// The real disposal consumer, exposed only for production-drain integration tests.
#[cfg(feature = "test-hooks")]
pub use drop::{DropBatch, DropBatchArgs, DropEnd, DropResult, MAX_PROTECTED};
#[cfg(not(feature = "test-hooks"))]
pub(crate) use drop::{DropBatch, DropBatchArgs, MAX_PROTECTED};
pub use runner::Gatherer;
pub use settings::{GathererSettings, Skill};
/// Test-only view of the inventory rows Gatherer will deposit at a bank.
///
/// The host-play conservation gate uses this accessor so its "needed item"
/// boundary stays identical to the native Gatherer deposit policy.
#[cfg(feature = "test-hooks")]
pub fn test_bank_deposit_ids(
    config: &crate::native::PreparedConfig,
    snapshot: &api::snapshot::GameSnapshot,
) -> Option<std::sync::Arc<[i32]>> {
    let prepared = config.get::<std::sync::Arc<card::Prepared>>()?;
    let tool_id = supply::best_tool(
        prepared,
        snapshot.stats(),
        snapshot.inventory(),
        snapshot.equipment(),
    )
    .map_or(-1, |tool| tool.id);
    Some(supply::bank_deposit_ids(
        prepared,
        tool_id,
        snapshot.inventory(),
    ))
}

/// Live-proof admission check for the anchor published by the Site work area.
#[cfg(feature = "test-hooks")]
pub fn test_site_anchor_selected(
    config: &crate::native::PreparedConfig,
    anchor: api::snapshot::WorldTile,
) -> bool {
    let Some(prepared) = config.get::<std::sync::Arc<card::Prepared>>() else {
        return false;
    };
    let Some(site) = prepared.site() else {
        return false;
    };
    prepared.methods.iter().any(|&index| {
        method_offers_anchor(
            prepared,
            &prepared.catalog.methods()[index],
            &site.region,
            anchor,
        )
    })
}

/// Whether `method` has a usable observation spot at `anchor` inside `region`.
#[cfg(feature = "test-hooks")]
fn method_offers_anchor(
    prepared: &card::Prepared,
    method: &api::gather_methods::GatherMethod,
    region: &api::gather_methods::SceneRegionInput,
    anchor: WorldTile,
) -> bool {
    let Ok(mut spots) = prepared.catalog.spots(method, region) else {
        return false;
    };
    spots.any(|spot| {
        spot.origin == anchor && widen::usable_candidate(&prepared.catalog, method, spot, &[], 0)
    })
}

use api::snapshot::WorldTile;

/// Retained death recovery, polled one step per tick by `poll_recovery`:
/// `Pending { step: 1 }` waits for restored HP at the respawn square; 2
/// re-validates the pack; 3 admits a due supply trip; 4 waits for that trip and
/// goes back to step 3 once to reprovision, or moves on; 5 returns to the
/// resource area. `Proving` then requires a
/// fresh product and XP gain before the run returns to `Idle` and counts the
/// recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecoveryState {
    #[default]
    Idle,
    Pending {
        step: u8,
    },
    Proving,
}

/// Small slot-retained state that survives a watchdog recreation and a
/// reconnect, but is discarded when the operator stops the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatherRetained {
    pub anchor: Option<WorldTile>,
    pub start_tile: Option<WorldTile>,
    pub deaths: u8,
    pub recoveries: u8,
    pub death_seq: Option<i32>,
    pub recovery: RecoveryState,
    pub haul_since_death: bool,
    pub yielded: u32,
    pub deposited: u32,
    pub dropped: u32,
}

impl Default for GatherRetained {
    fn default() -> Self {
        Self {
            anchor: None,
            start_tile: None,
            deaths: 0,
            recoveries: 0,
            death_seq: None,
            recovery: RecoveryState::Idle,
            haul_since_death: false,
            yielded: 0,
            deposited: 0,
            dropped: 0,
        }
    }
}

impl GatherRetained {
    pub const fn is_fresh(&self) -> bool {
        self.anchor.is_none()
            && self.start_tile.is_none()
            && self.deaths == 0
            && self.recoveries == 0
            && self.death_seq.is_none()
            && matches!(self.recovery, RecoveryState::Idle)
            && !self.haul_since_death
            && self.yielded == 0
            && self.deposited == 0
            && self.dropped == 0
    }
}
