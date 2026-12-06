//! The judgement pipeline: hold sampling, death/teleport guards, trigger
//! acknowledgement, onset detection and the per-class dispatch.

use serde_json::{json, Value};

use super::frame::Frame;
use super::{
    cheb, detect, Oracle, RandomEventEpisode, Trigger, Verdict, ACK_TICKS, BUSY_REPLY,
    DEATH_MESSAGE, DIALOG_ENGAGE_TICKS, GONE_TICKS, HOLD_RISE_TICKS, SKILL_EVENT_PATCH,
    STRANGE_BOX_ID, STRANGE_BOX_SCRIPT_OWNED_TICKS, TELEPORT_TILES,
};

impl RandomEventEpisode {
    pub(super) fn judge(&mut self, frame: &Frame, fresh: bool) -> Verdict {
        let baseline_seq = self.baseline.as_ref().map(Frame::head).unwrap_or(0);
        self.sample_hold_edges(frame, fresh);
        self.sample_progress(frame);
        if let Some(verdict) = self.death_or_teleport(frame, baseline_seq) {
            return verdict;
        }
        if let Some(verdict) = self.ack_and_onset(frame) {
            return verdict;
        }
        let Some(onset) = self.onset else {
            return self.sends_exhausted();
        };
        if let Some(verdict) = self.judge_class(frame, fresh, onset) {
            return verdict;
        }
        self.resume_verdict(frame)
    }

    /// Hold edges, sampled on every frame: the rise, the script-owned window
    /// before native Guardian may claim the seeded box, the fall, and the
    /// held-tick count.
    fn sample_hold_edges(&mut self, frame: &Frame, fresh: bool) {
        if frame.hold
            && self.hold_rise.is_none()
            && (self.send_tick.is_some() || matches!(self.cell.trigger, Trigger::Seeded))
        {
            self.hold_rise = Some(frame.tick);
            if matches!(self.cell.oracle, Oracle::StrangeBoxHandoff) {
                self.box_at_hold = Some(frame.count(STRANGE_BOX_ID) > 0);
            }
            self.note(frame, "hold_rise", Value::Null);
        }
        if matches!(self.cell.oracle, Oracle::StrangeBoxHandoff)
            && self.hold_rise.is_none()
            && self.script_owned.is_none()
            && !frame.hold
            && frame.count(STRANGE_BOX_ID) > 0
            && self.onset.is_some_and(|onset| {
                frame.tick.saturating_sub(onset) >= STRANGE_BOX_SCRIPT_OWNED_TICKS
            })
        {
            self.script_owned = Some(frame.tick);
            self.note(
                frame,
                "script_owned",
                json!({"ticks": frame.tick.saturating_sub(self.onset.unwrap_or(frame.tick))}),
            );
        }
        if let Some(last) = self.last.as_ref() {
            if last.hold && !frame.hold && self.hold_rise.is_some() {
                self.hold_fall = Some(frame.tick);
                let tick = frame.tick;
                self.note(frame, "hold_fall", json!(tick));
                if matches!(self.cell.oracle, Oracle::Fight { .. }) {
                    self.no_progress_ticks_at_hold_release =
                        frame.no_progress_ticks.or(self.latest_no_progress_ticks);
                }
            }
        }
        if fresh && frame.hold {
            self.hold_ticks += 1;
        }
        if let Some(hp) = frame.hp {
            self.min_hp = Some(self.min_hp.map_or(hp, |min| min.min(hp)));
        }
    }

    /// HP-drop and modal-open trace rows, only once a trigger is in flight.
    fn sample_progress(&mut self, frame: &Frame) {
        if !(self.send_tick.is_some() || matches!(self.cell.trigger, Trigger::Seeded)) {
            return;
        }
        let Some(last) = self.last.clone() else {
            return;
        };
        if frame.hp != last.hp {
            let attacker = self.attacker_fact(frame);
            self.note(
                frame,
                "hp",
                json!({
                    "hp": frame.hp,
                    "attacker": attacker,
                    "targeting_npcs": frame.targeting_npcs,
                    "local_target": frame.local_target,
                }),
            );
        }
        if frame.modal != last.modal {
            let what = if frame.modal {
                "modal_open"
            } else {
                "modal_closed"
            };
            self.note(frame, what, Value::Null);
        }
    }

