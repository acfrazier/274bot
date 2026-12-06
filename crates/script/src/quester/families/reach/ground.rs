use super::args::{ReachArgs, ReachKind};
use super::chat::saw_game_message;
use super::chooser::{Area, Avoid, AvoidKey, Pick};
use super::machine::Reach;
use crate::gatherer::WorkArea;
use crate::ground_take::FailureLedger;
use crate::native::{ActionContext, ActionError, HoldResume, NativeMachine};
use crate::reach_rules::flood::RouteStand;
use crate::reach_rules::{flood, Target};
use api::ground_take::{GroundKey, GroundRefusal, TakeOutcome, TakeSettlement};
use api::query::ReachQueryView;
use api::WorldTile;
use std::task::Poll;

/// Typed result projection of the same Reach machine for exact ground users.
/// Existing Reach callers retain their boolean success result.
pub struct GroundTake(Reach);

impl NativeMachine for GroundTake {
    type Args = ReachArgs;
    type Output = TakeOutcome;

    const RESUMES_AFTER_HOLD: bool = true;
    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if !matches!(args.kind, ReachKind::Ground { .. }) || args.target_tile.is_none() {
            return Err(ActionError::Unavailable(
                "ground Take requires an exact ID and tile".into(),
            ));
        }
        Reach::begin(args, cx).map(Self)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.0.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(self
                .0
                .ground_outcome
                .take()
                .unwrap_or(TakeOutcome::Cancelled))),
        }
    }

    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        self.0.resume_after_hold(cx)
    }
    fn cancel(&mut self) {
        self.0.cancel();
    }
}

impl GroundTake {
    pub(crate) fn prereq_allow(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<crate::native::PrereqAllow> {
        self.0.prereq_allow(cx)
    }
}

impl Reach {
    pub(super) fn poll_ground(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<bool, ActionError>> {
        if self.ground_attempt.is_none() {
            return Poll::Ready(Ok(false));
        }
        let ready = self.ground_ready(cx);
        if !ready {
            self.ground_outcome = Some(TakeOutcome::Cancelled);
            return Poll::Ready(Err(ActionError::Stale));
        }
        if let Some(poll) = self.bind_settlement(cx) {
            return poll;
        }
        self.settle_ground(cx, ready)
    }

    /// Whether the attempt's scene, run, zone, and build clip still hold.
    fn ground_ready(&self, cx: &ActionContext<'_>) -> bool {
        let Some(attempt) = self.ground_attempt.as_ref() else {
            return false;
        };
        let snapshot = cx.snapshot();
        !cx.entered_scene()
            && cx.run() == attempt.queued_at.run
            && snapshot.ground_items().is_some()
            && snapshot.local_player().is_some_and(|player| {
                ground_zone_live(
                    player.value.player.network,
                    attempt.map_base,
                    attempt.key.tile,
                )
            })
            && snapshot.world().is_some_and(|world| {
                (world.value.map_base_x, world.value.map_base_z) == attempt.map_base
            })
    }

    /// Bind the dispatch's settlement once its receipt arrives. `Some` ends
    /// the poll: pending without a receipt, or cancelled when refused.
    fn bind_settlement(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<bool, ActionError>>> {
        let attempt = self.ground_attempt.as_mut()?;
        if attempt.settlement.is_some() {
            return None;
        }
        let Some(receipt) = cx.interaction_receipt(self.request_id).copied() else {
            return Some(Poll::Pending);
        };
        if !receipt.accepted {
            self.ground_outcome = Some(TakeOutcome::Cancelled);
            return Some(Poll::Ready(Ok(false)));
        }
        self.chat_mark = receipt.chat_since;
        attempt.settlement = Some(TakeSettlement::new(
            attempt.key,
            attempt.baseline_pack,
            attempt.baseline_rows,
            receipt.evidence,
        ));
        None
    }

    /// Evaluate the bound settlement against the live pack and ground rows.
    fn settle_ground(
        &mut self,
        cx: &mut ActionContext<'_>,
        ready: bool,
    ) -> Poll<Result<bool, ActionError>> {
        let Some(attempt) = self.ground_attempt.as_mut() else {
            return Poll::Ready(Ok(false));
        };
        let key = attempt.key;
        let rows = ground_rows(cx, key);
        let outcome = attempt
            .settlement
            .as_mut()
            .expect("dispatch bound")
            .evaluate(cx.evidence(), ready, held_count(cx, key.id), rows);
        // Inventory wins even when a refusal or removal arrives in this drain.
        if let Some(TakeOutcome::Picked { .. }) = outcome {
            self.ground_outcome = outcome;
            return Poll::Ready(Ok(true));
        }
        if let Some(refusal) = ground_refusal(cx, self.chat_mark, attempt.key.id) {
            return Poll::Ready(Err(ActionError::GroundTake(refusal)));
        }
        match outcome {
            Some(outcome) => {
                self.ground_outcome = Some(outcome);
                Poll::Ready(Ok(false))
            }
            None => Poll::Pending,
        }
    }
}

/// The count of ground rows on the attempt's exact tile and ID.
fn ground_rows(cx: &ActionContext<'_>, key: GroundKey) -> Option<usize> {
    let snapshot = cx.snapshot();
    let rows = snapshot.ground_items()?;
    Some(
        rows.value
            .iter()
            .filter(|row| row.def.id == key.id && row.tile == key.tile)
            .count(),
    )
}

/// Ground items keep their historical twelve-tile player probe without an
/// anchor; an anchor owns the area otherwise.
pub fn ground_area(anchor: Option<WorldTile>, radius: i32) -> Area {
    Area::new(anchor, if anchor.is_some() { radius } else { 12 })
}

pub(super) fn selected_ground_area(
    cx: &ActionContext<'_>,
    anchor: Option<WorldTile>,
    radius: i32,
    target: Option<WorldTile>,
) -> Option<GroundArea> {
    if target.is_none() {
        return Some(GroundArea::Legacy(ground_area(anchor, radius)));
    }
    let anchor = match anchor {
        Some(anchor) => anchor,
        None => {
            let snapshot = cx.snapshot();
            let network = snapshot.local_player()?.value.player.network;
            network
        }
    };
    Some(GroundArea::Exact(WorkArea::at_start(
        anchor,
        u16::try_from(radius).ok()?,
    )))
}

/// Borrowed IDs and run exclusions. Single-ID callers keep their old policy.
#[derive(Clone, Copy)]
pub enum GroundIds<'a> {
    One(i32),
    /// At most 32 prepared IDs. A longer selection is rejected as a whole.
    Selected {
        ids: &'a [i32],
        /// Excluded positions in `ids`, stored without a per-run ID copy.
        excluded: u32,
        failures: Option<&'a FailureLedger>,
    },
}

impl From<i32> for GroundIds<'_> {
    fn from(id: i32) -> Self {
        Self::One(id)
    }
}

impl GroundIds<'_> {
    pub(super) fn allows(self, key: GroundKey, tick: u64) -> bool {
        match self {
            Self::One(id) => key.id == id,
            Self::Selected {
                ids,
                excluded,
                failures,
            } => {
                ids.len() <= u32::BITS as usize
                    && ids
                        .iter()
                        .position(|id| *id == key.id)
                        .is_some_and(|index| excluded & (1u32 << index) == 0)
                    && failures.is_none_or(|failures| failures.is_eligible(key, tick))
            }
        }
    }
}

