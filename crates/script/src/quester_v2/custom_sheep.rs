//! Diseased sheep herding handler for Sheep Herder (`custom: "sheep_herd"`).
//!
//! Each `Prod` pushes a diseased sheep 1 tile in `coord_direction(player, sheep)`.
//! Uses direct tile steps (`WalkTo`) near the sheep so moving targets never stall
//! behind cached nav-planner routes, and prods immediately from any pushing side.

use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::chat_is_open;
use super::schema::tile_from_array;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::{NpcView, SnapshotView};
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
struct SheepHerdArgs {
    npc_id: i32,
    spawn_tile: [i32; 3],
    #[serde(default)]
    waypoints: Vec<[i32; 3]>,
    #[serde(default = "default_pen_gate")]
    pen_gate: [i32; 3],
    #[serde(default = "default_pen_area")]
    pen_area: [i32; 5],
}

const fn default_pen_gate() -> [i32; 3] {
    [2593, 3362, 0]
}

const fn default_pen_area() -> [i32; 5] {
    [2595, 3351, 2609, 3364, 0]
}

const TRIGGER_AREA: [i32; 5] = [2592, 3360, 2594, 3363, 0];

pub struct SheepHerdExec {
    npc_id: i32,
    spawn_tile: WorldTile,
    waypoints: Vec<WorldTile>,
    wp_index: usize,
    pen_area: [i32; 5],
    approach: ApproachState,
    emit: PendingEmit,
    start_chat_seq: Option<i32>,
    last_prod_tick: Option<u64>,
    last_walk_tick: Option<u64>,
    last_stand: Option<WorldTile>,
    pinned_index: Option<usize>,
    push_mode: u8,
}

impl SheepHerdExec {
    pub fn from_args(args: &serde_json::Value) -> Result<Self, ActionError> {
        let parsed: SheepHerdArgs = serde_json::from_value(args.clone()).map_err(|err| {
            ActionError::Blocked(Arc::from(format!("sheep_herd invalid args: {err}")))
        })?;
        let mut waypoints: Vec<WorldTile> =
            parsed.waypoints.into_iter().map(tile_from_array).collect();
        waypoints.push(tile_from_array(parsed.pen_gate));
        Ok(Self {
            npc_id: parsed.npc_id,
            spawn_tile: tile_from_array(parsed.spawn_tile),
            waypoints,
            wp_index: 0,
            pen_area: parsed.pen_area,
            approach: ApproachState::default(),
            emit: PendingEmit::new(),
            start_chat_seq: None,
            last_prod_tick: None,
            last_walk_tick: None,
            last_stand: None,
            pinned_index: None,
            push_mode: 0,
        })
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let snapshot = tick.cx.snapshot();
        let since = *self
            .start_chat_seq
            .get_or_insert_with(|| latest_chat_seq(&snapshot));
        if herd_done_chat(&snapshot, since) {
            return Ok(StepPoll::Done);
        }
        if chat_is_open(&snapshot) {
            self.emit.send(
                tick.actions,
                &mut tick.cx,
                InteractReq::ContinueDialog { component_id: None },
            );
            return Ok(idle());
        }
        let Some(sheep) = find_sheep(&snapshot, self.npc_id, self.pinned_index, self.pen_area)
        else {
            self.pinned_index = None;
            return self.walk_far(self.spawn_tile, 4, tick, walk_opts);
        };
        if in_pen(sheep.tile, self.pen_area) {
            return Ok(StepPoll::Done);
        }
        self.pinned_index = Some(sheep.index);
        self.push_sheep(sheep, tick, walk_opts)
    }

    fn push_sheep(
        &mut self,
        sheep: NpcView,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let here = tick.cx.snapshot().here().map(|h| h.value);
        let now = tick.cx.evidence().tick;
        let on_trigger = in_pen(sheep.tile, TRIGGER_AREA);
        let goal_wp = self.current_waypoint(sheep.tile);
        let stand = if on_trigger {
            trigger_stand(sheep.tile, self.push_mode)
        } else {
            push_tile(sheep.tile, goal_wp, self.push_mode)
        };
        let ready = here.is_some_and(|h| {
            if on_trigger {
                h.level == sheep.tile.level && cheb_dist(h, sheep.tile) == 1 && h.x <= 2594
            } else {
                h == stand || is_pushing_side(h, sheep.tile, goal_wp)
            }
        });
        if !ready {
            return self.step_to_stand(stand, here, now, tick, walk_opts);
        }
        if self
            .last_prod_tick
            .is_none_or(|t| now.saturating_sub(t) >= 2)
        {
            self.send_prod(sheep, now, tick);
        }
        Ok(idle())
    }

    fn current_waypoint(&mut self, sheep_tile: WorldTile) -> WorldTile {
        let mut goal_wp = self.waypoints[self.wp_index.min(self.waypoints.len() - 1)];
        if self.wp_index + 1 < self.waypoints.len() && cheb_dist(sheep_tile, goal_wp) <= 1 {
            self.wp_index += 1;
            goal_wp = self.waypoints[self.wp_index];
        }
        goal_wp
    }