    /// Death and failed-event teleports fail at once, whatever the class.
    fn death_or_teleport(&mut self, frame: &Frame, baseline_seq: i32) -> Option<Verdict> {
        if frame
            .chat_after(baseline_seq)
            .any(|(_, text)| text.contains(DEATH_MESSAGE))
            || ((self.send_tick.is_some() || matches!(self.cell.trigger, Trigger::Seeded))
                && frame.hp == Some(0))
        {
            return Some(Verdict::Fail(format!(
                "the bot died at game tick {} at {:?} during the {} event",
                frame.tick, frame.tile, self.cell.event
            )));
        }
        if let (Some(last), Some(now)) = (self.last.as_ref().and_then(|l| l.tile), frame.tile) {
            if self.failed_event_teleport(last, now) {
                return Some(Verdict::Fail(format!(
                    "teleported from {last:?} to {now:?} at game tick {} (the content's failed-event \
                     teleport, macro_event_fail_teleport): the {} event was not handled",
                    frame.tick, self.cell.event
                )));
            }
        }
        None
    }

    /// A tile jump larger than [`TELEPORT_TILES`] (or a level change) toward
    /// nowhere is the content's failed-event teleport; a trap move is not.
    fn failed_event_teleport(&self, last: (i32, i32, i32), now: (i32, i32, i32)) -> bool {
        let jump = cheb((last.0, last.1), (now.0, now.1)) > TELEPORT_TILES || last.2 != now.2;
        let trap_move = matches!(self.cell.oracle, Oracle::Trap(_))
            && (api::random::trapped_area(last.0, last.1, last.2).is_some()
                || api::random::trapped_area(now.0, now.1, now.2).is_some());
        jump && !trap_move
            && (self.send_tick.is_some() || matches!(self.cell.trigger, Trigger::Seeded))
    }

    /// Trigger acknowledgement (patched cheat) and the event's onset.
    fn ack_and_onset(&mut self, frame: &Frame) -> Option<Verdict> {
        if let Some(prefix) = self.cell.trigger.ack_prefix() {
            if !self.acked {
                if let Some(verdict) = self.ack_chat_verdict(frame, &prefix) {
                    return Some(verdict);
                }
            }
            if !self.acked {
                return Some(self.sends_exhausted());
            }
        }
        if self.onset.is_none() {
            return detect::detect_onset(self, frame);
        }
        None
    }

    /// The patched cheat's answer: a `refused` reply fails, an answer acks,
    /// and silence past [`ACK_TICKS`] means the patch is missing.
    fn ack_chat_verdict(&mut self, frame: &Frame, prefix: &str) -> Option<Verdict> {
        if let Some((_, line)) = frame
            .chat_after(self.send_seq)
            .find(|(_, text)| text.starts_with(prefix))
        {
            let line = line.clone();
            if line.contains("refused") {
                return Some(Verdict::Fail(format!(
                    "fixture: the cheat refused the {} event at game tick {}: {line}",
                    self.cell.event, frame.tick
                )));
            }
            self.acked = true;
            self.note(frame, "ack", json!(line));
            return None;
        }
        let sent = self.send_tick?;
        let busy = frame
            .chat_after(self.send_seq)
            .any(|(_, text)| text.contains(BUSY_REPLY));
        if !busy && frame.tick.saturating_sub(sent) > ACK_TICKS {
            return Some(Verdict::Unavailable(format!(
                "UNAVAILABLE: engine patch {SKILL_EVENT_PATCH} is not installed: \
                 `{}` got no `{prefix}` answer within {ACK_TICKS} game ticks",
                self.cell.trigger.command()
            )));
        }
        None
    }

