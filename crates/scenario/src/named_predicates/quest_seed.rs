//! Quest-seed and bank validators and evaluators: the named predicates that
//! check seeded account state against the live snapshot.

use super::params::{
    BankExactParams, CompanionsPreparedParams, PredicateContext, PredicateVerdict,
    QuestSeedExactParams, QuesterStartExactParams, RevisionLandingIdleParams,
    StandingBankClosedParams, WorldSpeedChangedParams,
};
use crate::proof::Proof;
use api::selected::SkillMinimum;
use api::snapshot::{GameSnapshot, ItemView, WorldTile};
use std::collections::BTreeMap;

/// Quest-list colour of a completed quest (`ctx::quest_status`).
pub const QUEST_COLOUR_COMPLETE: i32 = 0xF800;
/// Quest-list colour of a quest that has not started.
pub const QUEST_COLOUR_NOT_STARTED: i32 = 0xF80000;
/// Hitpoints skill index (`Skill::names[3] == "Hitpoints"`).
pub const HITPOINTS_SKILL_INDEX: u8 = 3;

/// Shared exact-stand validation for `quester_start_exact` and `quester.rs`.
pub(crate) fn validate_quester_start_stand(
    tile: Option<(i32, i32, i32)>,
    stand: WorldTile,
) -> Result<(), String> {
    if tile != Some((stand.x, stand.z, stand.level)) {
        return Err(format!(
            "fixture stand expected ({},{},{}), observed {tile:?}",
            stand.x, stand.z, stand.level
        ));
    }
    Ok(())
}

/// Shared exact-seed validation for `quester_start_exact` and `quester.rs`.
pub(crate) fn validate_quester_start_seed_with(
    snapshot: &GameSnapshot,
    stats: &[SkillMinimum],
    inventory: &[(i32, i32)],
    equipment: &[i32],
    hitpoints_may_be_hurt: bool,
) -> Result<(), String> {
    if !snapshot.ingame() || snapshot.scene_state() != 2 {
        return Err("fixture Start needs ingame && scene_state == 2".into());
    }
    for minimum in stats {
        let stat = snapshot
            .stats()
            .iter()
            .find(|stat| stat.index == i32::from(minimum.skill))
            .ok_or_else(|| format!("fixture stat {} is unobserved", minimum.skill))?;
        let hurt_only = hitpoints_may_be_hurt
            && minimum.skill == HITPOINTS_SKILL_INDEX
            && stat.effective <= i32::from(minimum.level);
        if stat.base != i32::from(minimum.level)
            || (stat.effective != i32::from(minimum.level) && !hurt_only)
        {
            return Err(format!(
                "fixture stat {} expected {}, observed base {} effective {}",
                minimum.skill, minimum.level, stat.base, stat.effective
            ));
        }
    }
    for (id, count) in inventory {
        let held: i32 = snapshot
            .inventory()
            .iter()
            .filter(|item| item.def.id == *id)
            .map(|item| item.count)
            .sum();
        if held < *count {
            return Err(format!(
                "fixture item {id} expected {count}, observed {held}"
            ));
        }
    }
    for id in equipment {
        if !snapshot
            .equipment()
            .iter()
            .any(|item| item.def.id == *id && item.count > 0)
        {
            return Err(format!("fixture equipment {id} was not worn"));
        }
    }
    Ok(())
}

/// Shared positive-count item totals map used by `quest_seed_exact` and `bank_exact`.
fn item_totals(rows: &[ItemView]) -> BTreeMap<i32, i32> {
    let mut out = BTreeMap::new();
    for row in rows {
        if row.count > 0 {
            *out.entry(row.def.id).or_insert(0) += row.count;
        }
    }
    out
}

/// Shared quest-list colour matcher used by `quest_seed_exact` and `quest_watch.rs`.
fn quest_colour_is(snapshot: &GameSnapshot, display: &str, colour: i32) -> bool {
    snapshot
        .quest_statuses()
        .iter()
        .any(|row| row.name.eq_ignore_ascii_case(display) && row.colour == colour)
}

pub(super) fn validate_quest_seed_params(p: &QuestSeedExactParams) -> Result<(), String> {
    if p.current_quest.trim().is_empty() {
        return Err("current_quest must be non-empty".into());
    }
    validate_quest_seed_stats(p)?;
    validate_quest_seed_inventory(p)?;
    validate_quest_seed_quests(p)
}

