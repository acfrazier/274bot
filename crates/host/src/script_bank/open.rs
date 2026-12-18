//! Opening the bank the player stands at: NPC tellers first, then booths,
//! with a `Use-quickly` loc fallback.

use api::interact::Driver;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::bank_fetch::SAME_BANK;
use nav_planner::world::NavWorld;

use script::bank::ops;

/// Open the bank the player stands at, by the packed stands of the one
/// bank building ([`SAME_BANK`]) nearest `here`: a teller in the scene
/// first (its packed op), then that building's booths nearest `here`
/// first, so the booth the player stands at is the one used.
pub(crate) fn open_bank_at_here<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    if let Some(world) = world {
        if !world.banks().is_empty() {
            return open_nearby_bank(driver, snapshot, here, world);
        }
    }
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    for loc in snapshot.locs() {
        if let Some(op) = ops::op_slot(
            loc,
            api::domain::BANK_QUICK_ACTION,
            ops::LabelMatch::Normalized,
        ) {
            return matches!(
                ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(op)),
                SendResult::Sent { .. }
            );
        }
    }
    false
}

fn open_nearby_bank<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    world: &NavWorld,
) -> bool {
    use nav_planner::pack::BankAccess;
    let mut stands: Vec<&nav_planner::pack::BankStand> = world.banks().iter().collect();
    if let Some((hx, hz, hl)) = here {
        stands.sort_by_key(|s| {
            (
                i32::from(s.tile.level != hl),
                (s.tile.x - hx).abs().max((s.tile.z - hz).abs()),
            )
        });
    }
    let nearest = stands[0];
    let cluster: Vec<&nav_planner::pack::BankStand> = stands
        .iter()
        .copied()
        .filter(|s| {
            s.tile.level == nearest.tile.level
                && (s.tile.x - nearest.tile.x)
                    .abs()
                    .max((s.tile.z - nearest.tile.z).abs())
                    <= SAME_BANK
        })
        .collect();
    for stand in cluster
        .iter()
        .filter(|s| matches!(s.access, BankAccess::Npc { .. }))
    {
        if let BankAccess::Npc { name, op, choose } = &stand.access {
            let target = NpcBankTarget {
                stand: stand.tile,
                name,
                op: *op,
                choose: choose.as_deref(),
            };
            if open_npc_bank_at_here(driver, snapshot, here, &target) {
                return true;
            }
        }
    }
    for stand in cluster
        .iter()
        .filter(|s| matches!(s.access, BankAccess::Booth { .. }))
    {
        if open_booth_stand(driver, snapshot, stand) {
            return true;
        }
    }
    false
}

fn open_booth_stand<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    stand: &nav_planner::pack::BankStand,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    let Some(loc) = ops::booth_at(snapshot.locs(), stand.tile, None) else {
        return false;
    };
    let Some(slot) = ops::op_slot(
        loc,
        api::domain::BANK_QUICK_ACTION,
        ops::LabelMatch::Normalized,
    ) else {
        return false;
    };
    matches!(
        ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(slot)),
        SendResult::Sent { .. }
    )
}

/// The NPC teller target of one packed `BankAccess::Npc` stand.
struct NpcBankTarget<'a> {
    stand: WorldTile,
    name: &'a str,
    op: i32,
    choose: Option<&'a str>,
}

fn open_npc_bank_at_here<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    target: &NpcBankTarget<'_>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    if let Some(want) = target.choose.map(str::trim).filter(|s| !s.is_empty()) {
        let want = want.to_lowercase();
        if let Some(option) = snapshot
            .chat_options()
            .iter()
            .position(|row| !row.text.is_empty() && row.text.to_lowercase().contains(&want))
        {
            return matches!(
                ix.answer_choice(i32::try_from(option + 1).unwrap_or(i32::MAX)),
                SendResult::Sent { .. }
            );
        }
        if snapshot.chat_continue_component_id() >= 0 {
            return matches!(ix.continue_dialog(None), SendResult::Sent { .. });
        }
    }
    let Some(npc) = teller_pick(snapshot.npcs(), here, target.stand, target.name) else {
        return false;
    };
    let slot = packed_teller_slot(npc, target.op);
    let Some(slot) = slot else {
        return false;
    };
    matches!(
        ix.interact(OpTarget::Npc(npc), ActionSpec::Operation(slot)),
        SendResult::Sent { .. }
    )
}

fn packed_teller_slot(npc: &api::snapshot::NpcView, op: i32) -> Option<i32> {
    ops::packed_op(npc, op).or_else(|| ops::op_slot(npc, "Bank", ops::LabelMatch::Normalized))
}

/// The host teller pick for an already nav-chosen `stand`: named `name`
/// (trimmed, ASCII-folded), within [`SAME_BANK`] of the stand or 10 of the
/// player's network path head (Chebyshev, with plane mismatches infinitely
/// far); the smallest `(d_stand, d_here, index)` key wins. This is
/// BankBudget's stand policy, not `bank::npc::banker_scan`'s scene-order
/// policy.
fn teller_pick<'a>(
    npcs: &'a [api::snapshot::NpcView],
    here: Option<(i32, i32, i32)>,
    stand: WorldTile,
    name: &str,
) -> Option<&'a api::snapshot::NpcView> {
    let wanted = name.trim();
    let here = here.map(|(x, z, level)| WorldTile { x, z, level });
    let mut best: Option<(&api::snapshot::NpcView, (i32, i32, usize))> = None;
    for npc in npcs {
        if !teller_name_matches(npc, wanted) {
            continue;
        }
        let key = teller_key(npc, stand, here);
        if key.0 > SAME_BANK && key.1 > 10 {
            continue;
        }
        if best.is_none_or(|(_, best_key)| key < best_key) {
            best = Some((npc, key));
        }
    }
    best.map(|(npc, _)| npc)
}

fn teller_name_matches(npc: &api::snapshot::NpcView, wanted: &str) -> bool {
    npc.name
        .as_deref()
        .is_some_and(|got| got.trim().eq_ignore_ascii_case(wanted))
}

fn teller_key(
    npc: &api::snapshot::NpcView,
    stand: WorldTile,
    here: Option<WorldTile>,
) -> (i32, i32, usize) {
    let d_stand = api::query::chebyshev_to(npc.network, stand);
    let d_here = match here {
        Some(here) => api::query::chebyshev_to(npc.network, here),
        None => i32::MAX,
    };
    (d_stand, d_here, npc.index)
}
