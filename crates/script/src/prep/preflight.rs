//! Upfront whole-quest preflight evaluation (`preflight`).
//!
//! Checks a quest's entire prerequisite & supply manifest against the account's
//! real [`Stock`], stats, quest points, completed quests, membership, and
//! wilderness opt-in *before* walking anywhere. When bank memory is `Unknown`
//! and an item, gear, food, or coin requirement isn't already covered by the
//! pack/worn slots, returns [`PreflightVerdict::NeedsBankScan`] so the runner
//! performs one bank scan first and re-evaluates cleanly.

use super::food::{plan_food_supply, FoodPlan, FoodRequest};
use super::gear::{base_level, plan_best_gear, GearPlan, GearRequest, GearWorld};
use crate::acquire::dag::QuestProgress;
use crate::acquire::plan::{self, COINS_ITEM_ID};
use crate::acquire::{
    AcquireMethod, AcquireRequest, AcquireVerdict, BankChoice, BankStage, CloseBank, CoinPolicy,
    FetchOptions, Need, NeedKind, Presence, SourceSet, VendorChoice, WorldFacts,
};
use crate::native::{WalkOptions, WildernessLevels};
use api::bank_memory::Origin;
use api::game_data::SelectedGameData;
use api::loadout::WornSlot;
use api::quest_progress::EvidenceStamp;
use api::snapshot::StatView;
use api::stock::Stock;
use std::fmt;
use std::sync::Arc;

#[cfg(test)]
#[path = "preflight_tests.rs"]
mod tests;

/// One item requirement checked during upfront preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightItem {
    /// Item alias or display name (resolved against `SelectedGameData`).
    pub item: String,
    pub qty: i32,
    pub method: AcquireMethod,
    pub optional: bool,
}

impl PreflightItem {
    pub fn required(item: impl Into<String>, qty: i32) -> Self {
        Self {
            item: item.into(),
            qty: qty.max(1),
            method: AcquireMethod::Auto,
            optional: false,
        }
    }

    pub fn with_method(mut self, method: AcquireMethod) -> Self {
        self.method = method;
        self
    }
}

/// Complete upfront preflight manifest for a quest (or custom script leg).
#[derive(Debug, Clone, Default)]
pub struct PreflightSpec {
    pub quest_id: String,
    pub members: bool,
    pub min_quest_points: i32,
    pub prereq_quests: Vec<String>,
    pub skills: Vec<(String, i32)>,
    pub items: Vec<PreflightItem>,
    pub gear: Option<GearRequest>,
    pub food: Option<FoodRequest>,
    /// Direct coin spends outside item acquisition (e.g. boat fares, quest fees).
    pub extra_coins: i64,
}

/// Live world & account inputs for preflight evaluation.
#[derive(Clone, Copy)]
pub struct PreflightWorld<'a> {
    pub data: &'a Arc<SelectedGameData>,
    pub recipes: Option<&'a Arc<api::recipes::RecipeCatalog>>,
    pub gather: Option<&'a Arc<api::gather_methods::GatherCatalog>>,
    pub stats: &'a [StatView],
    pub quests: Option<&'a dyn QuestProgress>,
    pub quest_points: Option<i32>,
    pub members: bool,
    pub allow_wilderness: bool,
    pub wilderness: Option<&'a dyn WildernessLevels>,
    pub walk: WalkOptions,
    pub evidence: EvidenceStamp,
}

/// One actionable shortage reported when preflight blocks before walking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightShortage {
    MembersRequired,
    QuestPoints {
        have: i32,
        need: i32,
    },
    QuestIncomplete {
        quest: String,
    },
    Skill {
        skill: String,
        have: i32,
        need: i32,
    },
    Item {
        item: String,
        qty: i32,
        reason: String,
    },
    Coins {
        have: i64,
        need: i64,
    },
    LockedGear {
        slot: WornSlot,
        item: String,
    },
    Food {
        have_hp: i32,
        need_hp: i32,
        max_slots: usize,
    },
}

impl fmt::Display for PreflightShortage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MembersRequired => write!(f, "Members world required"),
            Self::QuestPoints { have, need } => {
                write!(f, "Need {need} Quest Points (have {have})")
            }
            Self::QuestIncomplete { quest } => write!(f, "Complete quest first: {quest}"),
            Self::Skill { skill, have, need } => write!(f, "Need {skill} {need} (have {have})"),
            Self::Item { item, qty, reason } => write!(f, "Need {qty}x {item}: {reason}"),
            Self::Coins { have, need } => write!(f, "Need {need} Coins (have {have})"),
            Self::LockedGear { slot, item } => {
                write!(f, "Need {item} for {} slot", slot.id())
            }
            Self::Food {
                have_hp,
                need_hp,
                max_slots,
            } => write!(
                f,
                "Need {need_hp} HP of food within {max_slots} slots (have {have_hp} HP)"
            ),
        }
    }
}

