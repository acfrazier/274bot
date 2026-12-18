use super::model::{AuditQuestDoc, AuditStep};
use super::{AuditFinding, AuditWorld};

pub fn check_quest_map(world: &AuditWorld, doc: &AuditQuestDoc, out: &mut Vec<AuditFinding>) {
    for (si, seq) in doc.sequences.iter().enumerate() {
        for (ti, step) in seq.steps.iter().enumerate() {
            let ctx = format!("seq[{si}](s={}).step[{ti}]", seq.stage);
            check_step_map(world, step, &ctx, out);
        }
    }
}

fn check_step_map(world: &AuditWorld, step: &AuditStep, ctx: &str, out: &mut Vec<AuditFinding>) {
    match step {
        AuditStep::Interact {
            target_kind,
            name,
            id,
            action,
            tile,
            radius,
            ..
        } => {
            if target_kind == "loc" {
                check_loc(
                    world,
                    LocQuery {
                        id: *id,
                        name: name.as_deref(),
                        action: Some(action.as_str()),
                        tile: *tile,
                        radius: *radius,
                    },
                    ctx,
                    out,
                );
            } else if target_kind == "npc" {
                check_npc(
                    world,
                    NpcQuery {
                        id: *id,
                        name: name.as_deref(),
                        tile: *tile,
                        radius: *radius,
                    },
                    ctx,
                    out,
                );
            }
        }
        AuditStep::Use {
            target_kind,
            target,
            target_id,
            tile,
            radius,
            ..
        } => {
            if target_kind == "loc" {
                check_loc(
                    world,
                    LocQuery {
                        id: *target_id,
                        name: target.as_deref(),
                        action: None,
                        tile: *tile,
                        radius: *radius,
                    },
                    ctx,
                    out,
                );
            } else if target_kind == "npc" {
                check_npc(
                    world,
                    NpcQuery {
                        id: *target_id,
                        name: target.as_deref(),
                        tile: *tile,
                        radius: *radius,
                    },
                    ctx,
                    out,
                );
            }
        }
        AuditStep::Talk {
            npc,
            npc_id,
            tile,
            radius,
            continue_only,
            ..
        } if !continue_only => {
            check_npc(
                world,
                NpcQuery {
                    id: *npc_id,
                    name: npc.as_deref(),
                    tile: *tile,
                    radius: *radius,
                },
                ctx,
                out,
            );
        }
        AuditStep::Combat {
            npc,
            npc_id,
            tile,
            radius,
            ..
        } => {
            check_npc(
                world,
                NpcQuery {
                    id: *npc_id,
                    name: npc.as_deref(),
                    tile: *tile,
                    radius: *radius,
                },
                ctx,
                out,
            );
        }
        _ => {}
    }
}

struct LocQuery<'a> {
    id: Option<i32>,
    name: Option<&'a str>,
    action: Option<&'a str>,
    tile: Option<[i32; 3]>,
    radius: i32,
}

fn check_loc(world: &AuditWorld, q: LocQuery<'_>, ctx: &str, out: &mut Vec<AuditFinding>) {
    let Some(tile) = q.tile else {
        return;
    };
    let ids = world.resolve_loc_ids(q.id, q.name, q.action);
    if ids.is_empty() {
        out.push(AuditFinding::new(
            "LOC-UNKNOWN",
            ctx,
            format!(
                "no cache loc matches id={:?} name={:?} op={:?}",
                q.id, q.name, q.action
            ),
        ));
        return;
    }
    let max_d = (q.radius + 6).max(10);
    let best = world.nearest_loc_placement(&ids, tile);
    match best {
        Some((dist, pl)) if dist <= max_d => {
            let _ = pl;
        }
        Some((dist, pl)) => out.push(AuditFinding::new(
            "LOC-TILE",
            ctx,
            format!(
                "loc {:?} (id={:?}) not within {max_d} of {:?}; nearest in .jm2 is id={} ({}) at [{},{},{}] (dist={dist})",
                q.name,
                q.id,
                tile,
                pl.id,
                world.loc_label(pl.id),
                pl.x,
                pl.z,
                pl.level
            ),
        )),
        None => {
            if let Some(pl) = world.nearest_loc_any_level(&ids, tile) {
                out.push(AuditFinding::new(
                    "LOC-TILE",
                    ctx,
                    format!(
                        "loc {:?} (id={:?}) absent on level {} near {:?}; nearest on level {} is id={} ({}) at [{},{},{}]",
                        q.name,
                        q.id,
                        tile[2],
                        tile,
                        pl.level,
                        pl.id,
                        world.loc_label(pl.id),
                        pl.x,
                        pl.z,
                        pl.level
                    ),
                ));
            }
        }
    }
}

struct NpcQuery<'a> {
    id: Option<i32>,
    name: Option<&'a str>,
    tile: Option<[i32; 3]>,
    radius: i32,
}

fn check_npc(world: &AuditWorld, q: NpcQuery<'_>, ctx: &str, out: &mut Vec<AuditFinding>) {
    let Some(tile) = q.tile else {
        return;
    };
    let ids = world.resolve_npc_ids(q.id, q.name);
    if ids.is_empty() {
        out.push(AuditFinding::new(
            "NPC-UNKNOWN",
            ctx,
            format!("no cache NPC matches id={:?} name={:?}", q.id, q.name),
        ));
        return;
    }
    let max_d = (q.radius + 14).max(20);
    match world.nearest_npc_placement(&ids, tile) {
        Some((dist, _)) if dist <= max_d => {}
        Some((dist, pl)) => out.push(AuditFinding::new(
            "NPC-TILE",
            ctx,
            format!(
                "NPC {:?} (id={:?}) not within {max_d} of {tile:?}; nearest spawn in .jm2 is id={} ({}) at [{},{},{}] (dist={dist})",
                q.name,
                q.id,
                pl.id,
                world.npc_label(pl.id),
                pl.x,
                pl.z,
                pl.level
            ),
        )),
        None => {
            if let Some(pl) = world.nearest_npc_any_level(&ids, tile) {
                out.push(AuditFinding::new(
                    "NPC-TILE",
                    ctx,
                    format!(
                        "NPC {:?} (id={:?}) absent on level {} near {tile:?}; nearest on level {} is id={} ({}) at [{},{},{}]",
                        q.name,
                        q.id,
                        tile[2],
                        pl.level,
                        pl.id,
                        world.npc_label(pl.id),
                        pl.x,
                        pl.z,
                        pl.level
                    ),
                ));
            }
        }
    }
}

pub fn op_matches(have: &str, want: &str) -> bool {
    let mut a = have
        .bytes()
        .filter(|b| !matches!(b, b'-' | b'_' | b' '))
        .map(|b| b.to_ascii_lowercase());
    let mut b = want
        .bytes()
        .filter(|b| !matches!(b, b'-' | b'_' | b' '))
        .map(|b| b.to_ascii_lowercase());
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}
