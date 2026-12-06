//! One cell's episode: trigger sends, per-frame observation, receipt.

use api::random::FightOutcome;
use serde_json::{json, Value};

use super::frame::Frame;
use super::{Attacker, RandomEventCell, Trigger, Verdict, MAX_SENDS, MAX_TRACE};

/// One cell's episode state.
pub struct RandomEventEpisode {
    pub(super) cell: RandomEventCell,
    pub(super) baseline: Option<Frame>,
    // Trigger.
    pub(super) sends: u32,
    pub(super) send_tick: Option<u32>,
    pub(super) send_seq: i32,
    pub(super) acked: bool,
    // Ticks.
    pub(super) last: Option<Frame>,
    pub(super) onset: Option<u32>,
    pub(super) hold_rise: Option<u32>,
    pub(super) hold_fall: Option<u32>,
    pub(super) hold_ticks: u32,
    pub(super) min_hp: Option<i32>,
    // Evade.
    pub(super) attacker: Option<Attacker>,
    pub(super) first_target: Option<u32>,
    pub(super) max_distance: i32,
    pub(super) escape: Option<(u32, i32)>,
    pub(super) returned: Option<u32>,
    pub(super) retargeted: bool,
    pub(super) targeted_ticks: u32,
    /// Fight: first game tick the local player targeted the exact event actor.
    pub(super) fight_started_tick: Option<u32>,
    /// Fight: first game tick the event actor's health fell below its total.
    pub(super) first_damage_tick: Option<u32>,
    /// Fresh game ticks spent with the exact event actor targeted.
    pub(super) fight_target_ticks: u32,
    /// Observed damage hits and hitpoints removed from the exact event actor.
    pub(super) damage_event_count: u32,
    pub(super) damage_hitpoints: u32,
    pub(super) last_attacker_health: Option<i32>,
    /// Latest host-reported terminal/pending outcome, latched for the receipt.
    pub(super) fight_outcome: Option<FightOutcome>,
    /// Greatest host-reported Guardian no-progress count during the episode.
    pub(super) max_no_progress_ticks: Option<u16>,
    /// Latest host sample, retained until a later hold-release frame.
    pub(super) latest_no_progress_ticks: Option<u16>,
    /// Host-reported no-progress count when the Guardian first released hold.
    pub(super) no_progress_ticks_at_hold_release: Option<u16>,
    pub(super) npc_seen: Option<u32>,
    pub(super) absent_ticks: u32,
    pub(super) npc_gone: Option<u32>,
    // Items and traps.
    pub(super) item_seen: Option<u32>,
    pub(super) item_cleared: Option<u32>,
    /// The first observed frame proving the seeded box stayed script-owned.
    pub(super) script_owned: Option<u32>,
    /// Whether the box was still present when native Guardian first held.
    pub(super) box_at_hold: Option<bool>,
    pub(super) lost: Option<u32>,
    pub(super) restored: Option<u32>,
    pub(super) reward: Option<u32>,
    pub(super) trap_entered: Option<u32>,
    pub(super) trap_left: Option<u32>,
    pub(super) trap_hold: bool,
    // Outcome.
    pub(super) resolved: Option<(u32, i32)>,
    pub(super) resumed: Option<u32>,
    pub(super) trace: Vec<Value>,
    pub(super) game_data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
}

