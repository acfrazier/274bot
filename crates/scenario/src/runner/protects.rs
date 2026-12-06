//! The Sherlock protect-window oracle: tracks the protect-from-magic
//! window (ack -> kill -> prayer-off) from live snapshots and reports the
//! first violation.

use api::obj_names::ObjNames;
use api::snapshot::GameSnapshot;

use crate::{proof::Proof, Scenario};

const PROTECT_MAGIC_VARP: i32 = 95;
const ZAMORAK_WIZARD: usize = 1007;

#[derive(Debug, Clone)]
pub(super) struct ProtectWindowObservation {
    pub(super) seeded: i32,
    pub(super) ack_tick: Option<u32>,
    pub(super) kill_tick: Option<u32>,
    pub(super) kill_evidence: Option<&'static str>,
    pub(super) prayer_off_tick: Option<u32>,
    pub(super) in_flight_hits: u32,
    pub(super) in_flight_max: i32,
    pub(super) live_hit: [bool; 4],
    pub(super) violation: Option<&'static str>,
}

impl ProtectWindowObservation {
    pub(super) fn new(seeded: i32) -> Self {
        Self {
            seeded,
            ack_tick: None,
            kill_tick: None,
            kill_evidence: None,
            prayer_off_tick: None,
            in_flight_hits: 0,
            in_flight_max: 0,
            live_hit: [false; 4],
            violation: None,
        }
    }

    fn magic_on(snap: &GameSnapshot) -> bool {
        snap.varps()
            .iter()
            .find(|varp| varp.index == PROTECT_MAGIC_VARP)
            .is_some_and(|varp| varp.value == 1)
    }

    pub(super) fn observe(&mut self, snap: &GameSnapshot) {
        if self.violation.is_some() || !snap.ingame() || snap.scene_state() != 2 {
            return;
        }
        let tick = snap.tick();
        if tick == 0 {
            return;
        }
        let magic_on = Self::magic_on(snap);
        if magic_on && self.ack_tick.is_none() {
            self.ack_tick = Some(tick);
        }
        if let Some(ack) = self.ack_tick {
            if !magic_on && self.kill_tick.is_none() {
                self.violation = Some("protect from magic dropped before the kill");
                return;
            }
            if let Some(marks) = snap.hitmarks() {
                if let Some(violation) = self.observe_hit_window(marks, ack, tick, magic_on) {
                    self.violation = Some(violation);
                    return;
                }
            }
        }
        self.observe_kill(snap, tick);
        self.observe_prayer_window(tick, magic_on);
    }

    /// One onset hitmark inside the protected window (ack, ack + 2]: at most
    /// one hit of at most 20 damage; a later hitmark while prayer is still on
    /// fails the window. Updates the live-hit tracker and the in-flight
    /// counters exactly as the inline loop did.
    fn observe_hit_window(
        &mut self,
        marks: &api::snapshot::HitmarksView,
        ack: u32,
        tick: u32,
        magic_on: bool,
    ) -> Option<&'static str> {
        for (index, mark) in marks.marks.iter().enumerate() {
            let is_live = mark.kind == 1 && mark.value > 0 && mark.cycle > marks.loop_cycle;
            let onset = is_live && !self.live_hit[index];
            self.live_hit[index] = is_live;
            if !onset {
                continue;
            }
            if tick > ack && tick <= ack + 2 {
                self.in_flight_hits = self.in_flight_hits.saturating_add(1);
                self.in_flight_max = self.in_flight_max.max(mark.value);
                if self.in_flight_hits > 1 || mark.value > 20 {
                    return Some("in-flight hit exceeded the 2-tick bound");
                }
            } else if tick > ack + 2 && magic_on {
                return Some("hitsplat after the protected window");
            }
        }
        None
    }

    /// Record the posted-corpse kill, the first post-kill frame without
    /// prayer, and the three-tick prayer-off bound after the kill.
    fn observe_prayer_window(&mut self, tick: u32, magic_on: bool) {
        if self.kill_tick.is_some() && !magic_on && self.prayer_off_tick.is_none() {
            self.prayer_off_tick = Some(tick);
        }
        let Some(kill) = self.kill_tick else {
            return;
        };
        if let Some(off) = self.prayer_off_tick {
            if off > kill + 3 {
                self.violation = Some("prayers off more than three ticks after the kill");
            }
        } else if tick > kill + 3 {
            self.violation = Some("prayers still on three ticks after the kill");
        }
    }

    fn observe_kill(&mut self, snap: &GameSnapshot, tick: u32) {
        if self.kill_tick.is_some() {
            return;
        }
        if snap.npcs().iter().any(posted_wizard_corpse) {
            self.kill_tick = Some(tick);
            self.kill_evidence = Some("posted_corpse");
        }
    }

    pub(super) fn ready(&self, snap: &GameSnapshot, names: Option<&ObjNames>) -> bool {
        if self.violation.is_some()
            || self.ack_tick.is_none()
            || self.kill_tick.is_none()
            || !self.prayer_window_closed()
            || self.in_flight_hits > 1
        {
            return false;
        }
        Proof::ClueReplaced {
            seeded: self.seeded,
        }
        .check(snap, names)
    }

    /// True once prayer went off within three ticks of the kill; a kill with
    /// prayer still on is not closed (and the tick bound is checked by
    /// [`Self::observe`]).
    fn prayer_window_closed(&self) -> bool {
        let Some(kill) = self.kill_tick else {
            return false;
        };
        self.prayer_off_tick.is_some_and(|off| off <= kill + 3)
    }

    pub(super) fn evidence(&self) -> crate::evidence::ProtectWindowEvidence {
        crate::evidence::ProtectWindowEvidence {
            ack_tick: self.ack_tick,
            in_flight_hits: self.in_flight_hits,
            in_flight_max: self.in_flight_max,
            kill_tick: self.kill_tick,
            kill_evidence: self.kill_evidence,
            prayer_off_tick: self.prayer_off_tick,
        }
    }
}

fn posted_wizard_corpse(npc: &api::snapshot::NpcView) -> bool {
    npc.r#type == Some(ZAMORAK_WIZARD) && npc.total_health > 0 && npc.health == 0
}

pub(super) fn protect_window_seed(scenario: &Scenario) -> Option<i32> {
    match scenario.proof {
        Proof::ClueProtectWindow { seeded } => Some(seeded),
        _ => scenario.steps.iter().find_map(|step| match step.wait.arm {
            Proof::ClueProtectWindow { seeded } => Some(seeded),
            _ => None,
        }),
    }
}
