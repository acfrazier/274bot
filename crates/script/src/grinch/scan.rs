//! The Grinch scan: start a reach to the nearest selected item, return to the
//! anchor, or wait there for items to appear.

use super::*;
use crate::gatherer::WorkArea;
use crate::prereq::reach::PrereqGroundTake;
use crate::reach::{choose_ground, Avoid, GroundIds, ReachArgs, ReachKind};

impl Grinch {
    pub(super) fn scan(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
    ) -> Result<(), ScriptFailure> {
        if self.bank_required || watch.free_slots == 0 {
            return self.start_bank(tick);
        }
        if self.return_recovery.is_some() {
            self.phase = Phase::Return(None);
            self.set_status(NativePhase::Working, "returning to start");
            return Ok(());
        }
        let anchor = self.anchor.expect("scan follows ready anchor capture");
        if let Some((key, name)) = self.nearest_selected(tick, anchor) {
            return self.start_take(tick, anchor, key, name);
        }
        if watch.here != anchor {
            self.return_recovery = Some(Box::default());
            self.phase = Phase::Return(None);
            self.set_status(NativePhase::Working, "returning to start");
        } else {
            self.wait_for_items(tick, watch);
        }
        Ok(())
    }

    /// The nearest selected item the anchor's work area can reach, with its
    /// take key and display name.
    fn nearest_selected(
        &self,
        tick: &NativeTick<'_>,
        anchor: WorldTile,
    ) -> Option<(GroundKey, Arc<str>)> {
        choose_ground(
            &tick.cx,
            GroundIds::Selected {
                ids: &self.prepared.ids,
                excluded: self.excluded,
                failures: Some(&self.failures),
            },
            None,
            WorkArea::at_start(anchor, self.prepared.radius),
            &Avoid::default(),
        )
        .reachable()
        .map(|choice| {
            (
                GroundKey {
                    id: choice.def.id,
                    tile: choice.tile,
                },
                Arc::<str>::from(
                    choice
                        .def
                        .name
                        .as_deref()
                        .unwrap_or(item_label(choice.def.id)),
                ),
            )
        })
    }

    /// Begin the reach to a selected item. When this tick has no budget left,
    /// the scan stays in place and selects again on the next tick.
    fn start_take(
        &mut self,
        tick: &mut NativeTick<'_>,
        anchor: WorldTile,
        key: GroundKey,
        name: Arc<str>,
    ) -> Result<(), ScriptFailure> {
        if !tick.cx.may_continue_this_tick() {
            return Ok(());
        }
        let args = ReachArgs {
            kind: ReachKind::Ground {
                id: key.id,
                obj: name,
            },
            op: Arc::from("Take"),
            anchor: Some(anchor),
            radius: i32::from(self.prepared.radius),
            wait_if_missing: false,
            target_tile: Some(key.tile),
            reachable_only: true,
            approach: Default::default(),
        };
        let handle = match PrereqGroundTake::begin(args, tick.actions, &mut tick.cx) {
            Ok(handle) => handle,
            Err(ActionError::BudgetExhausted) => return Ok(()),
            Err(error) => return Err(self.action_failure(error)),
        };
        self.target = Arc::from(item_label(key.id));
        self.dirty = true;
        self.phase = Phase::Take {
            key,
            handle: Box::new(handle),
        };
        self.set_status(
            NativePhase::Working,
            &format!("collecting {}", item_label(key.id)),
        );
        Ok(())
    }

    /// Wait at the anchor until the watch changes or the failure ledger's next
    /// expiry passes, then check the items again.
    fn wait_for_items(&mut self, tick: &NativeTick<'_>, watch: Watch) {
        self.clear_target();
        self.phase = Phase::Idle(watch, self.failures.next_expiry(tick.cx.evidence().tick));
        self.set_status(
            NativePhase::Waiting,
            &format!("waiting for items, r={}", self.prepared.radius),
        );
    }
}