/// Validate the seeded stat expectations.
fn validate_quest_seed_stats(p: &QuestSeedExactParams) -> Result<(), String> {
    for stat in &p.stats {
        if stat.index < 0 || stat.level <= 0 {
            return Err(format!(
                "stat index {} level {} must have non-negative index and positive level",
                stat.index, stat.level
            ));
        }
    }
    Ok(())
}

/// Validate the seeded inventory and equipment expectations.
fn validate_quest_seed_inventory(p: &QuestSeedExactParams) -> Result<(), String> {
    for (id, count) in &p.inventory {
        if *id < 0 || *count <= 0 {
            return Err(format!(
                "inventory entry ({id}, {count}) must have non-negative id and positive count"
            ));
        }
    }
    for id in &p.equipment {
        if *id < 0 {
            return Err(format!("equipment id {id} must be non-negative"));
        }
    }
    Ok(())
}

/// Validate the seeded quest expectations.
fn validate_quest_seed_quests(p: &QuestSeedExactParams) -> Result<(), String> {
    for quest in &p.completed_quests {
        if quest.trim().is_empty() {
            return Err("completed_quests entries must be non-empty".into());
        }
    }
    if p.quest_points_varp.is_some_and(|id| id < 0) {
        return Err("quest_points_varp must be non-negative".into());
    }
    Ok(())
}

/// Evaluate the companions-prepared barrier gate.
pub(super) fn eval_companions_prepared(p: &CompanionsPreparedParams) -> PredicateVerdict {
    if p.barrier.all_ready() {
        PredicateVerdict::Pass
    } else {
        let (ready, expected) = p.barrier.state_masks();
        PredicateVerdict::Fail {
            reason: format!(
                "companions_prepared: companion barrier not ready (ready=0x{ready:02x}, expected=0x{expected:02x})"
            ),
        }
    }
}

/// Evaluate the quester-start-exact gate against the live snapshot.
pub(super) fn eval_quester_start_exact(
    p: &QuesterStartExactParams,
    snapshot: &GameSnapshot,
) -> PredicateVerdict {
    match validate_quester_start_seed_with(
        snapshot,
        &p.stats,
        &p.inventory,
        &p.equipment,
        p.hitpoints_may_be_hurt,
    )
    .and_then(|()| validate_quester_start_stand(snapshot.tile(), p.stand))
    {
        Ok(()) => PredicateVerdict::Pass,
        Err(reason) => PredicateVerdict::Fail { reason },
    }
}

pub(super) fn eval_bank_closed(snapshot: &GameSnapshot) -> PredicateVerdict {
    if Proof::BankClosed.check(snapshot, None) {
        return PredicateVerdict::Pass;
    }
    let reason = if !snapshot.ingame() || snapshot.scene_state() != 2 {
        format!(
            "bank_closed: requires ingame && scene_state == 2 (ingame={}, scene_state={})",
            snapshot.ingame(),
            snapshot.scene_state()
        )
    } else if snapshot.bank_component_id() >= 0 {
        format!(
            "bank_closed: bank component {} is still open",
            snapshot.bank_component_id()
        )
    } else {
        "bank_closed: bank is still marked loaded".into()
    };
    PredicateVerdict::Fail { reason }
}

