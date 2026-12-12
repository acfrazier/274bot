//! The planner's accumulated state and the verdict it finishes with.

use super::counts::looked;
use super::messages::block_message;
use super::require::DagCatalogs;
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

/// Most options one `require_any` call tries.
pub const MAX_SUPPLY_OPTIONS: usize = 48;

/// One acceptable supply. `need` is its own final held target.
#[derive(Debug, Clone)]
pub struct SupplyOption {
    pub need: Need,
}

impl Planner<'_> {
    /// Requires the cheapest of `options`, by planned ticks then coins.
    pub fn require_any(&mut self, options: &[SupplyOption]) -> Result<(), ActionError> {
        let world = self.world;
        let Some(catalogs) = DagCatalogs::of(world) else {
            return match options.first() {
                Some(first) => self.require(&first.need),
                None => Ok(()),
            };
        };
        let mut best_plan: Option<(usize, u32, i64)> = None;
        let mut best_refusal: Option<(usize, u8)> = None;
        for (index, option) in options.iter().take(MAX_SUPPLY_OPTIONS).enumerate() {
            let need = &option.need;
            if need.target <= 0 {
                continue;
            }
            match self.plan_dag_for(need.item, need, world, &catalogs) {
                Ok(dag::DagVerdict::Satisfied | dag::DagVerdict::NeedsBankScan) => {
                    return self.require(need);
                }
                Ok(dag::DagVerdict::Plan(plan)) => {
                    let key = (plan.est_ticks, plan.coin_reserve);
                    if best_plan.is_none_or(|(_, ticks, coins)| key < (ticks, coins)) {
                        best_plan = Some((index, key.0, key.1));
                    }
                }
                Err(reason) => {
                    let rank = refusal_rank(&reason);
                    if best_refusal.is_none_or(|(_, best)| rank > best) {
                        best_refusal = Some((index, rank));
                    }
                }
            }
        }
        match best_plan
            .map(|(index, _, _)| index)
            .or(best_refusal.map(|(index, _)| index))
        {
            Some(index) => self.require(&options[index].need),
            None => Ok(()),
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
        BlockReason::NoSpace { .. } => 2,
        _ => 1,
    }
}