    pub(super) fn sends_exhausted(&self) -> Verdict {
        if self.sends >= super::MAX_SENDS {
            Verdict::Fail(format!(
                "fixture: `{}` was refused as busy {} times",
                self.cell.trigger.command(),
                super::MAX_SENDS
            ))
        } else {
            Verdict::Pending
        }
    }

    /// Class-specific checks. `Some` ends the episode; `None` continues.
    pub(super) fn judge_class(
        &mut self,
        frame: &Frame,
        fresh: bool,
        onset: u32,
    ) -> Option<Verdict> {
        match self.cell.oracle {
            Oracle::Evade { npc } => detect::judge_evade(self, frame, fresh, npc),
            Oracle::Fight { npc } => detect::judge_fight(self, frame, fresh, npc),
            Oracle::Dialog { npc, reward } => {
                detect::judge_dialog(self, frame, fresh, onset, npc, reward)
            }
            Oracle::Pick => self.judge_pick(frame, fresh),
            Oracle::StrangeBox => self.judge_seeded_box(frame, onset),
            Oracle::StrangeBoxHandoff => detect::judge_strange_box_handoff(self, frame, onset),
            Oracle::Trap(trap) => self.judge_trap(frame, onset, trap),
            Oracle::LostTool { tool_ids } => self.judge_lost_tool(frame, onset, tool_ids),
            Oracle::LostGear { gear_id } => {
                self.judge_lost_gear(frame, onset, gear_id);
                None
            }
            Oracle::Endure { tool_ids } => {
                self.judge_endure(frame, onset, tool_ids);
                None
            }
        }
    }

    /// Pick: the fruit latch, then the release once the fruit is held.
    fn judge_pick(&mut self, frame: &Frame, fresh: bool) -> Option<Verdict> {
        self.track_npc(frame, fresh);
        if frame.fruit && self.reward.is_none() {
            self.reward = Some(frame.tick);
            self.note(frame, "fruit", Value::Null);
        }
        self.resolve_when(frame, self.reward.is_some() && !frame.hold);
        None
    }

    /// The seeded Strange box: seen while present, consumed when it vanishes;
    /// the hold requirement, then the release.
    fn judge_seeded_box(&mut self, frame: &Frame, onset: u32) -> Option<Verdict> {
        if frame.count(STRANGE_BOX_ID) > 0 && self.item_seen.is_none() {
            self.item_seen = Some(frame.tick);
        }
        if self.item_seen.is_some()
            && frame.count(STRANGE_BOX_ID) == 0
            && self.item_cleared.is_none()
        {
            self.item_cleared = Some(frame.tick);
            self.note(frame, "box_consumed", Value::Null);
        }
        if let Some(verdict) = self.require_hold(frame, onset, DIALOG_ENGAGE_TICKS) {
            return Some(verdict);
        }
        self.resolve_when(frame, self.item_cleared.is_some() && !frame.hold);
        None
    }

    /// Mime or Maze: inside the trap latches the hold, leaving records the
    /// exit; the resolver needs both before the hold drops.
    fn judge_trap(&mut self, frame: &Frame, onset: u32, trap: super::TrapKind) -> Option<Verdict> {
        let inside = frame.tile.is_some_and(|(x, z, level)| {
            api::random::trapped_area(x, z, level) == Some(trap.kind())
        });
        if inside {
            self.trap_entered.get_or_insert(frame.tick);
            self.trap_hold |= frame.hold;
        } else if self.trap_entered.is_some() && self.trap_left.is_none() {
            self.trap_left = Some(frame.tick);
            self.note(frame, "trap_left", Value::Null);
        }
        if let Some(verdict) = self.require_hold(frame, onset, HOLD_RISE_TICKS) {
            return Some(verdict);
        }
        self.resolve_when(
            frame,
            self.trap_left.is_some() && self.trap_hold && !frame.hold,
        );
        None
    }

