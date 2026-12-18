//! `hauntedmine_boss` (Treus Dayth) executor for revision 289.

use super::custom_hauntedmine::{blocked, drain, message, page};
use super::dialogue::DialogueDrive;
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, walk_near, StepPoll};
use super::exec_lookup::{chat_is_open, held_item_req};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick, WalkOptions};
use api::snapshot::{ActorKind, ItemView, NpcView, SnapshotView};
use api::WorldTile;
use std::task::Poll;

const VICTORY: &str = "machinery within the room falls silent";
/// hauntedmine_boss_ghost.rs2:115–119 `hauntedmine_in_bossfight`, 0_43_69_23_23..0_43_69_46_54.
const ROOM: [i32; 4] = [2775, 4439, 2798, 4470];
/// 0_43_69_40_39, walkable tile in the boss room proven reachable in R64 (tick 2544)
/// that lies outside all four crane squares (hauntedmine_boss_ghost.rs2:143–146) and
/// all seven minecart zones (:136–142), and within 13 tiles of every ghost reappearance square.
const HUB: WorldTile = WorldTile {
    x: 2792,
    z: 4455,
    level: 0,
};
/// hauntedmine.npc: `hauntedmine_boss_ghost` carries op2=Attack; `hauntedmine_boss_ghost_faded` has no ops.
const SOLID: usize = 1540;
const FADED: usize = 1541;
const HITPOINTS: i32 = 3;
const PRAYER: i32 = 5;
const SHARK: i32 = 385;
const SHARK_HEAL: i32 = 20;
/// obj.pack: 4doseprayerrestore … 1doseprayerrestore.
const PRAYER_POTIONS: [i32; 4] = [2434, 139, 141, 143];
/// interface.pack `prayer:prayer_protectfrommissiles`; varp 96 `prayer13` is overlay slot 13.
const PROTECT_MISSILES_COM: i32 = 5622;
const PROTECT_MISSILES_SLOT: usize = 13;
/// prayers.dbrow `prayer_protect_from_missiles`.
const PROTECT_MISSILES_LEVEL: i32 = 40;
/// A pickaxe 15 (hauntedmine_boss_ghost.rs2:228–231) and a minecart 10 (:171) can both land
/// before the next observation; 40 still leaves room for a shark's full 20.
const EAT_AT: i32 = 40;
const SIP_AT: i32 = 10;
/// npc_combat.rs2 `player_in_combat_check`: the ghost's timer can stamp its faded uid just before
/// it turns solid, refusing the first swing.
const UNDER_ATTACK: &str = "I'm already under attack!";
/// Ticks for a sent op to show up in the observation.
const SETTLE: u64 = 3;
/// A second click on a toggle before its varp lands would switch it back off.
const TOGGLE_SETTLE: u64 = 5;
/// Re-issue Attack this long after the last one; a cleared interaction leaves face_entity stale.
const STALE: u64 = 10;
const WALK_GAP: u64 = 5;

/// Four live-proven walkable tiles in `m43_69.jm2` outside all minecart tracks and cranes.
/// Every Treus Dayth spawn section (0..=5) lies within bow range (<= 7 tiles) of at least one.
const RANGED_SPOTS: [WorldTile; 4] = [
    WorldTile {
        x: 2792,
        z: 4455,
        level: 0,
    },
    WorldTile {
        x: 2793,
        z: 4457,
        level: 0,
    },
    WorldTile {
        x: 2785,
        z: 4454,
        level: 0,
    },
    WorldTile {
        x: 2788,
        z: 4449,
        level: 0,
    },
];

#[derive(Clone, Copy)]
enum Move {
    Dialog,
    Consume,
    Toggle,
    Attack(i32),
    Walk,
}

enum BossAction {
    Emit(Move, InteractReq),
    NavWalk(WorldTile),
}

