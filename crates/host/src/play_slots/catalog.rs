#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use api::snapshot::GameSnapshot;

use crate::RandomStatus;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use crate::{catalog_core, paired_core};

pub(super) fn active_guardian_event_name(status: &RandomStatus) -> Option<&str> {
    status
        .name
        .as_deref()
        .filter(|_| status.ours || status.handling)
}

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
/// Compact prior-frame guardian fact for catalog proof. The observe hook
/// receives last frame's `client_frame` `RandomStatus`.
pub(super) fn bounded_guardian_fact(status: &RandomStatus) -> catalog_core::BoundedGuardian {
    catalog_core::BoundedGuardian {
        kind: status.kind.map(|kind| {
            match kind {
                api::random::RandomKind::Dialog => "dialog",
                api::random::RandomKind::Pick => "pick",
                api::random::RandomKind::Evade => "evade",
                api::random::RandomKind::Maze => "maze",
                api::random::RandomKind::Mime => "mime",
                api::random::RandomKind::Box => "box",
                api::random::RandomKind::Lamp => "lamp",
                api::random::RandomKind::Hazard => "hazard",
                api::random::RandomKind::LostTool => "lost_tool",
                api::random::RandomKind::LostGear => "lost_gear",
            }
            .to_string()
        }),
        name: status.name.clone(),
        ours: status.ours,
        hold: status.hold,
    }
}

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
/// One slot frame's identity and snapshot for the catalog/paired observers.
pub(super) struct SlotObserve<'a> {
    pub(super) account: &'a str,
    pub(super) snapshot: &'a GameSnapshot,
    pub(super) names: &'a api::obj_names::ObjNames,
    pub(super) session_boundary: bool,
}

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
/// Catalog/paired observer hook shared by the slot pump. Lifecycle and guardian
/// facts are produced only while the catalog watch is configured; paired
/// snapshot conversion runs only while the pair watch is configured.
pub(super) fn observe_slot_catalog_and_paired(
    catalog: &catalog_core::CoreWatch,
    paired: &paired_core::PairWatch,
    observe: SlotObserve<'_>,
    lifecycle_receipt: impl FnOnce() -> Option<script::ScriptLifecycleReceipt>,
    guardian_fact: impl FnOnce() -> catalog_core::BoundedGuardian,
    inspect: Option<catalog_core::RouteInspectPublished>,
) {
    let SlotObserve {
        account,
        snapshot,
        names,
        session_boundary,
    } = observe;
    if catalog.configured() {
        let script_lifecycle = lifecycle_receipt();
        let guardian = if session_boundary {
            catalog_core::BoundedGuardian::default()
        } else {
            guardian_fact()
        };
        catalog.observe_snapshot_with_lifecycle(
            account,
            snapshot,
            names,
            catalog_core::SlotFacts {
                lifecycle: script_lifecycle,
                guardian,
                inspect,
            },
            session_boundary,
        );
    }
    if paired.configured() {
        paired.observe_snapshot(account, snapshot, session_boundary);
    }
}

/// Whether this frame's bot counts toward the host capacity warning.
pub(super) fn capacity_service_class(
    parked: bool,
    frame: crate::script_runtime::ScriptFrame,
) -> crate::ServiceClass {
    if parked {
        crate::ServiceClass::Parked
    } else if frame.state == Some(script::RunState::Paused) {
        crate::ServiceClass::Paused
    } else if frame.frozen || frame.state == Some(script::RunState::Stopping) {
        crate::ServiceClass::Suspended
    } else if frame.no_game_packets {
        crate::ServiceClass::Quiet
    } else {
        crate::ServiceClass::Active
    }
}
