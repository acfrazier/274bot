use super::model::{AuditQuestDoc, AuditStep};
use super::{AuditFinding, AuditWorld};
use api::snapshot::WorldTile;
use nav_planner::router::{find_first_with, FindOptions};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;

pub fn check_quest_nav(world: &AuditWorld, doc: &AuditQuestDoc, out: &mut Vec<AuditFinding>) {
    let Some(nav) = world.nav.as_ref() else {
        return;
    };
    let state = permissive_world_state(doc);
    let opts = FindOptions {
        allow_wilderness: doc.allow_wilderness,
        ..FindOptions::default()
    };
    let mut prev: Option<PrevTile> = None;
    for (si, seq) in doc.sequences.iter().enumerate() {
        for (ti, step) in seq.steps.iter().enumerate() {
            let ctx = format!("seq[{si}](s={}).step[{ti}]", seq.stage);
            let Some((raw_tile, radius)) = step.tile_and_radius() else {
                if matches!(step, AuditStep::Custom { .. }) {
                    prev = None;
                }
                continue;
            };
            let to = WorldTile {
                x: raw_tile[0],
                z: raw_tile[1],
                level: raw_tile[2],
            };
            check_wilderness_flag(doc, to, &ctx, out);
            let goals = walkable_ring(nav, to, radius.clamp(2, 5));
            if goals.is_empty() {
                out.push(AuditFinding::new(
                    "NAV-BLOCKED",
                    &ctx,
                    format!(
                        "target tile [{},{},{}] has no walkable tile within radius {}",
                        to.x,
                        to.z,
                        to.level,
                        radius.clamp(2, 5)
                    ),
                ));
                prev = None;
                continue;
            }
            let site = GoalSite {
                tile: to,
                radius,
                ctx: &ctx,
            };
            let ctx_env = NavEnv {
                nav,
                state: &state,
                opts,
            };
            let landed = check_step_leg(ctx_env, prev.as_ref(), &goals, site, out);
            prev = Some(PrevTile {
                ctx,
                tile: landed.unwrap_or(goals[0]),
                radius,
                may_transport: step_may_transport(step),
            });
        }
    }
}

struct NavEnv<'a> {
    nav: &'a NavWorld,
    state: &'a WorldState,
    opts: FindOptions,
}

struct PrevTile {
    ctx: String,
    tile: WorldTile,
    radius: i32,
    may_transport: bool,
}

struct GoalSite<'a> {
    tile: WorldTile,
    radius: i32,
    ctx: &'a str,
}

fn check_step_leg(
    env: NavEnv<'_>,
    prev: Option<&PrevTile>,
    goals: &[WorldTile],
    site: GoalSite<'_>,
    out: &mut Vec<AuditFinding>,
) -> Option<WorldTile> {
    let p = prev?;
    if tiles_close(p.tile, site.tile, site.radius.max(p.radius) + 3) {
        return None;
    }
    if p.may_transport && crosses_zone(p.tile, site.tile) {
        return None;
    }
    let search = find_first_with(
        &env.nav.collision,
        &env.nav.graph,
        p.tile,
        goals,
        env.opts,
        env.state,
    );
    match search.into_route() {
        Ok(route) => Some(route.dest),
        Err(err) => {
            out.push(AuditFinding::new(
                "NAV-NOPATH",
                site.ctx,
                format!(
                    "no nav path from {} [{},{},{}] -> [{},{},{}] (r={}): {err:?}",
                    p.ctx,
                    p.tile.x,
                    p.tile.z,
                    p.tile.level,
                    site.tile.x,
                    site.tile.z,
                    site.tile.level,
                    site.radius
                ),
            ));
            None
        }
    }
}

fn check_wilderness_flag(
    doc: &AuditQuestDoc,
    to: WorldTile,
    ctx: &str,
    out: &mut Vec<AuditFinding>,
) {
    let in_wildy = to.level == 0 && (2944..=3392).contains(&to.x) && (3525..6400).contains(&to.z);
    if in_wildy && !doc.allow_wilderness {
        out.push(AuditFinding::new(
            "NAV-WILDY",
            ctx,
            format!(
                "tile [{},{},{}] is in Wilderness but quest header has allow_wilderness=false",
                to.x, to.z, to.level
            ),
        ));
    }
}

const fn step_may_transport(step: &AuditStep) -> bool {
    matches!(
        step,
        AuditStep::Interact { .. }
            | AuditStep::Talk { .. }
            | AuditStep::Use { .. }
            | AuditStep::Custom { .. }
    )
}

const fn crosses_zone(a: WorldTile, b: WorldTile) -> bool {
    if a.level != b.level {
        return true;
    }
    if (a.z >= 6400) != (b.z >= 6400) {
        return true;
    }
    (a.x - b.x).abs() > 200 || (a.z - b.z).abs() > 200
}

pub(super) fn walkable_ring(nav: &NavWorld, center: WorldTile, radius: i32) -> Vec<WorldTile> {
    let mut out = Vec::new();
    for d in 0..=radius {
        for dx in -d..=d {
            for dz in -d..=d {
                if dx.abs().max(dz.abs()) != d {
                    continue;
                }
                let t = WorldTile {
                    x: center.x + dx,
                    z: center.z + dz,
                    level: center.level,
                };
                if nav.collision.walkable(t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

const fn tiles_close(a: WorldTile, b: WorldTile, dist: i32) -> bool {
    a.level == b.level && (a.x - b.x).abs() <= dist && (a.z - b.z).abs() <= dist
}

fn permissive_world_state(doc: &AuditQuestDoc) -> WorldState {
    let mut state = WorldState::empty().with_map_members(doc.members || true);
    state.admit_unknown_quest_gates = true;
    state.bypass_quest = Some(api::selected::QuestBypass {
        quest: std::sync::Arc::from(doc.id.as_str()),
        stage: None,
    });
    for skill in 0..21 {
        state.stats.insert(skill, 99);
    }
    state.inv.insert(995, 100_000);
    state.inventory_ready = true;
    state.equipment_ready = true;
    state
}