/// Successful preflight summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreflightReady {
    pub estimated_coins: i64,
    pub gear: Option<GearPlan>,
    pub food: Option<FoodPlan>,
}

/// Upfront preflight verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightVerdict {
    /// Bank memory is `Unknown` and at least one item/coin/gear/food check
    /// cannot be proved from pack+worn alone: perform one bank scan first.
    NeedsBankScan,
    /// Account can start and complete the quest cleanly.
    Ready(PreflightReady),
    /// Account cannot complete the quest; stop immediately with actionable reasons.
    Blocked { shortages: Vec<PreflightShortage> },
}

fn check_account_gates(
    spec: &PreflightSpec,
    world: PreflightWorld<'_>,
    shortages: &mut Vec<PreflightShortage>,
) {
    if spec.members && !world.members {
        shortages.push(PreflightShortage::MembersRequired);
    }
    if spec.min_quest_points > 0 {
        let have = world.quest_points.unwrap_or(0);
        if have < spec.min_quest_points {
            shortages.push(PreflightShortage::QuestPoints {
                have,
                need: spec.min_quest_points,
            });
        }
    }
    for quest in &spec.prereq_quests {
        let incomplete = match world.quests {
            Some(q) => q.complete(quest) == Some(false),
            None => true,
        };
        if incomplete {
            shortages.push(PreflightShortage::QuestIncomplete {
                quest: quest.clone(),
            });
        }
    }
    for (skill, need) in &spec.skills {
        let have = base_level(world.stats, skill);
        if have < *need {
            shortages.push(PreflightShortage::Skill {
                skill: skill.clone(),
                have,
                need: *need,
            });
        }
    }
}

fn resolve_item(data: &SelectedGameData, name: &str) -> Option<(i32, String)> {
    let trimmed = name.trim();
    if let Some(row) = data.item_by_alias(trimmed) {
        let display = row.name.clone().unwrap_or_else(|| trimmed.to_owned());
        return Some((row.id, display));
    }
    for item in data.items() {
        if item.certificate_template == -1
            && !item.stack_variant
            && item
                .name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
        {
            return Some((
                item.id,
                item.name.clone().unwrap_or_else(|| trimmed.to_owned()),
            ));
        }
    }
    None
}

fn check_item_need(
    item_req: &PreflightItem,
    stock: &Stock<'_>,
    world: PreflightWorld<'_>,
    needs_scan: &mut bool,
    estimated_coins: &mut i64,
    shortages: &mut Vec<PreflightShortage>,
) {
    let Some((id, display)) = resolve_item(world.data, &item_req.item) else {
        if !item_req.optional {
            shortages.push(PreflightShortage::Item {
                item: item_req.item.clone(),
                qty: item_req.qty,
                reason: "unknown item in selected game data".to_owned(),
            });
        }
        return;
    };
    let sources = SourceSet::for_method(item_req.method);
    let request = AcquireRequest {
        needs: Arc::from([Need {
            item: id,
            name: Arc::from(display.as_str()),
            target: item_req.qty,
            minimum: item_req.qty,
            presence: Presence::Held,
            kind: NeedKind::Required,
            sources,
            alternatives: Arc::from([]),
            fetch: FetchOptions::default(),
        }]),
        deposit: None,
        bank: BankChoice {
            bank: None,
            explicit: None,
            required: false,
        },
        stage: BankStage::Planned,
        partial_ok: false,
        close: CloseBank::Close,
        vendor: VendorChoice::Nearest,
        coins: CoinPolicy::ForPurchase {
            sources: SourceSet::PACK.or(SourceSet::BANK),
        },
        walk: world.walk,
        required_after: world.evidence,
    };
    let facts = WorldFacts {
        data: Some(world.data.as_ref()),
        owned_data: Some(world.data),
        recipes: world.recipes,
        gather: world.gather,
        members: world.members,
        allow_wilderness: world.allow_wilderness,
        wilderness: world.wilderness,
        stats: world.stats,
        quests: world.quests,
        protected_slots: 0,
    };
    match plan::plan(&request, stock, facts) {
        Ok(AcquireVerdict::Satisfied) => {}
        Ok(AcquireVerdict::Plan(plan)) => {
            if plan.scan {
                *needs_scan = true;
            }
            if let Some(dag) = plan.dag.as_ref() {
                *estimated_coins = estimated_coins.saturating_add(dag.plan.coin_reserve);
            } else {
                for buy in plan.purchases[..plan.purchase_count].iter().flatten() {
                    let unit = world
                        .data
                        .item_by_id(buy.item)
                        .map_or(0, |row| i64::from(row.cost.max(0)));
                    *estimated_coins =
                        estimated_coins.saturating_add(unit.saturating_mul(i64::from(buy.minimum)));
                }
            }
        }
        Ok(AcquireVerdict::Blocked(block)) => {
            if !item_req.optional {
                shortages.push(PreflightShortage::Item {
                    item: display,
                    qty: item_req.qty,
                    reason: block.message.to_string(),
                });
            }
        }
        Err(err) => {
            if !item_req.optional {
                shortages.push(PreflightShortage::Item {
                    item: display,
                    qty: item_req.qty,
                    reason: err.to_string(),
                });
            }
        }
    }
}