pub(super) fn eval_quest_seed_exact(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> PredicateVerdict {
    if !snapshot.ingame() || snapshot.scene_state() != 2 {
        return PredicateVerdict::Fail {
            reason: format!(
                "quest_seed_exact: requires ingame && scene_state == 2 (ingame={}, scene_state={})",
                snapshot.ingame(),
                snapshot.scene_state()
            ),
        };
    }
    seed_stand_fail(snapshot, params)
        .or_else(|| seed_stats_fail(snapshot, params))
        .or_else(|| seed_inventory_fail(snapshot, params))
        .or_else(|| seed_equipment_fail(snapshot, params))
        .or_else(|| seed_quests_fail(snapshot, params))
        .or_else(|| seed_quest_points_fail(snapshot, params))
        .unwrap_or(PredicateVerdict::Pass)
}

/// Fail verdict when the seeded stand does not match the live tile.
fn seed_stand_fail(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> Option<PredicateVerdict> {
    if snapshot.tile() != Some((params.stand.x, params.stand.z, params.stand.level)) {
        return Some(PredicateVerdict::Fail {
            reason: format!(
                "quest_seed_exact: stand expected ({},{},{}), observed {:?}",
                params.stand.x,
                params.stand.z,
                params.stand.level,
                snapshot.tile()
            ),
        });
    }
    None
}

/// Fail verdict when a seeded stat expectation does not hold.
fn seed_stats_fail(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> Option<PredicateVerdict> {
    for expected in &params.stats {
        let Some(stat) = snapshot
            .stats()
            .iter()
            .find(|stat| stat.index == expected.index)
        else {
            if expected.listed {
                return Some(PredicateVerdict::Fail {
                    reason: format!(
                        "quest_seed_exact: listed stat {} is unobserved",
                        expected.index
                    ),
                });
            }
            continue;
        };
        // Current Hitpoints may drop when content at the start tile damages
        // the bot; the seeded fact is the base level and positive current HP
        // no greater than the target. Every other skill is exact on both base
        // and effective.
        let effective_ok = if params.hitpoints_index == Some(expected.index) {
            stat.effective > 0 && stat.effective <= expected.level
        } else {
            stat.effective == expected.level
        };
        if stat.base != expected.level || !effective_ok {
            return Some(PredicateVerdict::Fail {
                reason: format!(
                    "quest_seed_exact: stat {} expected {}, observed base {} effective {}",
                    expected.index, expected.level, stat.base, stat.effective
                ),
            });
        }
    }
    None
}

/// Fail verdict when the seeded inventory does not match the live inventory.
fn seed_inventory_fail(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> Option<PredicateVerdict> {
    let observed_inventory = item_totals(snapshot.inventory());
    if observed_inventory != params.inventory {
        return Some(PredicateVerdict::Fail {
            reason: format!(
                "quest_seed_exact: inventory expected {:?}, observed {:?}",
                params.inventory, observed_inventory
            ),
        });
    }
    None
}

/// Fail verdict when the seeded worn equipment does not match the live kit.
fn seed_equipment_fail(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> Option<PredicateVerdict> {
    let worn_ids: Vec<i32> = snapshot
        .equipment()
        .iter()
        .filter(|item| item.count > 0)
        .map(|item| item.def.id)
        .collect();
    if worn_ids.len() != params.equipment.len()
        || !params.equipment.iter().all(|id| worn_ids.contains(id))
    {
        return Some(PredicateVerdict::Fail {
            reason: format!(
                "quest_seed_exact: worn equipment expected {:?}, observed {:?}",
                params.equipment, worn_ids
            ),
        });
    }
    None
}

/// Fail verdict when a seeded quest expectation does not hold.
fn seed_quests_fail(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> Option<PredicateVerdict> {
    for display in &params.completed_quests {
        if !quest_colour_is(snapshot, display, QUEST_COLOUR_COMPLETE) {
            return Some(PredicateVerdict::Fail {
                reason: format!(
                    "quest_seed_exact: completed quest {display:?} does not have complete colour"
                ),
            });
        }
    }
    if !quest_colour_is(snapshot, &params.current_quest, QUEST_COLOUR_NOT_STARTED) {
        return Some(PredicateVerdict::Fail {
            reason: format!(
                "quest_seed_exact: current quest {:?} does not have not-started colour",
                params.current_quest
            ),
        });
    }
    None
}

/// Fail verdict when the seeded quest-points varp does not match.
fn seed_quest_points_fail(
    snapshot: &GameSnapshot,
    params: &QuestSeedExactParams,
) -> Option<PredicateVerdict> {
    if let Some(varp_id) = params.quest_points_varp {
        let observed = snapshot
            .varps()
            .iter()
            .find(|row| row.index == varp_id)
            .map_or(0, |row| row.value);
        if observed != params.quest_points {
            return Some(PredicateVerdict::Fail {
                reason: format!(
                    "quest_seed_exact: quest points varp {varp_id} expected {}, observed {observed}",
                    params.quest_points
                ),
            });
        }
    }
    None
}

pub(super) fn eval_standing_bank_closed(
    snapshot: &GameSnapshot,
    params: &StandingBankClosedParams,
) -> PredicateVerdict {
    if !snapshot.ingame() || snapshot.scene_state() != 2 {
        return PredicateVerdict::Fail {
            reason: format!(
                "standing_bank_closed: requires ingame && scene_state == 2 (ingame={}, scene_state={})",
                snapshot.ingame(),
                snapshot.scene_state()
            ),
        };
    }
    if snapshot.tile() != Some((params.stand.x, params.stand.z, params.stand.level)) {
        return PredicateVerdict::Fail {
            reason: format!(
                "standing_bank_closed: stand expected ({},{},{}), observed {:?}",
                params.stand.x,
                params.stand.z,
                params.stand.level,
                snapshot.tile()
            ),
        };
    }
    if snapshot.bank_component_id() >= 0 {
        return PredicateVerdict::Fail {
            reason: format!(
                "standing_bank_closed: bank component {} is open",
                snapshot.bank_component_id()
            ),
        };
    }
    PredicateVerdict::Pass
}

pub(super) fn eval_bank_exact(
    snapshot: &GameSnapshot,
    params: &BankExactParams,
) -> PredicateVerdict {
    if !snapshot.bank_loaded() {
        return PredicateVerdict::Fail {
            reason: "bank_exact: bank is not loaded".into(),
        };
    }
    let observed = item_totals(snapshot.bank());
    if observed != params.expected {
        return PredicateVerdict::Fail {
            reason: format!(
                "bank_exact: expected {:?}, observed {:?}",
                params.expected, observed
            ),
        };
    }
    PredicateVerdict::Pass
}

pub(super) fn eval_world_speed_changed(
    snapshot: &GameSnapshot,
    params: &WorldSpeedChangedParams,
) -> PredicateVerdict {
    let Some(baseline) = params.baseline.get() else {
        return PredicateVerdict::Fail {
            reason: "world_speed_changed: pre-send chat baseline is absent".into(),
        };
    };
    if crate::quest_fast::tick_speed_confirmed(snapshot, baseline, params.expected_ms) {
        return PredicateVerdict::Pass;
    }
    let detail = match crate::proof::world_speed_confirmation_after(snapshot, baseline) {
        Some((actual, seq)) => format!(
            "world_speed_changed: expected {}ms after baseline {baseline}, observed {actual}ms at seq {seq}",
            params.expected_ms
        ),
        None => format!(
            "world_speed_changed: no fresh exact {}ms system-chat confirmation after baseline {baseline}",
            params.expected_ms
        ),
    };
    PredicateVerdict::Fail { reason: detail }
}

pub(super) fn eval_revision_landing_idle(
    ctx: PredicateContext<'_>,
    params: &RevisionLandingIdleParams,
) -> PredicateVerdict {
    let Some(actual_revision) = ctx.actual_revision else {
        return PredicateVerdict::Fail {
            reason: "revision_landing_idle: actual client revision is unavailable".into(),
        };
    };
    if actual_revision != params.expected_revision {
        return PredicateVerdict::Fail {
            reason: format!(
                "revision_landing_idle: expected revision {:?}, observed {:?}",
                params.expected_revision, actual_revision
            ),
        };
    }
    if !landing_tile_is_accepted(ctx, params) {
        return PredicateVerdict::Fail {
            reason: format!(
                "revision_landing_idle: tile {:?} is not in accepted landing tiles {:?}",
                ctx.snapshot.tile(),
                params.accepted_tiles
            ),
        };
    }
    if !Proof::NoActiveContinue.check(ctx.snapshot, None) {
        return PredicateVerdict::Fail {
            reason: "revision_landing_idle: active continue dialogue is present".into(),
        };
    }
    PredicateVerdict::Pass
}

/// True when the live tile is one of the accepted landing tiles.
fn landing_tile_is_accepted(ctx: PredicateContext<'_>, params: &RevisionLandingIdleParams) -> bool {
    let Some((x, z, level)) = ctx.snapshot.tile() else {
        return false;
    };
    params
        .accepted_tiles
        .iter()
        .any(|tile| (tile.x, tile.z, tile.level) == (x, z, level))
}
