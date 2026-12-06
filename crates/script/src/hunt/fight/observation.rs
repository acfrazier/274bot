//! The Fight observation: one borrowed snapshot of the scene rows a fight
//! step reads — the npc list, the inventory names, the self facts — plus
//! the sighting map rows Fight keeps between passes.

use super::Tile;
use crate::hunt::scene::{self, NpcRef, Scene};
use std::ops::ControlFlow;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct FightNpc {
    pub index: i32,
    pub id: i32,
    pub name: String,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub nx: i32,
    pub nz: i32,
    pub size: i32,
    pub distance: i32,
    pub health: i32,
    pub in_combat: bool,
    pub actions: Vec<String>,
    pub target_kind: i32,
    pub target_index: i32,
}

impl FightNpc {
    /// One owned copy of a borrowed scene row: the name and the action
    /// labels become this observation's own strings.
    pub(super) fn from_ref(n: NpcRef<'_>) -> Self {
        Self {
            index: n.index,
            id: n.id,
            name: n.name.to_string(),
            x: n.x,
            z: n.z,
            level: n.level,
            nx: n.nx,
            nz: n.nz,
            size: n.size,
            distance: n.distance,
            health: n.health,
            in_combat: n.in_combat,
            actions: n.actions.iter().map(|action| action.to_string()).collect(),
            target_kind: n.target_kind,
            target_index: n.target_index,
        }
    }

    /// The posted path head, decoded from the network facts already in this row.
    pub(super) fn network_tile(&self) -> Option<Tile> {
        scene::network_tile(self.nx, self.nz, self.level, self.size)
    }

    pub(super) fn has_attack(&self) -> bool {
        self.actions
            .iter()
            .any(|a| a.eq_ignore_ascii_case("attack"))
    }
}

#[derive(Clone, Debug)]
pub struct FightObservation {
    pub here: Option<Tile>,
    pub ingame: bool,
    pub scene_state: i32,
    pub hold: bool,
    pub ours: bool,
    pub user_move_intent_seq: u64,
    pub chat_continue: bool,
    pub npcs: Vec<FightNpc>,
    pub self_target_kind: i32,
    pub self_target_index: i32,
    pub self_slot: i32,
    pub hp_effective: i32,
    pub inv_names: Vec<String>,
    pub animating: bool,
    pub tick: u64,
}

fn collect_npcs(session: &dyn scene::Pages) -> Vec<FightNpc> {
    let mut npcs = Vec::new();
    session.for_each_npc(&mut |npc| {
        npcs.push(FightNpc::from_ref(npc));
        ControlFlow::Continue(())
    });
    npcs
}

fn collect_inv_names(session: &dyn scene::Pages) -> Vec<String> {
    let mut inv_names = Vec::new();
    session.for_each_inv(&mut |row| {
        if let Some(name) = row.name {
            inv_names.push(name.to_string());
        }
        ControlFlow::Continue(())
    });
    inv_names
}

fn read_scene_latest(scene: &dyn Scene, ready: &FightObservation, obs: &mut FightObservation) {
    obs.ingame = scene.latest().ingame().unwrap_or(ready.ingame);
    obs.tick = scene.session_tick().unwrap_or(ready.tick);
}

fn read_session_pages(
    session: &dyn scene::Pages,
    ready: &FightObservation,
    obs: &mut FightObservation,
) {
    obs.here = session.here();
    obs.scene_state = session.scene_state().unwrap_or(ready.scene_state);
    obs.hold = session.hold().unwrap_or(ready.hold);
    obs.user_move_intent_seq = session.user_move_intent_seq().unwrap_or(0);
    obs.ours = session.ours().unwrap_or(ready.ours);
    obs.chat_continue = session.chat_continue().unwrap_or(ready.chat_continue);
    obs.self_target_kind = session.self_target_kind().unwrap_or(ready.self_target_kind);
    obs.self_target_index = session
        .self_target_index()
        .unwrap_or(ready.self_target_index);
    obs.self_slot = session.self_slot().unwrap_or(ready.self_slot);
}

fn read_session_stats(
    session: &dyn scene::Pages,
    ready: &FightObservation,
    obs: &mut FightObservation,
) {
    obs.hp_effective = session
        .stats()
        .and_then(|skills| skills.hitpoints)
        .map_or(ready.hp_effective, |row| row.effective);
    obs.animating = session.animating().unwrap_or(ready.animating);
}

impl FightObservation {
    /// Fields read from the isolate scene. A logout forgets the session:
    /// other than `ingame`, only pages posted since login count, over the
    /// scene-ready defaults. The npc and pack rows are converted once,
    /// straight from the borrowed lens.
    fn from_scene(scene: &dyn Scene) -> Self {
        let ready = Self::ready();
        let session = scene.since_login();
        let mut obs = Self {
            here: None,
            ingame: ready.ingame,
            scene_state: ready.scene_state,
            hold: ready.hold,
            user_move_intent_seq: 0,
            ours: ready.ours,
            chat_continue: ready.chat_continue,
            npcs: Vec::new(),
            self_target_kind: 0,
            self_target_index: ready.self_target_index,
            self_slot: 0,
            hp_effective: ready.hp_effective,
            inv_names: Vec::new(),
            animating: ready.animating,
            tick: ready.tick,
        };
        read_scene_latest(scene, &ready, &mut obs);
        read_session_pages(session, &ready, &mut obs);
        read_session_stats(session, &ready, &mut obs);
        obs.npcs = collect_npcs(session);
        obs.inv_names = collect_inv_names(session);
        obs
    }

    fn ready() -> Self {
        Self {
            here: None,
            ingame: true,
            scene_state: 2,
            hold: false,
            user_move_intent_seq: 0,
            ours: false,
            chat_continue: false,
            npcs: Vec::new(),
            self_target_kind: 0,
            self_target_index: -1,
            self_slot: 0,
            hp_effective: 99,
            inv_names: Vec::new(),
            animating: false,
            tick: 1,
        }
    }
}

pub(super) fn observation() -> FightObservation {
    scene::with_scene(FightObservation::from_scene)
}

pub(super) fn scene_ready(obs: &FightObservation) -> bool {
    obs.ingame && obs.scene_state == 2
}

#[derive(Clone, Debug)]
pub struct Sighting {
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) since: Instant,
    pub(super) at: Instant,
}