/// hauntedmine_boss_ghost.rs2:49–92,109–133,247–254,266–349.
#[derive(Default)]
pub struct HauntedMineBossExec {
    emit: PendingEmit,
    nav_walk: Option<(WorldTile, ActionHandle<Walk>)>,
    walk_stall: Option<(WorldTile, u64)>,
    via_hub: bool,
    slot: Option<usize>,
    deadline: Option<u64>,
    /// Attack sent since the ghost last turned solid; changetype clears the
    /// player's interaction (Player.validateTarget), so every reappearance needs one.
    clicked: bool,
    attack_seq: i32,
    last_attack: Option<u64>,
    last_walk: Option<u64>,
    last_consume: Option<u64>,
    last_toggle: Option<u64>,
    raised: bool,
    won: bool,
    victory: Option<DialogueDrive>,
}

fn due(last: Option<u64>, now: u64, gap: u64) -> bool {
    last.is_none_or(|t| now >= t + gap)
}

const fn fighting() -> StepPoll {
    StepPoll::Working {
        in_combat: true,
        neural: false,
    }
}

fn in_room(tile: WorldTile) -> bool {
    let [x0, z0, x1, z1] = ROOM;
    tile.level == 0 && (x0..=x1).contains(&tile.x) && (z0..=z1).contains(&tile.z)
}

fn chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

fn stat(snap: &SnapshotView<'_>, index: i32) -> Option<(i32, i32)> {
    let stats = snap.stats()?.value;
    let row = stats.iter().find(|s| s.index == index)?;
    Some((row.effective, row.base))
}

fn protecting(snap: &SnapshotView<'_>) -> bool {
    snap.prayers_active()
        .is_some_and(|p| p.value[PROTECT_MISSILES_SLOT])
}

fn is_bow_weapon(row: &ItemView) -> bool {
    row.slot == 3
        && row.count > 0
        && row
            .def
            .name
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().contains("bow"))
}

fn wielding_bow(snap: &SnapshotView<'_>) -> bool {
    let Some(worn) = snap.equipment() else {
        return false;
    };
    worn.value.iter().any(is_bow_weapon)
}

fn best_ranged_spot(ghost: WorldTile) -> WorldTile {
    RANGED_SPOTS
        .into_iter()
        .min_by_key(|&spot| chebyshev(spot, ghost))
        .unwrap_or(HUB)
}

fn engage_range(snap: &SnapshotView<'_>) -> i32 {
    if wielding_bow(snap) {
        7
    } else {
        2
    }
}

fn eat(snap: &SnapshotView<'_>) -> Option<InteractReq> {
    let (hp, base) = stat(snap, HITPOINTS)?;
    if hp > EAT_AT.min(base.saturating_sub(SHARK_HEAL)) {
        return None;
    }
    let mut fallback = None;
    for item in snap.inventory()?.value {
        if item.count > 0 && item.actions.iter().flatten().any(|a| a == "Eat") {
            if item.def.id == SHARK {
                return Some(held_item_req(item, "Eat"));
            }
            fallback.get_or_insert(item);
        }
    }
    fallback.map(|food| held_item_req(food, "Eat"))
}

fn sip(snap: &SnapshotView<'_>) -> Option<InteractReq> {
    let (points, base) = stat(snap, PRAYER)?;
    if base < PROTECT_MISSILES_LEVEL || points > SIP_AT {
        return None;
    }
    let pot = snap
        .inventory()?
        .value
        .iter()
        .find(|i| i.count > 0 && PRAYER_POTIONS.contains(&i.def.id))?;
    Some(held_item_req(pot, "Drink"))
}

/// hauntedmine_boss_ghost.rs2:233: Protect from Missiles cuts the pickaxe max hit from 15 to 10.
fn wants_protection(snap: &SnapshotView<'_>) -> bool {
    stat(snap, PRAYER).is_some_and(|(points, base)| base >= PROTECT_MISSILES_LEVEL && points > 0)
        && !protecting(snap)
}