impl RandomEventEpisode {
    pub fn new(cell: RandomEventCell) -> Self {
        Self {
            cell,
            baseline: None,
            sends: 0,
            send_tick: None,
            send_seq: 0,
            acked: false,
            last: None,
            onset: None,
            hold_rise: None,
            hold_fall: None,
            hold_ticks: 0,
            min_hp: None,
            attacker: None,
            first_target: None,
            max_distance: 0,
            escape: None,
            returned: None,
            retargeted: false,
            targeted_ticks: 0,
            fight_started_tick: None,
            first_damage_tick: None,
            fight_target_ticks: 0,
            damage_event_count: 0,
            damage_hitpoints: 0,
            last_attacker_health: None,
            fight_outcome: None,
            max_no_progress_ticks: None,
            latest_no_progress_ticks: None,
            no_progress_ticks_at_hold_release: None,
            npc_seen: None,
            absent_ticks: 0,
            npc_gone: None,
            item_seen: None,
            script_owned: None,
            box_at_hold: None,
            item_cleared: None,
            lost: None,
            restored: None,
            reward: None,
            trap_entered: None,
            trap_left: None,
            trap_hold: false,
            resolved: None,
            resumed: None,
            trace: Vec::new(),
            game_data: None,
        }
    }

    /// Content facts (NPC `maxrange`) from the selected revision's data.
    pub fn with_game_data(
        mut self,
        data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
    ) -> Self {
        self.game_data = data;
        self
    }

    pub fn cell(&self) -> &RandomEventCell {
        &self.cell
    }

    pub(super) fn maxrange(&self, type_id: Option<usize>) -> Option<i32> {
        let id = i32::try_from(type_id?).ok()?;
        self.game_data
            .as_ref()?
            .npc_name(id)
            .map(|row| row.maxrange)
    }

    pub(super) fn note(&mut self, frame: &Frame, what: &str, extra: Value) {
        if self.trace.len() >= MAX_TRACE {
            return;
        }
        let tile = frame.tile.map(|(x, z, level)| json!([x, z, level]));
        self.trace
            .push(json!({"tick": frame.tick, "what": what, "tile": tile, "extra": extra}));
    }

    /// Where the latched attacker is, for HP-drop trace rows.
    pub(super) fn attacker_fact(&self, frame: &Frame) -> Value {
        let Some(attacker) = self.attacker else {
            return Value::Null;
        };
        let npc = frame.npcs.iter().find(|n| n.index == attacker.index);
        let distance = frame
            .tile
            .zip(npc)
            .map(|((x, z, _), npc)| super::cheb((x, z), npc.tile));
        json!({
            "present": npc.is_some(),
            "targeting": npc.is_some_and(|n| n.targets_local),
            "distance": distance,
            "health": npc.map(|n| n.health),
        })
    }

    /// The trigger command to send now, if any. Call before [`Self::observe`]
    /// on the same frame; the runner sends it and the episode records it.
    pub(crate) fn next_send(&mut self, frame: &Frame) -> Option<String> {
        self.baseline.as_ref()?;
        if !frame.ready
            || self.acked
            || self.onset.is_some()
            || matches!(self.cell.trigger, Trigger::Seeded)
        {
            return None;
        }
        let busy_since_send = self.send_tick.is_some()
            && frame
                .chat_after(self.send_seq)
                .any(|(_, text)| text.contains(super::BUSY_REPLY));
        let due = match self.send_tick {
            None => true,
            Some(_) => busy_since_send,
        };
        if !due || self.sends >= MAX_SENDS {
            return None;
        }
        self.sends += 1;
        self.send_tick = Some(frame.tick);
        self.send_seq = frame.head();
        let command = self.cell.trigger.command();
        self.note(frame, "send", json!(command));
        Some(command)
    }

