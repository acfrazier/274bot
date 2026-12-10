//! The `use_on` run's target choice for one round, and the approach walk that reaches it.

use super::approach::{begin_approach_walk, begin_wall_approach_walk, loc_needs_approach};
use super::common::yielded;
use super::reach;
use super::use_on_run::UseOnRun;
use super::use_on_step::SelectedUseOnTarget;
use crate::native::ActionError;
use crate::quester::compile::{StepContext, StepOutcome};
use crate::quester::prereq::walk::PrereqWalk;
use crate::reach_rules::{Approach, Serve, Target};
use api::WorldTile;
use std::task::Poll;

impl UseOnRun {
    pub(super) fn resolve_use_on_target(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        avoid: &reach::Avoid,
    ) -> Result<SelectedUseOnTarget, Poll<Result<StepOutcome, ActionError>>> {
        match self.kind.as_ref() {
            "loc" => self.resolve_loc_target(cx, avoid),
            "npc" => self.resolve_npc_target(cx, avoid),
            "obj" => self.resolve_ground_target(cx, avoid),
            _ => self.resolve_inventory_target(cx),
        }
    }

    /// The loc a round targets: the chooser's pick, served from range or from a stand.
    fn resolve_loc_target(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        avoid: &reach::Avoid,
    ) -> Result<SelectedUseOnTarget, Poll<Result<StepOutcome, ActionError>>> {
        let pick = reach::choose_loc(
            &cx.tick.cx,
            reach::LocQuery {
                id: Some(self.target_id),
                name: None,
                op: None,
                target_tile: self.target_tile,
            },
            self.area(),
            avoid,
        );
        let Some(loc) = pick.any() else {
            return Err(Poll::Pending);
        };
        let tile = loc.tile;
        let serve = Serve::of(self.approach, !matches!(pick, reach::Pick::Unreachable(_)));
        let target = Target::loc(loc);
        if matches!(serve, Serve::Range(_)) {
            self.target_tile = Some(tile);
            if let Some(approach) = target.walk(cx.tick.cx.snapshot(), serve, cx.required_after) {
                if self.tile.is_some() && !self.anchored_stand_arrived {
                    self.deadline = None;
                }
                self.wall_fallback_tile = None;
                let begun = begin_approach_walk(&mut self.recovery, approach.request, cx);
                return Err(self.begun_walk(begun, None));
            }
            self.anchored_stand_arrived |= self.tile.is_some();
            self.approach_dispatched = target.ready(cx.tick.cx.snapshot(), serve);
        } else if self.tile.is_some()
            || self.target_tile.is_some()
            || crate::reach_rules::loc_walk_id(loc).is_some()
        {
            self.target_tile = Some(tile);
            let (stand, operable) =
                self.loc_stand(cx, loc, serve, !matches!(pick, reach::Pick::Unreachable(_)));
            self.begin_stand(cx, stand, operable)?;
        }
        Ok(SelectedUseOnTarget {
            tile,
            index: None,
            target_item_slot: None,
            target_name: self.target_name.as_deref().map(str::to_owned),
            dispatched: None,
        })
    }

    fn loc_stand(
        &self,
        cx: &StepContext<'_, '_>,
        loc: &api::snapshot::LocView,
        serve: Serve,
        reachable: bool,
    ) -> (Option<Approach>, bool) {
        let wall_decor = self.wall_decor_stand(cx, loc);
        let stand = wall_decor
            .clone()
            .or_else(|| self.stand_walk(cx, loc, serve, reachable));
        let operable = wall_decor.is_none() && Target::loc(loc).operable(cx.tick.cx.snapshot());
        (stand, operable)
    }
    /// Engine `ReachStrategy.reachWallDecor1` (`ReachStrategy.ts:254-280`): straight wall
    /// decorations (shapes 4 and 5, such as `garlicpipe` at `m41_53.jm2:4815`) are only operable
    /// from their own origin tile, not from an adjacent tile.
    fn wall_decor_stand(
        &self,
        cx: &StepContext<'_, '_>,
        loc: &api::snapshot::LocView,
    ) -> Option<Approach> {
        if loc.layer != api::snapshot::LocLayer::WallDecoration || !matches!(loc.shape, 4 | 5) {
            return None;
        }
        let here = cx.tick.cx.snapshot().here()?.value;
        if here == loc.tile {
            return None;
        }
        let mut request = reach::walk_request(loc.tile, 0, None, cx.required_after);
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        Some(Approach {
            request,
            wall_fallback: None,
            steps: None,
        })
    }

    /// The approach a loc needs before it is operable from here, when it is not yet.
    fn stand_walk(
        &self,
        cx: &StepContext<'_, '_>,
        loc: &api::snapshot::LocView,
        serve: Serve,
        reachable: bool,
    ) -> Option<Approach> {
        loc_needs_approach(&cx.tick.cx, loc, reachable, self.settle_duration)
            .then(|| Target::loc(loc).walk(cx.tick.cx.snapshot(), serve, cx.required_after))
            .flatten()
    }
    /// Starts the stand a loc needs, when one is needed; otherwise the loc is operable from here
    /// and the round goes on.
    fn begin_stand(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        stand: Option<Approach>,
        operable: bool,
    ) -> Result<(), Poll<Result<StepOutcome, ActionError>>> {
        let Some(approach) = stand else {
            self.wall_fallback_tile = None;
            self.anchored_stand_arrived |= self.tile.is_some() && operable;
            return Ok(());
        };
        if self.tile.is_some() && !self.anchored_stand_arrived {
            self.deadline = None;
        }
        self.wall_fallback_tile = approach.wall_fallback;
        let begun = begin_wall_approach_walk(
            &mut self.recovery,
            approach.request,
            approach.wall_fallback,
            cx,
        );
        Err(self.begun_walk(begun, None))
    }