    /// Lost pickaxe / axe head: take the head, reattach, re-wield.
    fn judge_lost_tool(
        &mut self,
        frame: &Frame,
        onset: u32,
        tool_ids: &'static [i32],
    ) -> Option<Verdict> {
        self.lost.get_or_insert(onset);
        if self.restored.is_none() && frame.holds_any(tool_ids) {
            self.restored = Some(frame.tick);
            self.note(frame, "tool_restored", Value::Null);
        }
        if let Some(verdict) = self.require_hold(frame, onset, HOLD_RISE_TICKS) {
            return Some(verdict);
        }
        self.resolve_when(frame, self.restored.is_some() && !frame.hold);
        None
    }

    /// Big fish knocks the fishing tool to the ground: take it back.
    fn judge_lost_gear(&mut self, frame: &Frame, onset: u32, gear_id: i32) {
        self.lost.get_or_insert(onset);
        let base = self
            .baseline
            .as_ref()
            .map_or(1, |b| b.count(gear_id))
            .max(1);
        if self.restored.is_none() && frame.count(gear_id) >= base {
            self.restored = Some(frame.tick);
            self.note(frame, "gear_restored", Value::Null);
        }
        self.resolve_when(frame, self.restored.is_some() && !frame.hold);
    }

    /// Whirlpool, gas rock, ent: survive, keep the tool, keep working.
    fn judge_endure(&mut self, frame: &Frame, onset: u32, tool_ids: &'static [i32]) {
        if !frame.holds_any(tool_ids) && self.lost.is_none() {
            self.lost = Some(frame.tick);
            self.note(frame, "tool_lost", Value::Null);
        }
        if self.lost.is_some() && frame.holds_any(tool_ids) && self.restored.is_none() {
            self.restored = Some(frame.tick);
            self.note(frame, "tool_restored", Value::Null);
        }
        let survived = frame.tick.saturating_sub(onset) >= super::ENDURE_TICKS;
        let tool_ok = frame.holds_any(tool_ids);
        self.resolve_when(frame, survived && tool_ok && !frame.hold);
    }

    pub(super) fn resolve_when(&mut self, frame: &Frame, done: bool) {
        if done && self.resolved.is_none() {
            if let Some(xp) = frame.skill_xp {
                self.resolved = Some((frame.tick, xp));
                self.note(frame, "resolved", json!(xp));
            }
        }
    }

    /// The Guardian must take the slot within `game_ticks` of the onset.
    pub(super) fn require_hold(
        &self,
        frame: &Frame,
        onset: u32,
        game_ticks: u32,
    ) -> Option<Verdict> {
        (self.hold_rise.is_none() && frame.tick.saturating_sub(onset) > game_ticks).then(|| {
            Verdict::Fail(format!(
                "the Guardian never held the slot within {game_ticks} game ticks of the {} event \
                 (onset game tick {onset}, now game tick {})",
                self.cell.event, frame.tick
            ))
        })
    }

    /// Track the event NPC's presence; latches `npc_gone` after
    /// [`GONE_TICKS`] consecutive absent game ticks.
    pub(super) fn track_npc(&mut self, frame: &Frame, fresh: bool) {
        let present = match self.attacker {
            Some(attacker) => frame.npcs.iter().any(|npc| npc.index == attacker.index),
            None => !frame.npcs.is_empty(),
        };
        if present {
            self.npc_seen.get_or_insert(frame.tick);
            self.absent_ticks = 0;
        } else if fresh && self.npc_seen.is_some() {
            self.absent_ticks += 1;
            if self.absent_ticks >= GONE_TICKS && self.npc_gone.is_none() {
                self.npc_gone = Some(frame.tick);
                self.note(frame, "npc_gone", Value::Null);
            }
        }
    }

    /// The run goes on: fresh activity XP after the event resolved.
    fn resume_verdict(&mut self, frame: &Frame) -> Verdict {
        if let (Some((_, xp)), None) = (self.resolved, self.resumed) {
            if frame.skill_xp.is_some_and(|now| now > xp) {
                self.resumed = Some(frame.tick);
                self.note(frame, "resumed", json!(frame.skill_xp));
                return Verdict::Pass;
            }
        }
        Verdict::Pending
    }
}