/// Exact ground collection does not inherit the loc/NPC radius floor.
#[derive(Clone, Copy)]
pub enum GroundArea {
    Legacy(Area),
    Exact(WorkArea),
}

impl From<Area> for GroundArea {
    fn from(area: Area) -> Self {
        Self::Legacy(area)
    }
}

impl From<WorkArea> for GroundArea {
    fn from(area: WorkArea) -> Self {
        Self::Exact(area)
    }
}

/// The selected row and the legal stand already resolved by the posted flood.
#[derive(Debug, Clone, Copy)]
pub struct GroundChoice<'a> {
    pub item: &'a api::snapshot::GroundItemView,
    pub stand: Option<WorldTile>,
    pub steps: Option<u32>,
}

impl std::ops::Deref for GroundChoice<'_> {
    type Target = api::snapshot::GroundItemView;
    fn deref(&self) -> &Self::Target {
        self.item
    }
}

/// Whether a row lies in the player's active zones and the current build clip.
/// `map_base` is `(origin_zone - 6) * 8` in the 289 build area.
pub fn ground_zone_live(here: WorldTile, map_base: (i32, i32), tile: WorldTile) -> bool {
    let axis = |player: i32, base: i32, target: i32| {
        let player_zone = player.div_euclid(8);
        let origin_zone = base.div_euclid(8) + 6;
        let target_zone = target.div_euclid(8);
        (player_zone - 3..=player_zone + 3).contains(&target_zone)
            && (origin_zone - 6..=origin_zone + 6).contains(&target_zone)
    };
    tile.level == here.level && axis(here.x, map_base.0, tile.x) && axis(here.z, map_base.1, tile.z)
}