    /// The NPC a round targets: a reachable or verified pick is used where it stands; an
    /// unreachable one is approached, and the walk is re-checked every tick.
    fn resolve_npc_target(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        avoid: &reach::Avoid,
    ) -> Result<SelectedUseOnTarget, Poll<Result<StepOutcome, ActionError>>> {
        let (npc, reachable) = match self.choose_npc(&cx.tick.cx, avoid) {
            reach::Pick::Reachable(npc) | reach::Pick::Unverified(npc) => (npc, true),
            reach::Pick::Unreachable(npc) => (npc, false),
            reach::Pick::None => return Err(Poll::Pending),
        };
        let (npc_tile, npc_index) = (npc.network, npc.index);
        if self.approach.applies(reachable) {
            let target = Target::npc(npc);
            if let Some(request) = target.range_walk(
                cx.tick.cx.snapshot(),
                self.approach.range(),
                cx.required_after,
            ) {
                self.wall_fallback_tile = None;
                let begun = begin_approach_walk(&mut self.recovery, request, cx);
                return Err(self.begun_walk(begun, None));
            }
            self.approach_dispatched = true;
        } else if !reachable {
            self.wall_fallback_tile = None;
            let request = reach::walk_request(npc_tile, 1, None, cx.required_after);
            let begun = begin_approach_walk(&mut self.recovery, request, cx);
            return Err(self.begun_walk(begun, Some((npc_index, npc_tile))));
        }
        let target_name = if self.npc_ids.is_some() {
            npc.name.as_deref()
        } else {
            self.target_name.as_deref()
        };
        Ok(SelectedUseOnTarget {
            tile: npc_tile,
            index: Some(npc_index as i32),
            target_item_slot: None,
            target_name: target_name.map(str::to_owned),
            dispatched: Some(reach::AvoidKey::Npc(npc_index)),
        })
    }

    /// The ground item a round targets: approached when it is out of reach, otherwise used where
    /// the player stands.
    fn resolve_ground_target(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        avoid: &reach::Avoid,
    ) -> Result<SelectedUseOnTarget, Poll<Result<StepOutcome, ActionError>>> {
        let (target, reachable) = match reach::choose_ground(
            &cx.tick.cx,
            self.target_id,
            self.target_tile,
            self.area(),
            avoid,
        ) {
            reach::Pick::Reachable(item) | reach::Pick::Unverified(item) => (item.tile, true),
            reach::Pick::Unreachable(item) => (item.tile, false),
            reach::Pick::None => return Err(Poll::Pending),
        };
        let ground = Target::ground(target);
        let serve = Serve::of(self.approach, reachable);
        if let Some(approach) = ground.walk(cx.tick.cx.snapshot(), serve, cx.required_after) {
            self.wall_fallback_tile = None;
            let begun = begin_approach_walk(&mut self.recovery, approach.request, cx);
            return Err(self.begun_walk(begun, None));
        }
        self.approach_dispatched =
            matches!(serve, Serve::Range(_)) && ground.ready(cx.tick.cx.snapshot(), serve);
        let dispatched = self
            .target_tile
            .is_none()
            .then_some(reach::AvoidKey::Tile(target));
        Ok(SelectedUseOnTarget {
            tile: target,
            index: None,
            target_item_slot: None,
            target_name: self.target_name.as_deref().map(str::to_owned),
            dispatched,
        })
    }

    /// The held inventory item a round targets: its observed slot.
    fn resolve_inventory_target(
        &self,
        cx: &StepContext<'_, '_>,
    ) -> Result<SelectedUseOnTarget, Poll<Result<StepOutcome, ActionError>>> {
        let Some(inventory) = cx.tick.cx.snapshot().inventory() else {
            return Err(Poll::Pending);
        };
        let Some(target) = inventory
            .value
            .iter()
            .find(|row| row.def.id == self.target_id)
        else {
            return Err(Poll::Pending);
        };
        Ok(SelectedUseOnTarget {
            tile: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            index: None,
            target_item_slot: Some(target.slot),
            target_name: self.target_name.as_deref().map(str::to_owned),
            dispatched: None,
        })
    }

    /// Keeps the approach walk a begun request started. A pending or failed begin ends the pass;
    /// a walk toward an unreachable NPC also records the chase.
    fn begun_walk(
        &mut self,
        begun: Poll<Result<PrereqWalk, ActionError>>,
        chase: Option<(usize, WorldTile)>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match yielded(begun) {
            Ok(handle) => {
                self.walk = Some(handle);
                self.chase = chase.or(self.chase);
                Poll::Pending
            }
            Err(poll) => poll,
        }
    }
}
