//! Per-need planning: presence, withdrawal, shop purchase, and the refusals
//! or scans a need leaves behind when it cannot be met.

use super::counts::{held, present, purchase_coins, worn};
use super::ids::{acceptable_ids, observation, tiered_shop_need};
use super::planner::{NeedObservation, Planner};
use super::quote::{minimum_shop_quote, shop_quote, vendor_line_for_purchase};
use super::tier::TierDecision;
use super::wield::should_wear;
use super::*;

/// One need after its presence and withdrawal are counted.
struct Settled<'n> {
    need: &'n Need,
    index: u8,
    id: i32,
    present: i32,
    worn: i32,
    take: i32,
    reach: i32,
    detail: NeedObservation,
}

/// The purchase inputs every shop branch shares.
struct Buying<'a> {
    vendor: &'a VendorChoice,
    coins: CoinPolicy,
    world: WorldFacts<'a>,
}

/// Coins that fell short of a purchase, as the block reason reports them.
#[derive(Clone, Copy)]
struct Shortfall {
    needed: i64,
    held: i32,
    banked: i32,
}

const DAG_SOURCES: SourceSet = SourceSet::GROUND.or(SourceSet::GATHER).or(SourceSet::CRAFT);

struct EmptyQuests;

impl dag::QuestProgress for EmptyQuests {
    fn complete(&self, _quest: &str) -> Option<bool> {
        None
    }
}

/// The recipe and gather catalogs a recipe-DAG plan reads.
pub(super) struct DagCatalogs {
    pub(super) recipes: Arc<api::recipes::RecipeCatalog>,
    pub(super) gather: Option<Arc<api::gather_methods::GatherCatalog>>,
}

impl DagCatalogs {
    /// The catalogs of `world`, or of its selected data when it names none.
    /// `None` when there is no selected data or it carries no recipes.
    pub(super) fn of(world: WorldFacts<'_>) -> Option<Self> {
        let data = world.data?;
        let recipes = world.recipes.cloned().or_else(|| data.try_recipes())?;
        let gather = world.gather.cloned().or_else(|| data.try_gathering());
        Some(Self { recipes, gather })
    }
}

/// A recipe-DAG verdict already computed for a need, so the planner installs
/// it instead of searching the same need again.
pub(super) type DagOutcome = Result<dag::DagVerdict, BlockReason>;

