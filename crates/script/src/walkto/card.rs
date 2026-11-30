use crate::native::{
    CompiledCard, ConfigError, NativeTick, PrepareContext, PreparedConfig, RetainedMemory, Script,
    ScriptFailure, ScriptFlow, SettingsBag, StartError,
};
use crate::quester::prereq::walk::PrereqWalk;
use crate::{CompiledId, SettingDef};
use api::selected::RunKey;
use std::sync::Arc;
use std::task::Poll;

pub(crate) const CARD: CompiledCard = CompiledCard {
    id: CompiledId("WalkTo"),
    native_kind: crate::native::request::NativeKind::Walk,
    name: "WalkTo",
    description: "Internal continuation for a host-owned manual walk.",
    category: "Internal",
    schema_version: 1,
    reads_schema_versions: &[],
    schema,
    per_account_settings: &[],
    prepare,
    create,
    lifecycle: None,
};

fn schema() -> &'static [SettingDef] {
    &[]
}

fn prepare(
    _cx: &mut PrepareContext<'_>,
    revision: u64,
    settings: Arc<SettingsBag>,
) -> Result<Arc<PreparedConfig>, StartError> {
    Ok(PreparedConfig::new(
        CARD.id,
        CARD.schema_version,
        revision,
        settings,
        (),
    ))
}

fn create(
    run: RunKey,
    config: Arc<PreparedConfig>,
    retained: &mut RetainedMemory,
) -> Result<Box<dyn Script>, StartError> {
    if config.get::<()>().is_none() {
        return Err(StartError::Config(ConfigError::new(
            "",
            "config-identity",
            "not a prepared internal WalkTo card",
        )));
    }
    let handover = retained.take_walk_handover(run).ok_or_else(|| {
        StartError::Unavailable("manual WalkTo handover is missing for this run".into())
    })?;
    Ok(Box::new(WalkTo {
        walk: PrereqWalk::from_handover(handover),
        relocations: 0,
    }))
}

/// Walks again toward the manual goal after the server moved the player
/// (`WalkEnd::Relocated`); a third relocation in a row ends the walk with its
/// detail. A policy bound, like the Gatherer's approach replans.
const MAX_RELOCATION_REPLANS: u8 = 2;

struct WalkTo {
    walk: PrereqWalk,
    relocations: u8,
}

impl Script for WalkTo {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        match self.walk.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Ok(receipt)) if receipt.end == crate::native::WalkEnd::Arrived => {
                Ok(ScriptFlow::Complete)
            }
            Poll::Ready(Ok(receipt))
                if matches!(receipt.end, crate::native::WalkEnd::Relocated(_))
                    && self.relocations < MAX_RELOCATION_REPLANS
                    && self.walk.replan() =>
            {
                // The server moved the player: the goal is still the user's, the
                // route from the old position is not. Plan again from here.
                self.relocations += 1;
                Ok(ScriptFlow::Continue)
            }
            Poll::Ready(Ok(receipt)) => {
                let message = match receipt.refusal.as_ref() {
                    Some(crate::native::WalkRefusal::Prerequisite(refusal)) => {
                        format!("manual walk refused: {refusal:?}")
                    }
                    _ => receipt
                        .failure_detail()
                        .map(|detail| format!("manual walk failed: {detail}"))
                        .unwrap_or_else(|| format!("manual walk ended as {:?}", receipt.end)),
                };
                Ok(ScriptFlow::Blocked(ScriptFailure {
                    code: Arc::from("manual-walk-failed"),
                    message: message.into(),
                }))
            }
            Poll::Ready(Err(error)) => Ok(ScriptFlow::Blocked(ScriptFailure {
                code: Arc::from("manual-walk-failed"),
                message: format!("manual walk failed: {error:?}").into(),
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{HostEffect, WalkEnd, WalkRelocation};
    use crate::quester::families::tests::{post_walk_receipt, with_tick_without_selected};
    use api::snapshot::GameSnapshot;
    use api::WorldTile;

    fn relocated(from_x: i32) -> WalkEnd {
        let tile = |x| WorldTile {
            x,
            z: 2755,
            level: 0,
        };
        WalkEnd::Relocated(Arc::new(WalkRelocation {
            from: tile(from_x),
            at: tile(2773),
        }))
    }

    /// The newest walk request's id and target, if one is queued.
    fn last_walk(ledger: &Option<Box<crate::native::ledger::Ledger>>) -> Option<(u64, WorldTile)> {
        ledger.as_ref()?.outbox.iter().rev().find_map(|action| {
            let HostEffect::Walk(request) = &action.effect else {
                return None;
            };
            Some((action.request_id.get(), request.target))
        })
    }

    #[test]
    fn a_manual_walk_replans_after_a_relocation_and_ends_with_its_detail_after_two() {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let target = WorldTile {
            x: 2721,
            z: 2736,
            level: 0,
        };
        let walk = with_tick_without_selected(&snapshot, &mut ledger, 1, |tick| {
            let request =
                crate::quester::families::reach::walk_request(target, 0, None, tick.cx.evidence());
            PrereqWalk::begin(request, tick.actions, &mut tick.cx).expect("the walk begins")
        });
        let mut card = WalkTo {
            walk,
            relocations: 0,
        };
        let (mut previous, first_target) = last_walk(&ledger).expect("the first walk is queued");
        assert_eq!(first_target, target);
        for round in 1..=3u64 {
            let tick_no = round * 10;
            post_walk_receipt(&mut ledger, tick_no, relocated(2717 + round as i32), None);
            let flow = with_tick_without_selected(&snapshot, &mut ledger, tick_no, |tick| {
                card.tick(tick).unwrap()
            });
            if round <= u64::from(MAX_RELOCATION_REPLANS) {
                assert!(matches!(flow, ScriptFlow::Continue), "round {round}");
                // The next observed tick walks to the same goal from where the player is.
                with_tick_without_selected(&snapshot, &mut ledger, tick_no + 1, |tick| {
                    assert!(matches!(card.tick(tick).unwrap(), ScriptFlow::Continue));
                });
                let (id, goal) = last_walk(&ledger).expect("a new walk is queued");
                assert_ne!(
                    id, previous,
                    "round {round}: a new request, not the old one"
                );
                assert_eq!(goal, target, "round {round}: the same goal");
                previous = id;
            } else {
                let ScriptFlow::Blocked(failure) = flow else {
                    panic!("the third relocation must end the walk");
                };
                assert_eq!(failure.code.as_ref(), "manual-walk-failed");
                assert!(
                    failure
                        .message
                        .contains("the server moved the player from (2720, 2755, 0)"),
                    "{}",
                    failure.message
                );
            }
        }
    }
}
