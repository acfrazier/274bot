//! The snapshot proof readers: each [`SnapshotProof`] variant read against
//! the current game state and the run's journal marks.

use api::game_data::SelectedGameData;
use api::snapshot::{ActorKind, GameSnapshot, WorldTile};

use crate::file_journal::{FileJournal, MarkData};

use super::container::Container;
use super::journal_check::{mark_slots, JournalRead};
use super::root_domain::{action_matches, has_action};
use super::snapshot_proof::SnapshotProof;

pub(super) fn snapshot_proof_check(
    proof: &SnapshotProof,
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    journal: &FileJournal,
    session: u64,
) -> Result<bool, String> {
    let result = snapshot_item_checks(proof, snapshot)
        .or(snapshot_actor_checks(proof, snapshot)?)
        .or(snapshot_progress_checks(proof, snapshot, journal, session)?)
        .or(snapshot_inventory_checks(
            proof, snapshot, selected, journal, session,
        )?)
        .ok_or_else(|| format!("unhandled snapshot proof {proof:?}"))?;
    Ok(result)
}

/// Container and ground-item snapshot proofs: item-id totals and the
/// "no such ids nearby" absence checks.
fn snapshot_item_checks(proof: &SnapshotProof, snapshot: &GameSnapshot) -> Option<bool> {
    match proof {
        SnapshotProof::ItemIdAny { ids, count } => Some(
            Container::Inventory
                .items(snapshot)
                .is_some_and(|items| item_ids_total(items, ids) >= i64::from(*count)),
        ),
        SnapshotProof::BankItemIdAny { ids, count } => Some(
            Container::Bank
                .items(snapshot)
                .is_some_and(|items| item_ids_total(items, ids) >= i64::from(*count)),
        ),
        SnapshotProof::NpcIdsAbsentNear { ids, radius } => {
            Some(snapshot.tile().is_some_and(|(x, z, level)| {
                !npcs_near_absent(snapshot, WorldTile { x, z, level }, ids, *radius)
            }))
        }
        SnapshotProof::GroundItemIdsAbsentNear {
            ids,
            x,
            z,
            level,
            radius,
        } => Some(ground_item_ids_absent_near(
            snapshot, ids, *x, *z, *level, *radius,
        )),
        _ => None,
    }
}

