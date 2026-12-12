//! The planner's facts read from the selected revision's catalogs.

use super::model::{
    GatherOption, ItemFact, QuestProgress, ShopQuote, SkillGate, SkillLevels, Supply, ToolOption,
};
use api::game_data::SelectedGameData;
use api::gather_methods::{known_rows, GatherCatalog, GatherMethod, GatherSkill};
use api::recipes::{shop_offers, RecipeCatalog};
use api::selected::{Knowledge, QuestGate, RequirementKind, SkillMinimum};
use api::snapshot::{QuestListStatus, QuestStatusView, StatView};
use std::sync::Arc;

/// Quest completion read from the quest tab against the selected quest identity table.
#[derive(Clone, Copy)]
pub struct SnapshotQuests<'a> {
    pub data: Option<&'a SelectedGameData>,
    pub statuses: Option<&'a [QuestStatusView]>,
}

impl QuestProgress for SnapshotQuests<'_> {
    fn complete(&self, quest: &str) -> Option<bool> {
        let rows = self.statuses?;
        let display = self
            .data?
            .quest_identity()?
            .rows
            .iter()
            .find(|row| row.id.eq_ignore_ascii_case(quest))
            .map(|row| row.display.as_str())?;
        let status = rows
            .iter()
            .find(|row| row.name.trim().eq_ignore_ascii_case(display.trim()))?
            .status();
        Some(status == QuestListStatus::Complete)
    }
}

/// Supply read from the selected game data and the prepared catalogs.
#[derive(Clone, Copy)]
pub struct CatalogSupply<'a> {
    pub data: &'a SelectedGameData,
    pub recipes: &'a RecipeCatalog,
    pub gather: Option<&'a GatherCatalog>,
}

/// Stat levels from the observed stat table, by the client's skill names.
#[derive(Clone, Copy)]
pub struct StatLevels<'a>(pub &'a [StatView]);

impl SkillLevels for StatLevels<'_> {
    fn level(&self, skill: &str) -> Option<u8> {
        let stat = self.0.iter().find(|stat| {
            api::snapshot::stat_name(usize::try_from(stat.index).unwrap_or(usize::MAX)) == skill
        })?;
        if !stat.used || stat.base <= 0 {
            return None;
        }
        u8::try_from(stat.effective.clamp(0, i32::from(u8::MAX))).ok()
    }
}

impl Supply for CatalogSupply<'_> {
    fn item(&self, id: i32) -> Option<ItemFact<'_>> {
        let item = self.data.item_by_id(id)?;
        Some(ItemFact {
            alias: item.alias.as_deref()?,
            members: item.members,
            stackable: item.stackable,
        })
    }

    fn shop_offer(&self, id: i32, members_world: bool) -> Option<ShopQuote> {
        shop_offers(self.data, self.recipes, id)
            .filter(|offer| offer.baseline > 0 && (members_world || !offer.members))
            .min_by_key(|offer| offer.unit_price)
            .map(|offer| ShopQuote {
                cost: offer.cost,
                sell: offer.sell,
                delta: offer.delta,
                baseline: offer.baseline,
                restock_ticks: offer.restock_ticks,
            })
    }

    fn ground_spawns(&self, id: i32, members_world: bool) -> u32 {
        let rows = api::service_pick::ground_rows_for(self.data, id, members_world).count();
        u32::try_from(rows).unwrap_or(u32::MAX)
    }

    fn gather_options(&self, id: i32) -> Vec<GatherOption> {
        let Some(catalog) = self.gather else {
            return Vec::new();
        };
        catalog
            .methods()
            .iter()
            .filter_map(|method| method_option(method, id, self.recipes))
            .collect()
    }
}

fn skill_name(skill: GatherSkill) -> &'static str {
    match skill {
        GatherSkill::Woodcutting => "woodcutting",
        GatherSkill::Mining => "mining",
        GatherSkill::Fishing => "fishing",
    }
}

fn gate_of(minimum: SkillMinimum) -> SkillGate {
    SkillGate {
        skill: api::snapshot::stat_name(usize::from(minimum.skill)),
        level: u8::try_from(minimum.level).unwrap_or(u8::MAX),
    }
}

/// The method as an option for `id`, or `None` when it does not yield `id`, its
/// facts are incomplete (an unknown gate never counts as satisfied) or it has
/// no known placement at all. A method none of whose placements lies in a
/// free-to-play zone is a members method: a free world never loads it.
fn method_option(method: &GatherMethod, id: i32, recipes: &RecipeCatalog) -> Option<GatherOption> {
    let yielded = known_rows(&method.products)
        .iter()
        .find(|yielded| yielded.item == id)?;
    let (Knowledge::Known(requirements), Knowledge::Known(tools)) =
        (&method.requirements, &method.tools)
    else {
        return None;
    };
    let mut option = GatherOption {
        method: Arc::clone(&method.id.0),
        gates: vec![SkillGate {
            skill: skill_name(method.skill),
            level: u8::try_from(yielded.level).unwrap_or(u8::MAX),
        }],
        quests: Vec::new(),
        members: false,
        tools: tools
            .iter()
            .map(|tool| ToolOption {
                item: tool.item,
                gate: tool.use_gate.map(gate_of),
            })
            .collect(),
        consumes: known_rows(&method.consumes)
            .iter()
            .map(|used| (used.item, i32::try_from(used.count).unwrap_or(i32::MAX)))
            .collect(),
    };
    for requirement in requirements.iter() {
        match &requirement.kind {
            RequirementKind::Skill(minimum) => option.gates.push(gate_of(*minimum)),
            RequirementKind::MembersWorld => option.members = true,
            RequirementKind::Quest(QuestGate::Complete(quest)) => {
                option.quests.push(Arc::clone(&quest.0));
            }
            RequirementKind::Quest(QuestGate::WindowOrComplete(window)) => {
                option.quests.push(Arc::clone(&window.quest.0));
            }
            RequirementKind::Quest(QuestGate::Window(_))
            | RequirementKind::QuestPoints(_)
            | RequirementKind::Item(_) => return None,
        }
    }
    let spots = known_rows(&method.spots);
    if spots.is_empty() {
        return None;
    }
    if !spots
        .iter()
        .any(|spot| recipes.free_tile(spot.origin.x, spot.origin.z))
    {
        option.members = true;
    }
    Some(option)
}