    /// Judge one observation.
    pub(crate) fn observe(&mut self, frame: Frame) -> Verdict {
        if !frame.ready {
            return Verdict::Pending;
        }
        if self.baseline.is_none() {
            self.note(
                &frame,
                "baseline",
                json!({"xp": frame.skill_xp, "hp": frame.hp}),
            );
            self.baseline = Some(frame.clone());
            self.last = Some(frame.clone());
            if matches!(self.cell.trigger, Trigger::Seeded) {
                if !matches!(self.cell.oracle, super::Oracle::StrangeBoxHandoff) {
                    return Verdict::Fail(
                        "fixture: seeded trigger requires the Strange Box handoff oracle".into(),
                    );
                }
                if frame.count(super::STRANGE_BOX_ID) == 0 {
                    return Verdict::Fail(
                        "fixture: the seeded Strange box is absent at the observation baseline"
                            .into(),
                    );
                }
                self.onset = Some(frame.tick);
                self.item_seen = Some(frame.tick);
                self.note(
                    &frame,
                    "seeded_box",
                    json!({"id": super::STRANGE_BOX_ID, "count": frame.count(super::STRANGE_BOX_ID)}),
                );
                if frame.hold {
                    self.hold_rise = Some(frame.tick);
                    self.box_at_hold = Some(frame.count(super::STRANGE_BOX_ID) > 0);
                    self.note(&frame, "hold_rise", Value::Null);
                }
            }
            return Verdict::Pending;
        }
        if let Some(outcome) = frame.fight_outcome {
            self.fight_outcome = Some(outcome);
        }
        if let Some(ticks) = frame.no_progress_ticks {
            self.latest_no_progress_ticks = Some(ticks);
            self.max_no_progress_ticks = Some(
                self.max_no_progress_ticks
                    .map_or(ticks, |current| current.max(ticks)),
            );
        }
        let fresh = self
            .last
            .as_ref()
            .is_none_or(|last| last.tick != frame.tick);
        let verdict = self.judge(&frame, fresh);
        self.last = Some(frame);
        verdict
    }

    /// Compact receipt for the terminal evidence and the step-budget message.
    pub fn receipt(&self) -> Value {
        json!({
            "event": self.cell.event,
            "trigger": self.cell.trigger.command(),
            "oracle": format!("{:?}", self.cell.oracle),
            "sends": self.sends,
            "acked": self.acked,
            "onset": self.onset,
            "hold_rise": self.hold_rise,
            "script_owned": self.script_owned,
            "box_at_hold": self.box_at_hold,
            "hold_fall": self.hold_fall,
            "hold_ticks": self.hold_ticks,
            "min_hp": self.min_hp,
            "attacker": self.attacker.map(|a| json!({"index": a.index, "type": a.type_id, "start": [a.start.0, a.start.1], "maxrange": a.maxrange})),
            "first_target": self.first_target,
            "targeted_ticks": self.targeted_ticks,
            "fight_started_tick": self.fight_started_tick,
            "first_damage_observed_tick": self.first_damage_tick,
            "fight_target_ticks": self.fight_target_ticks,
            "damage_event_count": self.damage_event_count,
            "damage_hitpoints": self.damage_hitpoints,
            "fight_outcome": self.fight_outcome.map(|outcome| format!("{outcome:?}")),
            "guardian_no_progress_ticks_max": self.max_no_progress_ticks,
            "guardian_no_progress_ticks_at_hold_release": self.no_progress_ticks_at_hold_release,
            "max_distance": self.max_distance,
            "escape": self.escape.map(|(tick, distance)| json!({"tick": tick, "distance": distance})),
            "returned_inside_range": self.returned,
            "npc_gone": self.npc_gone,
            "reward": self.reward,
            "trap": {"entered": self.trap_entered, "left": self.trap_left, "held": self.trap_hold},
            "lost": self.lost,
            "restored": self.restored,
            "box_consumed": self.item_cleared,
            "resolved": self.resolved.map(|(tick, xp)| json!({"tick": tick, "xp": xp})),
            "resumed": self.resumed,
            "trace": self.trace,
        })
    }

    /// One-line summary for a step-budget failure.
    pub fn summary(&self) -> String {
        format!(
            "{} episode [onset={:?},hold_rise={:?},hold_fall={:?},escape={:?},npc_gone={:?},reward={:?},lost={:?},restored={:?},trap={:?}/{:?},resolved={:?},resumed={:?}]",
            self.cell.event,
            self.onset,
            self.hold_rise,
            self.hold_fall,
            self.escape,
            self.npc_gone,
            self.reward,
            self.lost,
            self.restored,
            self.trap_entered,
            self.trap_left,
            self.resolved,
            self.resumed
        )
    }
}
