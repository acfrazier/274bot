//! The planner's accumulated state and the verdict it finishes with.

use super::counts::looked;
use super::messages::block_message;
use super::require::{DagCatalogs, DagOutcome};
use super::*;

/// Producer-side detail for status and incremental slot-fit decisions.
#[derive(Clone)]
pub struct NeedObservation {
    pub id: i32,
    pub item: Arc<str>,
    pub need: i32,
    pub pack: i32,
    pub bank: Option<i32>,
    pub index: u8,
}

/// Why an optional need finished below its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnmetCause {
    /// The selected bank has no stock remaining for this item.
    NoSupply,
    /// The pack had no free slot for it, so it was left out of the plan.
    NoRoom,
    /// The survival assessment could not be completed from observed facts.
    AssessmentUnavailable,
    /// The assessed survival bound exceeds the accepted threshold.
    SurvivalBound,
    /// An optional bank trip failed its outbound or required return check.
    NoReachableBank { detail: Arc<str> },
}

impl UnmetCause {
    pub const fn describe(&self) -> &'static str {
        match self {
            Self::NoSupply => "bank stock is below target",
            Self::NoRoom => "no free pack slot for it",
            Self::AssessmentUnavailable => "survival assessment unavailable",
            Self::SurvivalBound => "survival bound above 1%",
            Self::NoReachableBank { .. } => "no reachable bank for optional supplies",
        }
    }
}

impl std::fmt::Display for UnmetCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.describe())?;
        if let Self::NoReachableBank { detail } = self {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

/// An optional need that stays below its target while the plan still succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmetNeed {
    pub item: Arc<str>,
    pub need: i32,
    pub have: i32,
    pub cause: UnmetCause,
}

pub struct Planner<'a> {
    pub(super) counts: &'a dyn Counts,
    pub(super) data: Option<&'a SelectedGameData>,
    pub(super) world: WorldFacts<'a>,
    pub(super) plan: AcquirePlan,
    pub(super) first_withdrawal: Option<NeedObservation>,
    pub(super) scan: Option<NeedObservation>,
    pub(super) blocked: Option<NeedObservation>,
    pub(super) blocked_reason: Option<BlockReason>,
    pub(super) blocked_vendor_line: Option<Arc<str>>,
    pub(super) child: Option<NeedObservation>,
    pub(super) dag_detail: Option<NeedObservation>,
    pub(super) next_index: usize,
    pub(super) coin_reserve: i64,
    pub(super) unmet: Vec<UnmetNeed>,
}

impl<'a> Planner<'a> {
    pub fn new(counts: &'a dyn Counts, world: WorldFacts<'a>) -> Self {
        Self {
            counts,
            data: world.data,
            world,
            plan: AcquirePlan::empty(),
            first_withdrawal: None,
            scan: None,
            blocked: None,
            blocked_reason: None,
            blocked_vendor_line: None,
            child: None,
            dag_detail: None,
            next_index: 0,
            coin_reserve: 0,
            unmet: Vec::new(),
        }
    }

    /// Records an optional need that the caller left out of the plan.
    pub fn note_unmet(&mut self, unmet: UnmetNeed) {
        self.unmet.push(unmet);
    }
    /// Optional needs that stay below their target.
    pub fn unmet(&self) -> &[UnmetNeed] {
        &self.unmet
    }
    pub fn withdrawal_count(&self) -> usize {
        self.plan.withdrawal_count
    }
    pub fn first_withdrawal(&self) -> Option<&NeedObservation> {
        self.first_withdrawal.as_ref()
    }
    pub fn scan(&self) -> Option<&NeedObservation> {
        self.scan.as_ref()
    }
    pub fn child(&self) -> Option<u8> {
        self.plan.child
    }
    pub fn child_detail(&self) -> Option<&NeedObservation> {
        self.child.as_ref()
    }
    pub fn blocked(&self) -> Option<&NeedObservation> {
        self.blocked.as_ref()
    }
    pub fn blocked_reason(&self) -> Option<&BlockReason> {
        self.blocked_reason.as_ref()
    }
    pub fn dag(&self) -> Option<(&NeedObservation, &Arc<PlannedDag>)> {
        self.dag_detail.as_ref().zip(self.plan.dag.as_ref())
    }
    pub fn take_dag(&mut self) -> Option<(NeedObservation, Arc<PlannedDag>)> {
        Some((self.dag_detail.take()?, self.plan.dag.take()?))
    }
    pub fn withdrawals(&self) -> impl Iterator<Item = &Withdrawal> {
        self.plan.withdrawals[..self.plan.withdrawal_count]
            .iter()
            .flatten()
    }
    pub fn take_withdrawals(&mut self) -> Arc<[Withdrawal]> {
        self.plan.withdrawals[..self.plan.withdrawal_count]
            .iter_mut()
            .filter_map(Option::take)
            .collect::<Vec<_>>()
            .into()
    }

    pub fn verdict(self, deposit: Option<&DepositSpec>) -> AcquireVerdict {
        if !self.plan.scan {
            if let Some(detail) = self.blocked {
                let reason = self.blocked_reason.unwrap_or(BlockReason::SupplyMissing);
                let item = Arc::clone(&detail.item);
                let vendor_line = self
                    .blocked_vendor_line
                    .as_deref()
                    .unwrap_or("nobody sells it");
                let message = block_message(
                    &item,
                    &reason,
                    &self.plan.looked,
                    vendor_line,
                    std::time::SystemTime::now(),
                    0,
                );
                return AcquireVerdict::Blocked(AcquireBlock {
                    item,
                    need: detail.index,
                    reason,
                    looked: self.plan.looked,
                    message,
                });
            }
        }
        if self.plan.withdrawal_count == 0
            && self.plan.purchase_count == 0
            && self.plan.wear_count == 0
            && self.plan.dag.is_none()
            && !self.plan.scan
            && self.plan.child.is_none()
            && deposit.is_none()
        {
            AcquireVerdict::Satisfied
        } else {
            AcquireVerdict::Plan(self.plan)
        }
    }