    fn step_to_stand(
        &mut self,
        stand: WorldTile,
        here: Option<WorldTile>,
        now: u64,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if here.is_some_and(|h| h.level == stand.level && cheb_dist(h, stand) <= 14) {
            if self.last_stand == Some(stand)
                && self
                    .last_walk_tick
                    .is_some_and(|t| now.saturating_sub(t) < 3)
            {
                return Ok(idle());
            }
            if self.last_stand == Some(stand)
                && self
                    .last_walk_tick
                    .is_some_and(|t| now.saturating_sub(t) >= 4)
            {
                self.push_mode = (self.push_mode + 1) % 3;
            }
            let req = InteractReq::WalkTo {
                x: stand.x,
                z: stand.z,
                level: stand.level,
            };
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.last_stand = Some(stand);
                self.last_walk_tick = Some(now);
            }
            return Ok(idle());
        }
        if self.last_stand != Some(stand) {
            self.last_stand = Some(stand);
            self.approach.reset();
        }
        let goal = ApproachGoal {
            tile: Some(stand),
            radius: 0,
            require_reach: false,
            loc_id: None,
        };
        if poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )
        .is_err()
        {
            self.push_mode = (self.push_mode + 1) % 3;
            self.last_stand = None;
            self.approach.reset();
        }
        Ok(idle())
    }

    fn send_prod(&mut self, sheep: NpcView, now: u64, tick: &mut NativeTick<'_>) {
        let req = InteractReq::Npc {
            index: Some(sheep.index as i32),
            name: sheep.name.unwrap_or_else(|| "Diseased sheep".to_owned()),
            action: "Prod".to_owned(),
        };
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.last_prod_tick = Some(now);
            self.push_mode = 0;
            self.approach.reset();
        }
    }

    fn walk_far(
        &mut self,
        target: WorldTile,
        radius: i32,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let goal = ApproachGoal {
            tile: Some(target),
            radius,
            require_reach: false,
            loc_id: None,
        };
        let _ = poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )?;
        Ok(idle())
    }
}

const fn cheb_dist(a: WorldTile, b: WorldTile) -> i32 {
    let dx = (a.x - b.x).abs();
    let dz = (a.z - b.z).abs();
    if dx > dz {
        dx
    } else {
        dz
    }
}

fn push_tile(sheep: WorldTile, gate: WorldTile, mode: u8) -> WorldTile {
    let diff_x = gate.x - sheep.x;
    let diff_z = gate.z - sheep.z;
    let dx = diff_x.signum();
    let dz = diff_z.signum();
    let (primary, secondary) = if diff_x.abs() >= diff_z.abs() && dx != 0 {
        ((-dx, 0), if dz != 0 { (0, -dz) } else { (-dx, -dz) })
    } else if dz != 0 {
        ((0, -dz), if dx != 0 { (-dx, 0) } else { (-dx, -dz) })
    } else {
        ((-dx, -dz), (-dx, -dz))
    };
    let (step_x, step_z) = match mode {
        1 => secondary,
        2 => (-dx, -dz),
        _ => primary,
    };
    WorldTile {
        x: sheep.x + step_x,
        z: sheep.z + step_z,
        level: sheep.level,
    }
}

fn is_pushing_side(here: WorldTile, sheep: WorldTile, gate: WorldTile) -> bool {
    if here.level != sheep.level || cheb_dist(here, sheep) != 1 {
        return false;
    }
    let rx = sheep.x - here.x;
    let rz = sheep.z - here.z;
    let dx = (gate.x - sheep.x).signum();
    let dz = (gate.z - sheep.z).signum();
    (rx == 0 || rx == dx)
        && (rz == 0 || rz == dz)
        && ((dx != 0 && rx == dx) || (dz != 0 && rz == dz))
}

fn trigger_stand(sheep: WorldTile, mode: u8) -> WorldTile {
    let (dx, dz) = match mode % 3 {
        1 => (0, 1),
        2 => (0, -1),
        _ => (-1, 0),
    };
    WorldTile {
        x: sheep.x + dx,
        z: sheep.z + dz,
        level: sheep.level,
    }
}

fn find_sheep(
    snapshot: &SnapshotView<'_>,
    npc_id: i32,
    pinned: Option<usize>,
    pen_area: [i32; 5],
) -> Option<NpcView> {
    let npcs = snapshot.npcs()?.value;
    let here = snapshot.here().map(|h| h.value);
    let mut best: Option<(i32, NpcView)> = None;
    for npc in npcs {
        if npc.r#type.and_then(|t| i32::try_from(t).ok()) != Some(npc_id) {
            continue;
        }
        if in_pen(npc.tile, pen_area) {
            return Some(npc.clone());
        }
        if pinned == Some(npc.index) {
            return Some(npc.clone());
        }
        let dist = here.map_or(0, |h| cheb_dist(h, npc.tile));
        if best.as_ref().is_none_or(|(d, _)| dist < *d) {
            best = Some((dist, npc.clone()));
        }
    }
    best.map(|(_, n)| n)
}

const fn in_pen(tile: WorldTile, area: [i32; 5]) -> bool {
    tile.level == area[4]
        && tile.x >= area[0]
        && tile.x <= area[2]
        && tile.z >= area[1]
        && tile.z <= area[3]
}

fn herd_done_chat(snapshot: &SnapshotView<'_>, since_seq: i32) -> bool {
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let found = lines.value.iter().any(|r| {
        let lower = r.text.to_ascii_lowercase();
        lower.contains("jumps over the gate")
            || lower.contains("already in the enclosure")
            || lower.contains("already disposed of this sheep")
    });
    found
}