/// Actor-presence snapshot proofs: npc and loc matching, name targeting and
/// the loc-action window.
fn snapshot_actor_checks(
    proof: &SnapshotProof,
    snapshot: &GameSnapshot,
) -> Result<Option<bool>, String> {
    let result = match proof {
        SnapshotProof::Npc {
            type_id,
            near,
            radius,
            index,
            form,
            options,
            no_option,
            sequence,
            frame,
            present,
        } => npc_present(
            snapshot,
            &NpcMatch {
                type_id: *type_id,
                center: near.as_ref(),
                radius: *radius,
                index: *index,
                form: *form,
                options,
                no_option: no_option.as_ref(),
                sequence: *sequence,
                frame: *frame,
            },
            *present,
        )?,
        SnapshotProof::Loc {
            at,
            name,
            form,
            options,
            first_option,
            no_option,
        } => {
            if !snapshot.ingame() || snapshot.scene_state() != 2 {
                return Ok(Some(false));
            }
            loc_presence_check(
                snapshot,
                &LocMatch {
                    at,
                    name: name.as_ref(),
                    form: *form,
                    options,
                    first_option: first_option.as_ref(),
                    no_option: no_option.as_ref(),
                },
            )
        }
        SnapshotProof::NpcNameNear {
            name,
            x,
            z,
            level,
            radius,
        } => npc_name_near(snapshot, name, *x, *z, *level, *radius),
        SnapshotProof::NpcNameTargetingLocal { name } => npc_name_targeting_local(snapshot, name),
        SnapshotProof::LocalTargetingNpcName { name } => local_targeting_npc_name(snapshot, name),
        SnapshotProof::NpcNameUnengagedInSight { name, radius } => {
            npc_unengaged_in_sight(snapshot, name, *radius)
        }
        SnapshotProof::LocActionNear {
            id,
            x,
            z,
            level,
            radius,
            action,
            present,
        } => {
            if !snapshot.ingame() || snapshot.scene_state() != 2 {
                return Ok(Some(false));
            }
            loc_action_present(
                snapshot,
                *id,
                WorldTile {
                    x: *x,
                    z: *z,
                    level: *level,
                },
                *radius,
                action,
                *present,
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

/// Whether any observed loc satisfies the wanted selectors.
fn loc_presence_check(snapshot: &GameSnapshot, wanted: &LocMatch<'_>) -> bool {
    snapshot.locs().iter().any(|loc| loc_matches(loc, wanted))
}

/// Whether a loc with the wanted action is present (or absent) near a tile.
fn loc_action_present(
    snapshot: &GameSnapshot,
    id: i32,
    tile: WorldTile,
    radius: i32,
    action: &str,
    present: bool,
) -> bool {
    let found = snapshot.locs().iter().any(|loc| {
        loc.id == id
            && loc.tile.level == tile.level
            && (loc.tile.x - tile.x).abs().max((loc.tile.z - tile.z).abs()) <= radius
            && has_action(loc.actions.iter().flatten().map(String::as_str), action)
    });
    found == present
}

/// Journal-and-progress snapshot proofs: quest, chat and xp deltas
/// measured against journal marks.
fn snapshot_progress_checks(
    proof: &SnapshotProof,
    snapshot: &GameSnapshot,
    journal: &FileJournal,
    session: u64,
) -> Result<Option<bool>, String> {
    let result = match proof {
        SnapshotProof::QuestDone { name } => nav_planner::WorldState::from_snapshot(snapshot)
            .quests
            .contains(name.as_str()),
        SnapshotProof::VisitedWithin {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => {
            crate::proof::visited_within_contains(snapshot, *min_x, *max_x, *min_z, *max_z, *level)
        }
        SnapshotProof::Chat { needle } => snapshot
            .chat_lines()
            .first()
            .is_some_and(|line| line.text.contains(needle.as_str())),
        SnapshotProof::FreshTutorial { since } => {
            let baseline = journal
                .get_mark(*since, session)?
                .chat_sequence
                .unwrap_or(i32::MIN);
            crate::proof::fresh_chat_contains(
                snapshot,
                baseline,
                crate::tutorial::TUTORIAL_CHAT_NEEDLE,
            )
        }
        SnapshotProof::FreshChat { needle, since }
        | SnapshotProof::FreshChatSincePreviousStep { needle, since } => {
            let baseline = journal
                .get_mark(*since, session)?
                .chat_sequence
                .unwrap_or(i32::MIN);
            crate::proof::fresh_chat_contains(snapshot, baseline, needle)
        }
        SnapshotProof::FreshQuestCompletion {
            chat_needle,
            main_root_component_id,
            component_id,
            text,
            since,
        } => fresh_quest_completion_check(
            JournalRead {
                journal,
                session,
                snapshot,
            },
            chat_needle,
            *main_root_component_id,
            *component_id,
            text,
            *since,
        )?,
        SnapshotProof::StatXpGain { id, min, since }
        | SnapshotProof::FreshStatXpGain { id, min, since } => {
            xp_delta(journal, session, snapshot, *id, *since)?
                .is_some_and(|delta| delta >= i64::from(*min))
        }
        SnapshotProof::XpDelta { id, min, since } => {
            snapshot.ingame()
                && snapshot.scene_state() == 2
                && xp_delta(journal, session, snapshot, *id, *since)?
                    .is_some_and(|delta| delta >= i64::from(*min))
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

/// Inventory-delta and clue-replacement proofs measured against marks.
fn snapshot_inventory_checks(
    proof: &SnapshotProof,
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    journal: &FileJournal,
    session: u64,
) -> Result<Option<bool>, String> {
    let result = match proof {
        SnapshotProof::ProductDelta { id, count, since } => inventory_delta_check(
            JournalRead {
                journal,
                session,
                snapshot,
            },
            *id,
            *count,
            *since,
            false,
        )?,
        SnapshotProof::InputConsumed { id, count, since } => inventory_delta_check(
            JournalRead {
                journal,
                session,
                snapshot,
            },
            *id,
            *count,
            *since,
            true,
        )?,
        SnapshotProof::ClueReplaced { seeded, since } => {
            clue_replaced(snapshot, selected, journal, session, *seeded, *since)?
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

/// The inventory-delta proofs compare a mark-time count with the current
/// count; `consumed` picks the subtraction direction.
fn inventory_delta_check(
    read: JournalRead<'_>,
    id: i32,
    count: i32,
    since: u64,
    consumed: bool,
) -> Result<bool, String> {
    let before = mark_inventory_count(read.journal.get_mark(since, read.session)?, id)?;
    let ready = read.snapshot.ingame()
        && read.snapshot.scene_state() == 2
        && read.snapshot.inventory_ready();
    let after = ready
        .then(|| Container::Inventory.total(read.snapshot, id))
        .flatten();
    Ok(after.is_some_and(|after| {
        let delta = if consumed {
            before.saturating_sub(after)
        } else {
            after.saturating_sub(before)
        };
        delta >= i64::from(count)
    }))
}

/// The fresh quest-completion proof reads chat and widgets since a mark.
fn fresh_quest_completion_check(
    read: JournalRead<'_>,
    chat_needle: &str,
    main_root_component_id: i32,
    component_id: i32,
    text: &str,
    since: u64,
) -> Result<bool, String> {
    let baseline = read
        .journal
        .get_mark(since, read.session)?
        .chat_sequence
        .unwrap_or(i32::MIN);
    Ok(crate::proof::fresh_quest_completion_contains(
        &crate::proof::FreshQuestCompletionInputs {
            chat_lines: read.snapshot.chat_lines(),
            widgets: read.snapshot.widgets(),
            baseline,
            chat_needle,
            main_root_component_id,
            component_id,
            text,
        },
    ))
}

fn item_ids_total(items: &[api::snapshot::ItemView], ids: &[i32]) -> i64 {
    items
        .iter()
        .filter(|item| ids.contains(&item.def.id))
        .map(|item| i64::from(item.count))
        .sum()
}

fn npcs_near_absent(snapshot: &GameSnapshot, here: WorldTile, ids: &[usize], radius: i32) -> bool {
    snapshot.npcs().iter().any(|npc| {
        npc_type_in_ids(npc, ids) && api::query::chebyshev_to(here, npc.network) <= radius
    })
}

/// Whether an npc's type id is among the watched ids.
fn npc_type_in_ids(npc: &api::snapshot::NpcView, ids: &[usize]) -> bool {
    npc.r#type.is_some_and(|kind| ids.contains(&kind))
}

fn ground_item_ids_absent_near(
    snapshot: &GameSnapshot,
    ids: &[i32],
    x: i32,
    z: i32,
    level: i32,
    radius: i32,
) -> bool {
    snapshot.ingame()
        && snapshot.scene_state() == 2
        && snapshot
            .tile()
            .is_some_and(|(px, pz, pl)| pl == level && (px - x).abs().max((pz - z).abs()) <= radius)
        && !snapshot.ground_items().iter().any(|item| {
            item.count > 0
                && ids.contains(&item.def.id)
                && item.tile.level == level
                && (item.tile.x - x).abs().max((item.tile.z - z).abs()) <= radius
        })
}

/// The selectors one `npc` proof applies to every observed npc.
struct NpcMatch<'a> {
    type_id: usize,
    center: Option<&'a WorldTile>,
    radius: Option<i32>,
    index: Option<usize>,
    form: Option<usize>,
    options: &'a [String],
    no_option: Option<&'a String>,
    sequence: Option<i32>,
    frame: Option<i32>,
}

fn npc_present(
    snapshot: &GameSnapshot,
    wanted: &NpcMatch<'_>,
    present: bool,
) -> Result<bool, String> {
    let player_tile = if wanted.center.is_none() && wanted.radius.is_some() {
        let Some((x, z, level)) = snapshot.tile() else {
            return Ok(false);
        };
        Some(WorldTile { x, z, level })
    } else {
        None
    };
    let center = wanted.center.or(player_tile.as_ref());
    let found = snapshot
        .npcs()
        .iter()
        .any(|npc| npc_matches(npc, wanted, center));
    Ok(found == present)
}

fn npc_matches(
    npc: &api::snapshot::NpcView,
    wanted: &NpcMatch<'_>,
    center: Option<&WorldTile>,
) -> bool {
    npc.r#type == Some(wanted.type_id)
        && wanted.index.is_none_or(|expected| npc.index == expected)
        && wanted
            .form
            .is_none_or(|expected| npc.r#type == Some(expected))
        && center.is_none_or(|center| {
            api::query::chebyshev_to(*center, npc.network)
                <= wanted.radius.as_ref().copied().unwrap_or(0)
        })
        && wanted
            .options
            .iter()
            .all(|expected| has_action(npc.actions.iter().flatten().map(String::as_str), expected))
        && wanted.no_option.as_ref().is_none_or(|expected| {
            !has_action(npc.actions.iter().flatten().map(String::as_str), expected)
        })
        && wanted
            .sequence
            .is_none_or(|expected| npc.animation == expected)
        && wanted
            .frame
            .is_none_or(|expected| npc.animation_frame == expected)
}

/// The selectors one `loc` proof applies to every observed loc.
struct LocMatch<'a> {
    at: &'a WorldTile,
    name: Option<&'a String>,
    form: Option<i32>,
    options: &'a [String],
    first_option: Option<&'a String>,
    no_option: Option<&'a String>,
}

fn loc_matches(loc: &api::snapshot::LocView, wanted: &LocMatch<'_>) -> bool {
    loc.tile == *wanted.at
        && wanted
            .name
            .as_ref()
            .is_none_or(|expected| loc.name.as_ref() == Some(expected))
        && wanted.form.is_none_or(|expected| loc.id == expected)
        && wanted
            .options
            .iter()
            .all(|expected| has_action(loc.actions.iter().flatten().map(String::as_str), expected))
        && wanted
            .first_option
            .as_ref()
            .is_none_or(|expected| loc_first_option_matches(loc, expected))
        && wanted.no_option.as_ref().is_none_or(|expected| {
            !has_action(loc.actions.iter().flatten().map(String::as_str), expected)
        })
}

/// Whether the loc's first action matches the expected option text.
fn loc_first_option_matches(loc: &api::snapshot::LocView, expected: &str) -> bool {
    loc.actions
        .iter()
        .flatten()
        .next()
        .is_some_and(|actual| action_matches(actual, expected))
}

fn npc_name_near(
    snapshot: &GameSnapshot,
    name: &str,
    x: i32,
    z: i32,
    level: i32,
    radius: i32,
) -> bool {
    snapshot.npcs().iter().any(|npc| {
        npc.name.as_deref() == Some(name)
            && api::query::chebyshev_to(npc.network, WorldTile { x, z, level }) <= radius
    })
}

fn npc_name_targeting_local(snapshot: &GameSnapshot, name: &str) -> bool {
    let slot = if snapshot.self_slot() >= 0 {
        Some(snapshot.self_slot() as usize)
    } else {
        snapshot.local_player().map(|player| player.player.index)
    };
    slot.is_some_and(|slot| npc_targets_local(snapshot, name, slot))
}

fn npc_targets_local(snapshot: &GameSnapshot, name: &str, slot: usize) -> bool {
    snapshot
        .npcs()
        .iter()
        .any(|npc| npc_named_targeting(npc, name, slot))
}

/// Whether an npc carries the given name and targets the local player slot.
fn npc_named_targeting(npc: &api::snapshot::NpcView, name: &str, slot: usize) -> bool {
    npc.name.as_deref() == Some(name)
        && npc
            .target
            .is_some_and(|target| target.kind == ActorKind::Player && target.index == slot)
}

fn local_targeting_npc_name(snapshot: &GameSnapshot, name: &str) -> bool {
    let Some(target) = snapshot
        .local_player()
        .and_then(|player| player.player.actor.target)
    else {
        return false;
    };
    target.kind == ActorKind::Npc
        && snapshot
            .npcs()
            .iter()
            .any(|npc| npc.index == target.index && npc.name.as_deref() == Some(name))
}

fn xp_delta(
    journal: &FileJournal,
    session: u64,
    snapshot: &GameSnapshot,
    id: i32,
    since: u64,
) -> Result<Option<i64>, String> {
    let baseline = journal
        .get_mark(since, session)?
        .xp
        .iter()
        .find(|(skill, _)| *skill == id)
        .map(|(_, xp)| *xp)
        .ok_or("mark has no observed skill")?;
    let current = snapshot
        .stats()
        .iter()
        .find(|stat| stat.index == id)
        .map(|stat| stat.xp);
    Ok(current.map(|current| i64::from(current) - i64::from(baseline)))
}

fn clue_replaced(
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    journal: &FileJournal,
    session: u64,
    seeded: i32,
    since: u64,
) -> Result<bool, String> {
    let before = mark_inventory_count(journal.get_mark(since, session)?, seeded)?;
    let Some(items) = Container::Inventory.items(snapshot) else {
        return Ok(false);
    };
    let after = items
        .iter()
        .filter(|item| item.def.id == seeded)
        .map(|item| i64::from(item.count))
        .sum::<i64>();
    Ok(snapshot.ingame()
        && snapshot.scene_state() == 2
        && before > 0
        && after == 0
        && items
            .iter()
            .any(|item| clue_item_replaced(item, seeded, selected)))
}

fn clue_item_replaced(
    item: &api::snapshot::ItemView,
    seeded: i32,
    selected: &SelectedGameData,
) -> bool {
    item.count > 0
        && item.def.id != seeded
        && selected.items().iter().any(|definition| {
            definition.id == item.def.id
                && matches!(
                    definition.name.as_deref(),
                    Some("Clue scroll") | Some("Casket")
                )
        })
}

pub(super) fn mark_inventory_count(mark: &MarkData, id: i32) -> Result<i64, String> {
    Ok(mark_slots(mark, Container::Inventory)?
        .iter()
        .filter(|(_, object, _)| *object == id)
        .map(|(_, _, count)| i64::from(*count))
        .sum())
}

fn npc_unengaged_in_sight(snapshot: &GameSnapshot, name: &str, radius: i32) -> bool {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};

    let Some((x, z, level)) = snapshot.tile() else {
        return false;
    };
    let scene = snapshot.scene();
    if !snapshot.ingame() || snapshot.scene_state() != 2 || !scene.available || scene.level != level
    {
        return false;
    }
    let flags = |lx: i32, lz: i32| {
        if lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height {
            return None;
        }
        scene
            .collision_flags
            .get((lx * scene.height + lz) as usize)
            .copied()
    };
    let player_tile = WorldTile { x, z, level };
    let player = Footprint {
        lx: x - scene.base_x,
        lz: z - scene.base_z,
        size: 1,
    };
    if flags(player.lx, player.lz).is_none() {
        return false;
    }
    snapshot.npcs().iter().any(|npc| {
        let tile = npc.network;
        let source = Footprint {
            lx: tile.x - scene.base_x,
            lz: tile.z - scene.base_z,
            size: npc.size,
        };
        npc.name.as_deref() == Some(name)
            && tile.level == level
            && api::query::chebyshev_to(tile, player_tile) <= radius
            && !npc.in_combat
            && npc.target.is_none()
            && (npc.total_health == 0 || npc.health > 0)
            && flags(source.lx, source.lz).is_some()
            && has_line_of_sight_local(&flags, source, player)
    })
}