    pub(super) fn record_block(
        &mut self,
        detail: NeedObservation,
        need: &Need,
        id: i32,
        reason: BlockReason,
        vendor_line: Option<Arc<str>>,
    ) {
        if self.blocked.is_none() {
            self.plan.looked = Looked {
                short_of_target: self.plan.looked.short_of_target,
                ..looked(self.counts, need, id)
            };
            self.blocked = Some(detail);
            self.blocked_reason = Some(reason);
            self.blocked_vendor_line = vendor_line;
        }
    }

    pub(super) fn note_short_target(&mut self) {
        self.plan.looked.short_of_target = self.plan.looked.short_of_target.saturating_add(1);
    }

    /// Marks the plan as needing a bank scan, keeping the first observation.
    pub(super) fn mark_scan(&mut self, detail: NeedObservation) {
        self.plan.scan = true;
        if self.scan.is_none() {
            self.scan = Some(detail);
        }
    }
}

/// Most options one `require_any` call tries. It exceeds the number of
/// ordinary foods in the selected content, so no real food is dropped.
pub const MAX_SUPPLY_OPTIONS: usize = 64;

/// One acceptable supply. `need` is its own final held target.
#[derive(Debug, Clone)]
pub struct SupplyOption {
    pub need: Need,
}

/// What one group of supply options came to.
enum Picked<'o> {
    /// An option the pack, the bank or a plan can serve. The planned verdict
    /// travels with it so the winner is not searched again.
    Viable(&'o SupplyOption, Option<DagOutcome>),
    /// Every option was refused; the most actionable refusal.
    Refused(&'o SupplyOption, DagOutcome, u8),
    Empty,
}

impl Planner<'_> {
    /// Requires the cheapest of `options`, by planned ticks then coins.
    pub fn require_any(&mut self, options: &[SupplyOption]) -> Result<(), ActionError> {
        self.require_first_viable(&[options])
    }

    /// Requires the cheapest viable option of the first group that has one. A
    /// later group is tried only when every earlier group was refused. When no
    /// group is viable the most actionable refusal of all is recorded.
    pub fn require_first_viable(&mut self, groups: &[&[SupplyOption]]) -> Result<(), ActionError> {
        let world = self.world;
        let Some(catalogs) = DagCatalogs::of(world) else {
            return match groups.iter().find_map(|options| options.first()) {
                Some(first) => self.require(&first.need),
                None => Ok(()),
            };
        };
        let mut refusal: Option<(&SupplyOption, DagOutcome, u8)> = None;
        for options in groups {
            match self.pick_viable(options, world, &catalogs) {
                Picked::Viable(option, planned) => {
                    return self.require_planned(&option.need, planned);
                }
                Picked::Refused(option, outcome, rank) => {
                    if refusal.as_ref().is_none_or(|(_, _, best)| rank > *best) {
                        refusal = Some((option, outcome, rank));
                    }
                }
                Picked::Empty => {}
            }
        }
        match refusal {
            Some((option, outcome, _)) => self.require_planned(&option.need, Some(outcome)),
            None => Ok(()),
        }
    }

    fn pick_viable<'o>(
        &self,
        options: &'o [SupplyOption],
        world: WorldFacts<'_>,
        catalogs: &DagCatalogs,
    ) -> Picked<'o> {
        let mut best_plan: Option<(&SupplyOption, dag::DagPlan)> = None;
        let mut best_refusal: Option<(&SupplyOption, BlockReason, u8)> = None;
        for option in options.iter().take(MAX_SUPPLY_OPTIONS) {
            let need = &option.need;
            if need.target <= 0 {
                continue;
            }
            match self.plan_dag_for(need.item, need, world, catalogs) {
                Ok(verdict @ (dag::DagVerdict::Satisfied | dag::DagVerdict::NeedsBankScan)) => {
                    return Picked::Viable(option, Some(Ok(verdict)));
                }
                Ok(dag::DagVerdict::Plan(plan)) => {
                    let wins = best_plan.as_ref().is_none_or(|(_, held)| {
                        (plan.est_ticks, plan.coin_reserve) < (held.est_ticks, held.coin_reserve)
                    });
                    if wins {
                        best_plan = Some((option, plan));
                    }
                }
                Err(reason) => {
                    let rank = refusal_rank(&reason);
                    if best_refusal
                        .as_ref()
                        .is_none_or(|(_, _, best)| rank > *best)
                    {
                        best_refusal = Some((option, reason, rank));
                    }
                }
            }
        }
        if let Some((option, plan)) = best_plan {
            return Picked::Viable(option, Some(Ok(dag::DagVerdict::Plan(plan))));
        }
        match best_refusal {
            Some((option, reason, rank)) => Picked::Refused(option, Err(reason), rank),
            None => Picked::Empty,
        }
    }
}

/// How actionable a refusal is: a gap the player can close outranks a bare
/// absence of supply.
fn refusal_rank(reason: &BlockReason) -> u8 {
    match reason {
        BlockReason::TooFewCoins { .. } => 6,
        BlockReason::MissingSkill { .. } => 5,
        BlockReason::MissingQuest { .. } => 4,
        BlockReason::MembersOnlyItem { .. } => 3,
        BlockReason::WildernessDisabled { .. } => 3,
        BlockReason::NoSpace { .. } => 2,
        _ => 1,
    }
}