fn check_coins(
    needed: i64,
    stock: &Stock<'_>,
    needs_scan: &mut bool,
    shortages: &mut Vec<PreflightShortage>,
) {
    if needed <= 0 {
        return;
    }
    let held = i64::from(stock.held(COINS_ITEM_ID).unwrap_or(0).max(0));
    if held >= needed {
        return;
    }
    if stock.banked_origin() == Origin::Unknown {
        *needs_scan = true;
        return;
    }
    let banked = i64::from(stock.banked(COINS_ITEM_ID).unwrap_or(0).max(0));
    let have = held.saturating_add(banked);
    if have < needed {
        shortages.push(PreflightShortage::Coins { have, need: needed });
    }
}

fn check_gear_and_food(
    spec: &PreflightSpec,
    stock: &Stock<'_>,
    world: PreflightWorld<'_>,
    needs_scan: &mut bool,
    shortages: &mut Vec<PreflightShortage>,
) -> (Option<GearPlan>, Option<FoodPlan>) {
    let bank_unknown = stock.banked_origin() == Origin::Unknown;
    let gear = if let Some(req) = spec.gear.as_ref() {
        let plan = plan_best_gear(
            req,
            stock,
            GearWorld {
                data: world.data,
                stats: world.stats,
                quests: world.quests,
                members: world.members,
            },
        );
        for &(slot, id) in &plan.missing_locked {
            if bank_unknown && req.include_bank {
                *needs_scan = true;
            } else {
                let item = world
                    .data
                    .item_by_id(id)
                    .and_then(|row| row.name.clone())
                    .unwrap_or_else(|| format!("item #{id}"));
                shortages.push(PreflightShortage::LockedGear { slot, item });
            }
        }
        Some(plan)
    } else {
        None
    };
    let food = if let Some(req) = spec.food {
        let plan = plan_food_supply(req, stock, world.data, world.members);
        if !plan.satisfied() {
            if bank_unknown && req.include_bank {
                *needs_scan = true;
            } else {
                shortages.push(PreflightShortage::Food {
                    have_hp: plan.total_hp,
                    need_hp: req.target_hp,
                    max_slots: req.max_food_slots(),
                });
            }
        }
        Some(plan)
    } else {
        None
    };
    (gear, food)
}

/// Evaluate a quest's entire upfront preflight manifest against live account state.
pub fn evaluate(
    spec: &PreflightSpec,
    stock: &Stock<'_>,
    world: PreflightWorld<'_>,
) -> PreflightVerdict {
    let mut shortages = Vec::new();
    check_account_gates(spec, world, &mut shortages);
    if !shortages.is_empty() {
        return PreflightVerdict::Blocked { shortages };
    }

    let mut needs_scan = false;
    let mut estimated_coins = spec.extra_coins.max(0);
    for item_req in &spec.items {
        check_item_need(
            item_req,
            stock,
            world,
            &mut needs_scan,
            &mut estimated_coins,
            &mut shortages,
        );
    }
    check_coins(estimated_coins, stock, &mut needs_scan, &mut shortages);
    let (gear, food) = check_gear_and_food(spec, stock, world, &mut needs_scan, &mut shortages);

    if needs_scan {
        return PreflightVerdict::NeedsBankScan;
    }
    if !shortages.is_empty() {
        return PreflightVerdict::Blocked { shortages };
    }
    PreflightVerdict::Ready(PreflightReady {
        estimated_coins,
        gear,
        food,
    })
}