impl Planner<'_> {
    pub fn require(&mut self, need: &Need) -> Result<(), ActionError> {
        self.require_planned(need, None)
    }

    /// `require` with the recipe-DAG verdict of `need` already in hand.
    pub(super) fn require_planned(
        &mut self,
        need: &Need,
        planned: Option<DagOutcome>,
    ) -> Result<(), ActionError> {
        let world = self.world;
        if need.sources.intersects(DAG_SOURCES) {
            let coin_sources = SourceSet(need.sources.0 & SourceSet::PACK.or(SourceSet::BANK).0);
            self.require_with_purchase(
                need,
                &VendorChoice::Nearest,
                CoinPolicy::ForPurchase {
                    sources: coin_sources,
                },
                world,
                planned,
            )
        } else {
            self.require_with_purchase(need, &VendorChoice::None, CoinPolicy::None, world, None)
        }
    }

    pub(super) fn require_with_purchase(
        &mut self,
        need: &Need,
        vendor: &VendorChoice,
        coins: CoinPolicy,
        world: WorldFacts<'_>,
        planned: Option<DagOutcome>,
    ) -> Result<(), ActionError> {
        let index = u8::try_from(self.next_index)
            .map_err(|_| ActionError::Unavailable(Arc::from("acquisition has too many needs")))?;
        self.next_index += 1;
        if need.target <= 0 {
            return Ok(());
        }
        let existing = existing_id(self.counts, need);
        let tiered_purchase = existing.is_none() && tiered_shop_need(need);
        let id = existing.unwrap_or(need.item);
        let Some(settled) = self.settle_presence(need, id, index, world.data)? else {
            return Ok(());
        };
        if need.sources.contains(SourceSet::CHILD) {
            self.note_child(index, settled.detail);
            return Ok(());
        }
        if need.sources.intersects(DAG_SOURCES) {
            return self.require_dag(settled, world, planned);
        }
        if need.sources.contains(SourceSet::SHOP) {
            let buying = Buying {
                vendor,
                coins,
                world,
            };
            return self.require_shop(settled, &buying, tiered_purchase);
        }
        self.require_unbought(settled);
        Ok(())
    }

    fn require_dag(
        &mut self,
        s: Settled<'_>,
        world: WorldFacts<'_>,
        planned: Option<DagOutcome>,
    ) -> Result<(), ActionError> {
        if s.need.sources.contains(SourceSet::BANK)
            && self.counts.banked_origin() != Origin::Session
        {
            self.mark_scan(s.detail);
            return Ok(());
        }
        let Some(catalogs) = DagCatalogs::of(world) else {
            self.require_unbought(s);
            return Ok(());
        };
        let verdict = match planned {
            Some(verdict) => verdict,
            None => self.plan_dag_for(s.id, s.need, world, &catalogs),
        };
        match verdict {
            Ok(dag::DagVerdict::Satisfied) => Ok(()),
            Ok(dag::DagVerdict::NeedsBankScan) => {
                self.mark_scan(s.detail);
                Ok(())
            }
            Ok(dag::DagVerdict::Plan(dag_plan)) => {
                self.install_dag_plan(&s, world, catalogs.recipes, catalogs.gather, dag_plan)
            }
            Err(reason) => {
                self.settle_dag_refusal(s, reason);
                Ok(())
            }
        }
    }

    /// The recipe-DAG verdict for `need`, fetched as item `id`, over the
    /// catalogs of `world`.
    pub(super) fn plan_dag_for(
        &self,
        id: i32,
        need: &Need,
        world: WorldFacts<'_>,
        catalogs: &DagCatalogs,
    ) -> Result<dag::DagVerdict, BlockReason> {
        let Some(data) = world.data else {
            return Err(BlockReason::SupplyMissing);
        };
        let supply = dag::CatalogSupply {
            data,
            recipes: &catalogs.recipes,
            gather: catalogs.gather.as_deref(),
            allow_wilderness: world.allow_wilderness,
            wilderness: world.wilderness,
        };
        let skills = dag::StatLevels(world.stats);
        let empty_quests = EmptyQuests;
        let quests: &dyn dag::QuestProgress = match world.quests {
            Some(quests) => quests,
            None => &empty_quests,
        };
        let dag_world = dag::DagWorld {
            counts: self.counts,
            skills: &skills,
            quests,
            supply: &supply,
            recipes: &catalogs.recipes,
            members: world.members,
        };
        let dag_need = dag::DagNeed {
            item: id,
            target: need.target,
            sources: need.sources,
            protected_slots: world.protected_slots,
        };
        dag::plan_dag(&dag_need, &dag_world)
    }

    fn install_dag_plan(
        &mut self,
        s: &Settled<'_>,
        world: WorldFacts<'_>,
        recipes: Arc<api::recipes::RecipeCatalog>,
        gather: Option<Arc<api::gather_methods::GatherCatalog>>,
        dag_plan: dag::DagPlan,
    ) -> Result<(), ActionError> {
        for row in dag_plan.initial_withdrawals.iter() {
            self.add_withdrawal(row.id, row.id, &row.name, row.target)?;
        }
        if !dag_plan.initial_withdrawals.is_empty() && self.first_withdrawal.is_none() {
            self.first_withdrawal = Some(s.detail.clone());
        }
        if self.plan.dag.is_none() {
            self.dag_detail = Some(s.detail.clone());
            self.plan.dag = Some(Arc::new(PlannedDag {
                plan: dag_plan,
                data: world.owned_data.cloned(),
                recipes,
                gather,
            }));
        }
        Ok(())
    }

    fn settle_dag_refusal(&mut self, s: Settled<'_>, reason: BlockReason) {
        if s.reach >= s.need.minimum || s.need.kind == NeedKind::Optional {
            self.note_short_target();
            if s.need.kind == NeedKind::Optional {
                self.unmet.push(UnmetNeed {
                    item: Arc::clone(&s.need.name),
                    need: s.need.target,
                    have: s.reach,
                    cause: UnmetCause::NoSupply,
                });
            }
        } else {
            self.record_block(s.detail, s.need, s.id, reason, None);
        }
    }

    /// Counts what the pack, the worn set and the bank already give toward the
    /// need, withdrawing the bank's share. `None` means the need is settled (or
    /// parked for a bank scan) without a shop or child route.
    fn settle_presence<'n>(
        &mut self,
        need: &'n Need,
        id: i32,
        index: u8,
        data: Option<&SelectedGameData>,
    ) -> Result<Option<Settled<'n>>, ActionError> {
        let held = held(self.counts, need, id);
        let present = present(self.counts, need, id);
        let worn = worn(self.counts, need, id);
        let banked = need
            .sources
            .contains(SourceSet::BANK)
            .then(|| self.counts.banked(id))
            .flatten();
        if should_wear(data, need, id) && held > 0 && worn == 0 {
            self.add_wear(id)?;
        }
        if present >= need.target {
            return Ok(None);
        }
        let detail = observation(self.counts, data, need, index, id);
        if need.sources.contains(SourceSet::BANK) && banked.is_none() {
            self.mark_scan(detail);
            return Ok(None);
        }
        let take = need
            .target
            .saturating_sub(present)
            .min(banked.unwrap_or(0).max(0));
        if take > 0 {
            self.withdraw_take(need, id, take, &detail, worn, data)?;
        }
        let reach = present.saturating_add(take);
        if reach >= need.target {
            return Ok(None);
        }
        Ok(Some(Settled {
            need,
            index,
            id,
            present,
            worn,
            take,
            reach,
            detail,
        }))
    }

    /// Withdraws the bank's share of a need and wears it when the need is worn.
    fn withdraw_take(
        &mut self,
        need: &Need,
        id: i32,
        take: i32,
        detail: &NeedObservation,
        worn: i32,
        data: Option<&SelectedGameData>,
    ) -> Result<(), ActionError> {
        let held_target = self
            .counts
            .held(id)
            .unwrap_or(0)
            .max(0)
            .saturating_add(take);
        self.add_withdrawal(id, need.item, &need.name, held_target)?;
        if self.first_withdrawal.is_none() {
            self.first_withdrawal = Some(detail.clone());
        }
        if should_wear(data, need, id) && worn == 0 {
            self.add_wear(id)?;
        }
        Ok(())
    }

    fn note_child(&mut self, index: u8, detail: NeedObservation) {
        if self.child.is_none() {
            self.plan.child = Some(index);
            self.child = Some(detail);
        }
    }

    /// A need that still falls short with no shop route: an optional need is
    /// noted, a required one blocks unless a bank scan can still settle it.
    fn require_unbought(&mut self, s: Settled<'_>) {
        let Settled {
            need,
            id,
            reach,
            detail,
            ..
        } = s;
        if reach >= need.minimum || need.kind == NeedKind::Optional {
            self.note_short_target();
            if need.kind == NeedKind::Optional {
                self.unmet.push(UnmetNeed {
                    item: Arc::clone(&need.name),
                    need: need.target,
                    have: reach,
                    cause: UnmetCause::NoSupply,
                });
            }
        } else if need.sources.contains(SourceSet::BANK)
            && self.counts.banked_origin() == Origin::Hint
        {
            self.mark_scan(detail);
        } else if self.blocked.is_none() {
            self.record_block(detail, need, id, BlockReason::SupplyMissing, None);
        }
    }

    fn require_shop(
        &mut self,
        s: Settled<'_>,
        buying: &Buying<'_>,
        tiered: bool,
    ) -> Result<(), ActionError> {
        let units = s.need.target.saturating_sub(s.reach).max(0);
        let minimum_units = s
            .need
            .minimum
            .saturating_sub(s.present)
            .saturating_sub(s.take)
            .max(0);
        if tiered {
            self.require_tiered(s, buying, units, minimum_units)
        } else {
            self.require_priced(s, buying, units, minimum_units)
        }
    }

    /// The shop need with several acceptable tiers: the walk picks the tier.
    fn require_tiered(
        &mut self,
        s: Settled<'_>,
        buying: &Buying<'_>,
        units: i32,
        minimum_units: i32,
    ) -> Result<(), ActionError> {
        let decision = self.select_shop_tier(
            s.need,
            buying.vendor,
            buying.world,
            buying.coins,
            units,
            minimum_units,
        );
        match decision {
            TierDecision::Selected { id, reserve } => {
                let tier_worn = worn(self.counts, s.need, id);
                self.add_purchase(Purchase {
                    need: s.index,
                    item: id,
                    target: s.need.target.saturating_sub(tier_worn).max(0),
                    minimum: s.need.minimum.saturating_sub(tier_worn).max(0),
                })?;
                self.coin_reserve = self.coin_reserve.saturating_add(reserve);
                self.reserve_coins(buying.coins)?;
            }
            TierDecision::Scan { id } => {
                self.mark_scan(observation(
                    self.counts,
                    buying.world.data,
                    s.need,
                    s.index,
                    id,
                ));
            }
            TierDecision::TooFewCoins {
                id,
                needed,
                held,
                banked,
            } => {
                let short = Shortfall {
                    needed,
                    held,
                    banked,
                };
                self.tier_too_few(&s, buying, id, short);
            }
            TierDecision::NoVendor { id, reason } => self.tier_no_vendor(&s, buying, id, reason),
        }
        Ok(())
    }

    /// A tier walk that could not afford any tier.
    fn tier_too_few(&mut self, s: &Settled<'_>, buying: &Buying<'_>, id: i32, short: Shortfall) {
        if s.need.kind != NeedKind::Required {
            self.note_short_target();
            return;
        }
        let detail = observation(self.counts, buying.world.data, s.need, s.index, id);
        if self.hint_defers(s.need, buying.coins) {
            self.mark_scan(detail);
            return;
        }
        self.record_too_few(s.need, detail, buying, short);
    }

    /// A tier walk that found no vendor for any tier.
    fn tier_no_vendor(&mut self, s: &Settled<'_>, buying: &Buying<'_>, id: i32, reason: Arc<str>) {
        if s.need.kind != NeedKind::Required || s.reach >= s.need.minimum {
            self.note_short_target();
            return;
        }
        let detail = observation(self.counts, buying.world.data, s.need, s.index, id);
        if s.need.sources.contains(SourceSet::BANK) && self.counts.banked_origin() == Origin::Hint {
            self.mark_scan(detail);
            return;
        }
        self.record_block(detail, s.need, id, BlockReason::NoVendor, Some(reason));
    }

    /// A single-item shop need: quote the chosen vendor and buy when it is
    /// affordable.
    fn require_priced(
        &mut self,
        s: Settled<'_>,
        buying: &Buying<'_>,
        units: i32,
        minimum_units: i32,
    ) -> Result<(), ActionError> {
        let quote = shop_quote(
            buying.world.data,
            buying.vendor,
            s.id,
            buying.world.members,
            units,
        )
        .and_then(|(_, reserve)| {
            Some((
                reserve,
                minimum_shop_quote(
                    buying.world.data,
                    buying.vendor,
                    s.id,
                    buying.world.members,
                    minimum_units,
                )?,
            ))
        });
        let Some((reserve, minimum_quote)) = quote else {
            self.require_unpriced(s, buying);
            return Ok(());
        };
        let (held_coins, banked_coins, unknown_bank) = purchase_coins(self.counts, buying.coins);
        if i64::from(held_coins).saturating_add(i64::from(banked_coins)) < minimum_quote {
            let short = Shortfall {
                needed: minimum_quote,
                held: held_coins,
                banked: banked_coins,
            };
            self.short_of_coins(s, buying, unknown_bank, short);
            return Ok(());
        }
        self.add_purchase(Purchase {
            need: s.index,
            item: s.id,
            target: s.need.target.saturating_sub(s.worn).max(0),
            minimum: s.need.minimum.saturating_sub(s.worn).max(0),
        })?;
        if should_wear(buying.world.data, s.need, s.id) {
            self.add_wear(s.id)?;
        }
        self.coin_reserve = self.coin_reserve.saturating_add(reserve);
        self.reserve_coins(buying.coins)
    }

    /// A shop need whose chosen vendor has no price: a required need blocks
    /// unless the bank may still supply it.
    fn require_unpriced(&mut self, s: Settled<'_>, buying: &Buying<'_>) {
        if s.need.kind != NeedKind::Required || s.reach >= s.need.minimum {
            self.note_short_target();
            return;
        }
        if s.need.sources.contains(SourceSet::BANK) && self.counts.banked_origin() == Origin::Hint {
            self.mark_scan(s.detail);
            return;
        }
        let vendor_line = vendor_line_for_purchase(
            buying.world.data,
            buying.vendor,
            s.id,
            buying.world.members,
            0,
            0,
        );
        self.record_block(
            s.detail,
            s.need,
            s.id,
            BlockReason::NoVendor,
            Some(Arc::from(vendor_line)),
        );
    }

    /// A priced purchase that the coins cannot cover.
    fn short_of_coins(
        &mut self,
        s: Settled<'_>,
        buying: &Buying<'_>,
        unknown_bank: bool,
        short: Shortfall,
    ) {
        let required = s.need.kind == NeedKind::Required;
        if unknown_bank || (required && self.hint_defers(s.need, buying.coins)) {
            self.mark_scan(s.detail);
        } else if required {
            self.record_too_few(s.need, s.detail, buying, short);
        } else {
            self.note_short_target();
        }
    }

    /// Whether a saved bank hint must settle the need before coins can block it.
    fn hint_defers(&self, need: &Need, coins: CoinPolicy) -> bool {
        self.counts.banked_origin() == Origin::Hint
            && (need.sources.contains(SourceSet::BANK)
                || matches!(
                    coins,
                    CoinPolicy::ForPurchase { sources } if sources.contains(SourceSet::BANK)
                ))
    }

    /// Blocks a required need on coins, with the vendor line that explains it.
    fn record_too_few(
        &mut self,
        need: &Need,
        detail: NeedObservation,
        buying: &Buying<'_>,
        short: Shortfall,
    ) {
        let id = detail.id;
        let vendor_line = vendor_line_for_purchase(
            buying.world.data,
            buying.vendor,
            id,
            buying.world.members,
            short.held,
            short.banked,
        );
        let reason = BlockReason::TooFewCoins {
            needed: short.needed,
            held: i64::from(short.held),
            banked: i64::from(short.banked),
        };
        self.record_block(detail, need, id, reason, Some(Arc::from(vendor_line)));
    }
}

/// The first acceptable id that already meets the target, else one that holds
/// any of the need, else one the bank holds.
fn existing_id(counts: &dyn Counts, need: &Need) -> Option<i32> {
    if let Some(id) = acceptable_ids(need).find(|&id| present(counts, need, id) >= need.target) {
        return Some(id);
    }
    if let Some(id) = acceptable_ids(need).find(|&id| present(counts, need, id) > 0) {
        return Some(id);
    }
    bank_holding_id(counts, need)
}

fn bank_holding_id(counts: &dyn Counts, need: &Need) -> Option<i32> {
    if !need.sources.contains(SourceSet::BANK) {
        return None;
    }
    acceptable_ids(need).find(|&id| counts.banked(id).unwrap_or(0) > 0)
}