pub fn choose_ground<'a, 'ids>(
    cx: &'a ActionContext<'_>,
    ids: impl Into<GroundIds<'ids>>,
    tile: Option<WorldTile>,
    area: impl Into<GroundArea>,
    avoid: &Avoid,
) -> Pick<GroundChoice<'a>> {
    let snapshot = cx.snapshot();
    let Some(items) = snapshot.ground_items() else {
        return Pick::None;
    };
    let area = area.into();
    let here = snapshot
        .local_player()
        .map(|player| player.value.player.network);
    let view = flood::live(snapshot.reach().map(|reach| reach.value), here);
    let exact = matches!(area, GroundArea::Exact(_));
    let map_base = snapshot
        .world()
        .map(|world| (world.value.map_base_x, world.value.map_base_z));
    if exact && (view.is_none() || map_base.is_none()) {
        return Pick::None;
    }
    let scan = GroundScan {
        ids: ids.into(),
        tile,
        area,
        avoid,
        tick: cx.evidence().tick,
        here,
        map_base,
        view,
        exact,
    };
    let mut reachable = None;
    let mut unreachable = None;
    for item in items.value {
        let Some(row) = scan.row(item) else {
            continue;
        };
        let stand = row.stand;
        if let Some(steps) = stand.map(|stand| stand.steps).or_else(|| {
            (!exact && view.is_none()).then_some(u32::try_from(item.distance).unwrap_or(u32::MAX))
        }) {
            let rank = stand.map_or(0, |stand| stand.rank);
            let key = (steps, row.tie, if exact { 0 } else { rank }, row.identity);
            keep_best(&mut reachable, key, row.choice);
        } else if !exact {
            let key = (row.tie, item.distance, row.identity);
            keep_best(&mut unreachable, key, row.choice);
        }
    }
    match (reachable, unreachable) {
        (Some((_, choice)), _) if view.is_some() => Pick::Reachable(choice),
        (Some((_, choice)), _) => Pick::Unverified(choice),
        (None, Some((_, choice))) => Pick::Unreachable(choice),
        (None, None) => Pick::None,
    }
}

/// Record `value` under `key` when it is the first candidate or strictly
/// better (smaller) than the best so far.
fn keep_best<K: Ord, V>(best: &mut Option<(K, V)>, key: K, value: V) {
    if best.as_ref().is_none_or(|(best, _)| key < *best) {
        *best = Some((key, value));
    }
}

/// The facts one `choose_ground` scan shares across its rows.
struct GroundScan<'a> {
    ids: GroundIds<'a>,
    tile: Option<WorldTile>,
    area: GroundArea,
    avoid: &'a Avoid,
    tick: u64,
    here: Option<WorldTile>,
    map_base: Option<(i32, i32)>,
    view: Option<&'a ReachQueryView>,
    exact: bool,
}

/// A row that passed the scan's filters, with its ranking facts.
struct Row<'b> {
    choice: GroundChoice<'b>,
    stand: Option<RouteStand>,
    tie: i32,
    identity: (i32, i32, i32, i32),
}

impl GroundScan<'_> {
    /// The row as a candidate, or `None` when the ids, tile, avoid list, or
    /// area exclude it.
    fn row<'b>(&self, item: &'b api::snapshot::GroundItemView) -> Option<Row<'b>> {
        let key = GroundKey {
            id: item.def.id,
            tile: item.tile,
        };
        if !self.ids.allows(key, self.tick)
            || self.tile.is_some_and(|tile| item.tile != tile)
            || self.avoid.contains(AvoidKey::Ground(key))
            || self.avoid.contains(AvoidKey::Tile(item.tile))
        {
            return None;
        }
        let (contains, tie) = match self.area {
            GroundArea::Legacy(area) => (
                area.contains(item.tile, item.distance),
                area.tie_break(item.tile, item.distance),
            ),
            GroundArea::Exact(area) => (
                area.contains(item.tile)
                    && self
                        .here
                        .zip(self.map_base)
                        .is_some_and(|(here, base)| ground_zone_live(here, base, item.tile)),
                0,
            ),
        };
        if !contains {
            return None;
        }
        let stand = self
            .view
            .and_then(|view| Target::ground(item.tile).route_stand_in(view));
        Some(Row {
            choice: GroundChoice {
                item,
                stand: stand.map(|stand| stand.tile),
                steps: stand.map(|stand| stand.steps),
            },
            stand,
            tie,
            identity: if self.exact {
                (item.def.id, item.tile.level, item.tile.x, item.tile.z)
            } else {
                (0, 0, 0, 0)
            },
        })
    }
}

pub(super) fn held_count(cx: &ActionContext<'_>, id: i32) -> Option<i32> {
    Some(
        cx.snapshot()
            .inventory()?
            .value
            .iter()
            .filter(|item| item.def.id == id)
            .map(|item| item.count)
            .sum(),
    )
}

/// Content refusals are server lines newer than this dispatch's chat mark.
pub(super) fn ground_refusal(cx: &ActionContext<'_>, since: i32, id: i32) -> Option<GroundRefusal> {
    if saw_game_message(
        cx,
        since,
        "You don't have enough inventory space to hold that item.",
    ) {
        return Some(GroundRefusal::Capacity);
    }
    let message = match id {
        1419 => "You already have a scythe, you don't need another one.",
        1037 => "You don't need another set of bunny ears.",
        _ => return None,
    };
    saw_game_message(cx, since, message).then_some(GroundRefusal::AlreadyOwned { id })
}