impl HauntedMineBossExec {
    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        if let Some(done) = self.poll_pre_combat(tick, now)? {
            return Ok(done);
        }
        if now > *self.deadline.get_or_insert(now + 1500) {
            return Err(blocked("Treus Dayth expired without victory dialogue"));
        }
        if !self.poll_nav_walk(tick, now)? {
            if let Some(action) = self.next(&tick.cx.snapshot(), now)? {
                self.execute_action(action, tick, now)?;
            }
        }
        Ok(fighting())
    }

    fn poll_pre_combat(
        &mut self,
        tick: &mut NativeTick<'_>,
        now: u64,
    ) -> Result<Option<StepPoll>, ActionError> {
        if page(&tick.cx.snapshot(), VICTORY) {
            self.victory
                .get_or_insert_with(|| DialogueDrive::new(Vec::new()));
        }
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(Some(idle()));
        }
        if self.won {
            return Ok(Some(self.lower(tick, now)));
        }
        if let Some(drive) = &mut self.victory {
            let poll = drain(drive, tick)?;
            self.won = matches!(poll, StepPoll::Done);
            return Ok(Some(if self.won { idle() } else { poll }));
        }
        Ok(None)
    }

    fn execute_action(
        &mut self,
        action: BossAction,
        tick: &mut NativeTick<'_>,
        now: u64,
    ) -> Result<(), ActionError> {
        match action {
            BossAction::NavWalk(dest) => self.begin_nav_walk(dest, tick, now),
            BossAction::Emit(step, req) => {
                if self.emit.send(tick.actions, &mut tick.cx, req) {
                    self.record_move(step, now);
                }
                Ok(())
            }
        }
    }

    fn begin_nav_walk(
        &mut self,
        dest: WorldTile,
        tick: &mut NativeTick<'_>,
        now: u64,
    ) -> Result<(), ActionError> {
        let radius = if wielding_bow(&tick.cx.snapshot()) {
            0
        } else {
            1
        };
        let req = walk_near(dest, radius, WalkOptions::default(), tick.cx.evidence());
        let handle = tick.actions.begin::<Walk>(req, &mut tick.cx)?;
        self.nav_walk = Some((dest, handle));
        self.walk_stall = tick.cx.snapshot().here().map(|h| (h.value, now));
        self.last_walk = Some(now);
        Ok(())
    }

    fn record_move(&mut self, step: Move, now: u64) {
        match step {
            Move::Dialog => {}
            Move::Consume => self.last_consume = Some(now),
            Move::Toggle => {
                self.last_toggle = Some(now);
                self.raised = true;
            }
            Move::Attack(seq) => {
                self.last_attack = Some(now);
                self.attack_seq = seq;
                self.clicked = true;
            }
            Move::Walk => self.last_walk = Some(now),
        }
    }

    fn needs_urgent_action(&self, snap: &SnapshotView<'_>, now: u64) -> bool {
        if chat_is_open(snap) {
            return true;
        }
        if due(self.last_consume, now, SETTLE) && (eat(snap).is_some() || sip(snap).is_some()) {
            return true;
        }
        due(self.last_toggle, now, TOGGLE_SETTLE) && wants_protection(snap)
    }

    fn walk_still_relevant(
        &mut self,
        snap: &SnapshotView<'_>,
        here: WorldTile,
        target: WorldTile,
    ) -> Result<bool, ActionError> {
        if !in_room(here) {
            return Ok(false);
        }
        let ghost = self.ghost(snap)?;
        let bow = wielding_bow(snap);
        if bow {
            if let Some(npc) = ghost.filter(|n| n.r#type != Some(FADED)) {
                let range = engage_range(snap);
                return Ok(chebyshev(here, npc.network) > range && chebyshev(here, target) > 0);
            }
        }
        if target == HUB {
            let solid = ghost.is_some_and(|n| n.r#type != Some(FADED));
            let need_hub = !solid || self.via_hub;
            return Ok(need_hub && chebyshev(here, HUB) > 1);
        }
        let Some(npc) = ghost.filter(|n| n.r#type != Some(FADED)) else {
            return Ok(false);
        };
        let range = engage_range(snap);
        Ok(chebyshev(here, npc.network) > range && chebyshev(npc.network, target) <= 1)
    }

    fn check_nav_walk(
        &mut self,
        snap: &SnapshotView<'_>,
        target: WorldTile,
        now: u64,
    ) -> Result<(bool, bool), ActionError> {
        let here = snap.here().map(|h| h.value);
        let stalled = match (here, self.walk_stall) {
            (Some(h), Some((prev, since))) if h == prev => now >= since + 10,
            (Some(h), _) => {
                self.walk_stall = Some((h, now));
                false
            }
            _ => false,
        };
        let keep = match here {
            Some(h) if !stalled && !self.needs_urgent_action(snap, now) => {
                if self.via_hub && chebyshev(h, HUB) <= 2 {
                    self.via_hub = false;
                }
                self.walk_still_relevant(snap, h, target)?
            }
            _ => false,
        };
        Ok((keep, stalled))
    }

    fn finish_nav_walk(&mut self, snap: &SnapshotView<'_>, target: WorldTile) {
        let Some(here) = snap.here().map(|h| h.value) else {
            return;
        };
        if target == HUB {
            if chebyshev(here, HUB) <= 2 {
                self.via_hub = false;
            }
        } else if chebyshev(here, target) > engage_range(snap) && chebyshev(here, HUB) > 2 {
            self.via_hub = true;
        }
    }

    fn poll_nav_walk(&mut self, tick: &mut NativeTick<'_>, now: u64) -> Result<bool, ActionError> {
        let Some((target, handle)) = self.nav_walk.take() else {
            return Ok(false);
        };
        let (keep, stalled) = {
            let snap = tick.cx.snapshot();
            self.check_nav_walk(&snap, target, now)?
        };
        if !keep {
            tick.actions.cancel(handle);
            self.walk_stall = None;
            if stalled && target != HUB {
                // Step directly toward HUB if a diagonal walk clipped a room crate.
                let req = InteractReq::WalkTo {
                    x: HUB.x,
                    z: HUB.z,
                    level: HUB.level,
                };
                if self.emit.send(tick.actions, &mut tick.cx, req) {
                    self.last_walk = Some(now);
                }
                return Ok(true);
            }
            return Ok(false);
        }
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.nav_walk = Some((target, handle));
                Ok(true)
            }
            Poll::Ready(_) => {
                self.finish_nav_walk(&tick.cx.snapshot(), target);
                Ok(false)
            }
        }
    }

    /// Protect from Missiles keeps draining after the kill; switch it off once the dialogue closes.
    fn lower(&mut self, tick: &mut NativeTick<'_>, now: u64) -> StepPoll {
        if !self.raised || !protecting(&tick.cx.snapshot()) {
            return StepPoll::Done;
        }
        if due(self.last_toggle, now, TOGGLE_SETTLE) {
            let req = InteractReq::IfButton {
                component_id: PROTECT_MISSILES_COM,
            };
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.last_toggle = Some(now);
            }
        }
        idle()
    }

    fn next(
        &mut self,
        snap: &SnapshotView<'_>,
        now: u64,
    ) -> Result<Option<BossAction>, ActionError> {
        let Some(here) = snap.here().map(|h| h.value) else {
            return Ok(None);
        };
        if !in_room(here) {
            return Err(blocked(
                "Left Treus Dayth's room before the victory dialogue",
            ));
        }
        if chat_is_open(snap) {
            let req = InteractReq::ContinueDialog { component_id: None };
            return Ok(Some(BossAction::Emit(Move::Dialog, req)));
        }
        if due(self.last_consume, now, SETTLE) {
            if let Some(req) = eat(snap).or_else(|| sip(snap)) {
                return Ok(Some(BossAction::Emit(Move::Consume, req)));
            }
        }
        if due(self.last_toggle, now, TOGGLE_SETTLE) && wants_protection(snap) {
            let req = InteractReq::IfButton {
                component_id: PROTECT_MISSILES_COM,
            };
            return Ok(Some(BossAction::Emit(Move::Toggle, req)));
        }
        match self.ghost(snap)? {
            Some(npc) if npc.r#type != Some(FADED) => Ok(self.attack(snap, here, npc, now)),
            // Ghost is visible but faded mid-teleport: hold firing tile when ranging.
            Some(_) if wielding_bow(snap) => {
                self.clicked = false;
                Ok(None)
            }
            // Ghost is out of 15-tile client NPC view (e.g., south alcove 2787,4443):
            // walk back toward center HUB so it re-enters view.
            _ => {
                self.clicked = false;
                Ok(self.regroup(here, now))
            }
        }
    }

    /// Approach with A* nav when crates separate us from the ghost, then send Attack once close.
    fn attack(
        &mut self,
        snap: &SnapshotView<'_>,
        here: WorldTile,
        npc: &NpcView,
        now: u64,
    ) -> Option<BossAction> {
        let bow = wielding_bow(snap);
        if !bow && self.via_hub {
            if chebyshev(here, HUB) <= 2 {
                self.via_hub = false;
            } else {
                return due(self.last_walk, now, WALK_GAP).then_some(BossAction::NavWalk(HUB));
            }
        }
        if chebyshev(here, npc.network) > engage_range(snap) {
            let dest = if bow {
                best_ranged_spot(npc.network)
            } else {
                npc.network
            };
            return due(self.last_walk, now, WALK_GAP).then_some(BossAction::NavWalk(dest));
        }
        if !due(self.last_attack, now, SETTLE) {
            return None;
        }
        let engaged = snap
            .in_combat()
            .and_then(|c| c.value.target)
            .is_some_and(|t| t.kind == ActorKind::Npc && t.index == npc.index);
        let refused = message(snap, self.attack_seq, UNDER_ATTACK);
        let stale = due(self.last_attack, now, STALE);
        if self.clicked && engaged && !refused && !stale {
            return None;
        }
        let req = InteractReq::Npc {
            name: "Treus Dayth".to_owned(),
            action: "Attack".to_owned(),
            index: Some(npc.index as i32),
        };
        Some(BossAction::Emit(Move::Attack(latest_chat_seq(snap)), req))
    }

    /// Faded or out of view: wait on the move hub, the nearest safe square to wherever it reappears.
    fn regroup(&self, here: WorldTile, now: u64) -> Option<BossAction> {
        if chebyshev(here, HUB) <= 1 || !due(self.last_walk, now, WALK_GAP) {
            return None;
        }
        if chebyshev(here, HUB) > 2 {
            return Some(BossAction::NavWalk(HUB));
        }
        let req = InteractReq::WalkTo {
            x: HUB.x,
            z: HUB.z,
            level: HUB.level,
        };
        Some(BossAction::Emit(Move::Walk, req))
    }

    fn ghost<'a>(&mut self, snap: &SnapshotView<'a>) -> Result<Option<&'a NpcView>, ActionError> {
        let Some(rows) = snap.npcs() else {
            return Ok(None);
        };
        let mut ghosts = rows.value.iter().filter(|npc| {
            matches!(npc.r#type, Some(SOLID | FADED)) || npc.name.as_deref() == Some("Treus Dayth")
        });
        if let Some(slot) = self.slot {
            if let Some(found) = ghosts.clone().find(|n| n.index == slot) {
                return Ok(Some(found));
            }
            self.slot = None;
        }
        let npc = ghosts.next();
        if ghosts.next().is_some() {
            return Err(blocked(
                "Cannot identify the owned Treus Dayth among multiple ghosts",
            ));
        }
        self.slot = npc.map(|n| n.index);
        Ok(npc)
    }
}
