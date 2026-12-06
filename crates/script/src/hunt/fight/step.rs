//! The Fight mode machine: the frozen per-pass steps the effect pump reads —
//! from `start_execute` through the field pick, the engage cadence and the
//! safespot `ladder`.

use super::field::*;
use super::mode::{FightRuntime, IdleThen, Ladder, Mode, WaitCond};
use super::observation::{observation, scene_ready, FightNpc, FightObservation};
use super::projection::{shield_false, Projection, Style};
use super::{
    CHASE_SKIP_MS, CHASE_STALL_MS, ENGAGE_SETTLE_MS, FIELD_DIAG_MS, FIELD_RADIUS, FIGHT_MS,
    FIGHT_PASSES, HOP_ATTEMPTS, KILL_GRACE_MS, LEASH_SKIP_MS, PULL_SKIP_MS, REFUSED_SKIP_MS,
    RE_ENGAGE_MS, SAFESPOT_BLIND_MS, TAKEN_SKIP_MS, TAVERLEY_BLACK, TAVERLEY_BLUE,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

impl FightRuntime {
    pub(super) fn start_execute(&mut self, proj: &Projection) -> Value {
        self.clock.arm(FIGHT_MS);
        self.pass = 0;
        self.mode = Mode::Status;
        let name = proj.site.target.to_lowercase();
        self.emit(json!({ "kind": "status", "message": format!("fighting {name}s") }))
    }

    pub(super) fn begin_idle(
        &mut self,
        then: IdleThen,
        proj: &Projection,
        obs: &FightObservation,
    ) -> Value {
        self.idle_then = then;
        self.idle_after_sustain = false;
        self.mode = Mode::Idling;
        let _ = (proj, obs);
        self.emit(json!({ "kind": "sustain" }))
    }

    pub(super) fn finish_idle(&mut self, proj: &Projection) -> Value {
        match self.idle_then {
            IdleThen::Yield => self.yield_now(),
            IdleThen::Continue => {
                self.mode = Mode::Pass;
                self.pass_from_head(proj)
            }
        }
    }

    pub(super) fn begin_wait_fed(&mut self, cond: WaitCond, ms: u64) -> Value {
        self.wait_cond = cond;
        self.wait_until = Some(self.now() + Duration::from_millis(ms));
        self.wait_after_sustain = true;
        self.mode = Mode::WaitFed;
        self.emit(json!({ "kind": "sustain" }))
    }

    pub(super) fn wait_cond_met(&self, proj: &Projection, obs: &FightObservation) -> bool {
        match self.wait_cond {
            WaitCond::EngageSettle => {
                (holds_anchor(proj.style, proj.site.fire_at_range) && !at_tile(obs, anchor(proj)))
                    || field(self, proj, obs, FIELD_RADIUS).is_empty()
            }
            WaitCond::AtAnchor => at_tile(obs, anchor(proj)),
        }
    }

    pub(super) fn pass_from_head(&mut self, proj: &Projection) -> Value {
        self.pass += 1;
        if self.pass > FIGHT_PASSES || self.clock.bound_reached() {
            return self.yield_now();
        }
        let obs = observation();
        if !scene_ready(&obs)
            || obs.hold
            || obs.ours
            || proj.died
            || obs.chat_continue
            || shield_false(proj)
        {
            self.interrupt_watch();
            return self.yield_now();
        }
        if (!proj.has_food || proj.need_eat) && retreat_due(proj, &obs) {
            return self.yield_now();
        }
        if proj.site.ranged_threat && !proj.has_food {
            return self.yield_now();
        }
        if proj.need_eat {
            self.mode = Mode::Eating;
            return self.emit(json!({ "kind": "eat" }));
        }
        self.after_eat(proj)
    }

    pub(super) fn after_eat(&mut self, proj: &Projection) -> Value {
        let obs = observation();
        if proj.hp_fraction < proj.panic_hp {
            return self.yield_now();
        }
        match self.ladder(proj, &obs) {
            Ladder::Held => {}
            Ladder::Walk => return self.begin_walk(proj),
        }
        if self.settle_kill(proj, &obs) {
            return self.yield_now();
        }
        if holds_anchor(proj.style, proj.site.fire_at_range) && !at_tile(&obs, anchor(proj)) {
            return self.begin_walk(proj);
        }
        self.field_logic(proj)
    }

    pub(super) fn begin_walk(&mut self, proj: &Projection) -> Value {
        let obs = observation();
        let spot = anchor(proj);
        if at_tile(&obs, spot) {
            self.mode = Mode::Pass;
            return self.field_logic(proj);
        }
        self.interrupt_watch();
        self.walk_attempts_left = HOP_ATTEMPTS;
        self.walk_after_walk = false;
        self.walk_after_sustain = false;
        self.mode = Mode::Walking;
        let where_ = if uses_safespot(proj.style) {
            format!("safespot {}", proj.safespot_index)
        } else {
            "the melee anchor".to_string()
        };
        self.emit(json!({ "kind": "status", "message": format!("returning to {where_}") }))
    }

    /// The frozen Taverley-blue leash: an engaged npc that left the field
    /// goes on the unattackable clock, then onto the leash skip.
    fn taverley_leash(&mut self, proj: &Projection, obs: &FightObservation, now: Instant) {
        if proj.site.key != TAVERLEY_BLUE || proj.style != Style::Range {
            return;
        }
        let Some(idx) = self.engaged else {
            return;
        };
        let rows = field(self, proj, obs, FIELD_RADIUS);
        if rows.iter().any(|n| n.index == idx) {
            self.unattackable_since = None;
            return;
        }
        let since = *self.unattackable_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= Duration::from_millis(SAFESPOT_BLIND_MS) {
            self.skip
                .insert(idx, now + Duration::from_millis(LEASH_SKIP_MS));
            self.clear_target();
        }
    }

    fn track_sightings(&mut self, rows: &[&FightNpc], now: Instant) {
        for n in rows {
            if let Some(tile) = n.network_tile() {
                let next = note_sighting(self.seen.get(&n.index), tile, now);
                self.seen.insert(n.index, next);
            }
        }
    }

    /// The frozen live-target lookup: the field row first, else the self
    /// target row when the script still points at it.
    fn live_target_row<'a>(
        &self,
        rows: &[&'a FightNpc],
        obs: &'a FightObservation,
        idx: i32,
    ) -> Option<&'a FightNpc> {
        if let Some(n) = rows.iter().copied().find(|n| n.index == idx) {
            return Some(n);
        }
        if obs.self_target_kind == 1 && obs.self_target_index == idx {
            return obs.npcs.iter().find(|n| n.index == idx);
        }
        None
    }

    /// The frozen live-target bookkeeping: taken-by-another, the damage
    /// clock, the chase stall and the re-engage cadence. `Some` returns the
    /// effect that ends `field_logic` for this pass.
    fn live_target_reply(
        &mut self,
        proj: &Projection,
        obs: &FightObservation,
        live: &FightNpc,
        now: Instant,
    ) -> Option<Value> {
        if live.target_kind == 2 && live.target_index != obs.self_slot {
            let name = proj.site.target.to_lowercase();
            self.skip
                .insert(live.index, now + Duration::from_millis(TAKEN_SKIP_MS));
            self.clear_target();
            self.mode = Mode::Pass;
            return Some(self.emit(json!({
                "kind": "log",
                "message": format!("{name} {} was taken by another player. Finding another.", live.index),
            })));
        }
        if live.health != self.engaged_health {
            if self.engaged_health != -1 && live.health < self.engaged_health {
                self.damaged_at = now;
            }
            self.engaged_health = live.health;
            self.engaged_at = now;
        }
        if !holds_anchor(proj.style, proj.site.fire_at_range)
            && now.saturating_duration_since(self.damaged_at)
                > Duration::from_millis(CHASE_STALL_MS)
        {
            self.skip
                .insert(live.index, now + Duration::from_millis(CHASE_SKIP_MS));
            self.clear_target();
            self.mode = Mode::Pass;
            return Some(self.pass_from_head(proj));
        }
        if now.saturating_duration_since(self.engaged_at) < Duration::from_millis(RE_ENGAGE_MS) {
            if proj.has_arm_special {
                self.pending_npc = Some(live.clone());
                self.mode = Mode::EngagingArm;
                // Re-engage cadence: arm then idle, not a fresh Attack.
                self.idle_then = IdleThen::Continue;
                return Some(self.emit(json!({ "kind": "arm-special" })));
            }
            return Some(self.begin_idle(IdleThen::Continue, proj, obs));
        }
        None
    }

    pub(super) fn field_logic(&mut self, proj: &Projection) -> Value {
        let obs = observation();
        let now = self.now();
        self.taverley_leash(proj, &obs, now);
        let rows = field(self, proj, &obs, FIELD_RADIUS);
        self.track_sightings(&rows, now);
        if let Some(live) = self
            .engaged
            .and_then(|idx| self.live_target_row(&rows, &obs, idx))
        {
            if let Some(effect) = self.live_target_reply(proj, &obs, live, now) {
                return effect;
            }
        }
        let Some(target) = pick_target(self, proj, &obs, &rows).cloned() else {
            return self.explain_and_idle(proj, &obs, now);
        };
        if holds_anchor(proj.style, proj.site.fire_at_range) && !in_reach(self, proj, &target) {
            self.skip
                .insert(target.index, now + Duration::from_millis(LEASH_SKIP_MS));
            self.mode = Mode::Pass;
            return self.pass_from_head(proj);
        }
        self.begin_engage(target, proj)
    }

    pub(super) fn explain_and_idle(
        &mut self,
        proj: &Projection,
        obs: &FightObservation,
        now: Instant,
    ) -> Value {
        if proj.has_vlog
            && now.saturating_duration_since(self.diag_at) >= Duration::from_millis(FIELD_DIAG_MS)
        {
            self.diag_at = now;
            let _ = obs;
        }
        self.begin_idle(IdleThen::Yield, proj, obs)
    }

    pub(super) fn begin_engage(&mut self, target: FightNpc, proj: &Projection) -> Value {
        if shield_false(proj) {
            let obs = observation();
            return self.begin_idle(IdleThen::Continue, proj, &obs);
        }
        self.pending_npc = Some(target);
        self.mode = Mode::EngagingArm;
        self.emit(json!({ "kind": "arm-special" }))
    }

    /// The frozen current-target lookup for `after_arm`: the field row that
    /// still matches the pending npc, when a safespot style holds the anchor.
    fn engage_current(
        &mut self,
        proj: &Projection,
        obs: &FightObservation,
        target: &FightNpc,
    ) -> Option<FightNpc> {
        if !uses_safespot(proj.style) {
            return Some(target.clone());
        }
        field(self, proj, obs, FIELD_RADIUS)
            .into_iter()
            .find(|n| n.index == target.index && n.id == target.id && n.name == target.name)
            .cloned()
    }

    pub(super) fn after_arm(&mut self, proj: &Projection) -> Value {
        if shield_false(proj) {
            let obs = observation();
            return self.begin_idle(IdleThen::Continue, proj, &obs);
        }
        let obs = observation();
        let Some(target) = self.pending_npc.clone() else {
            return self.begin_idle(IdleThen::Continue, proj, &obs);
        };
        let Some(current) = self.engage_current(proj, &obs, &target) else {
            return self.begin_idle(IdleThen::Continue, proj, &obs);
        };
        if uses_safespot(proj.style)
            && (!scene_ready(&obs)
                || obs.hold
                || obs.ours
                || proj.died
                || current.target_kind == 2 && current.target_index != obs.self_slot
                || !at_tile(&obs, anchor(proj))
                || !in_reach(self, proj, &current)
                || self.skip_due(current.index))
        {
            return self.begin_idle(IdleThen::Continue, proj, &obs);
        }
        let shown = if current.name.is_empty() {
            proj.site.target.to_lowercase()
        } else {
            current.name.to_lowercase()
        };
        self.engaged_name = shown;
        if Some(current.index) == self.engaged {
            self.reissues += 1;
        } else {
            self.reissues = 0;
        }
        self.pending_npc = Some(current.clone());
        self.mode = Mode::EngagingNpc;
        self.emit(json!({
            "kind": "npc",
            "name": current.name,
            "action": "Attack",
            "index": current.index,
        }))
    }

    pub(super) fn after_npc(&mut self, queued: bool, proj: &Projection) -> Value {
        let Some(target) = self.pending_npc.clone() else {
            return self.aborted("missing engage target");
        };
        if !queued {
            self.skip.insert(
                target.index,
                self.now() + Duration::from_millis(REFUSED_SKIP_MS),
            );
            let obs = observation();
            let name = proj.site.target.to_lowercase();
            self.mode = Mode::Idling;
            self.idle_then = IdleThen::Continue;
            self.idle_after_sustain = false;
            let _ = name;
            return self.begin_idle(IdleThen::Continue, proj, &obs);
        }
        self.mode = Mode::EngagingSetTarget;
        self.emit(json!({ "kind": "set-target", "index": target.index }))
    }

    pub(super) fn after_set_target(&mut self, proj: &Projection) -> Value {
        let Some(target) = self.pending_npc.clone() else {
            return self.aborted("missing engage target");
        };
        self.set_target(target.index);
        self.engaged_at = self.now();
        self.engaged_health = -1;
        let _ = proj;
        self.begin_wait_fed(WaitCond::EngageSettle, ENGAGE_SETTLE_MS)
    }

    pub(super) fn after_engage_settle(&mut self, proj: &Projection) -> Value {
        let obs = observation();
        if holds_anchor(proj.style, proj.site.fire_at_range) && !at_tile(&obs, anchor(proj)) {
            if let Some(idx) = self.pending_npc.as_ref().map(|n| n.index) {
                self.skip
                    .insert(idx, self.now() + Duration::from_millis(PULL_SKIP_MS));
            }
            self.clear_target();
        }
        self.mode = Mode::Pass;
        self.pass_from_head(proj)
    }

    pub(super) fn settle_kill(&mut self, proj: &Projection, obs: &FightObservation) -> bool {
        let Some(idx) = self.engaged else {
            return false;
        };
        if still_there(&proj.site, idx, obs) {
            self.seen_at = self.now();
            return false;
        }
        let killed = self.now().saturating_duration_since(self.seen_at)
            < Duration::from_millis(KILL_GRACE_MS);
        if killed {
            // Frozen `host.countKill(); host.log(`${name} ${idx} down`)`.
            let name = if self.engaged_name.is_empty() {
                proj.site.target.to_lowercase()
            } else {
                self.engaged_name.clone()
            };
            self.notes.push(json!({ "kind": "count-kill" }));
            self.notes
                .push(json!({ "kind": "log", "message": format!("{name} {idx} down") }));
        }
        self.reset_task();
        true
    }

    pub(super) fn ladder(&mut self, proj: &Projection, obs: &FightObservation) -> Ladder {
        let hp = obs.hp_effective;
        let on_spot = at_tile(obs, anchor(proj));
        watch(self, proj, on_spot);
        let state = SpotState {
            ranged_threat: proj.site.ranged_threat,
            on_spot,
        };
        let hurt = hurt_on_spot(&state, self.last_hp, hp);
        self.last_hp = if on_spot { hp } else { -1 };
        if !uses_safespot(proj.style) {
            return Ladder::Held;
        }
        let alternate_spot = {
            if proj.site.key == TAVERLEY_BLACK
                && proj.style == Style::Range
                && at_tile(obs, anchor(proj))
                && self.engaged.is_none()
                && self.loot_target.is_none()
            {
                alternate(self, proj, obs)
            } else {
                None
            }
        };
        if let Some(alt) = alternate_spot {
            // Caller emits set-safespot then walks. Keep it internal: next pass
            // reads safespotIndex from projection, so we cannot mutate it here.
            let _ = alt;
        }
        if !hurt
            && proj.style == Style::Range
            && (proj.site.key == TAVERLEY_BLACK || proj.site.key == TAVERLEY_BLUE)
            && (self.engaged.is_some() || self.loot_target.is_some())
        {
            return Ladder::Held;
        }
        if field(self, proj, obs, FIELD_RADIUS)
            .iter()
            .any(|n| in_reach(self, proj, n))
        {
            self.blind_since = self.now();
        }
        let blind_ms = self
            .now()
            .saturating_duration_since(self.blind_since)
            .as_millis() as u64;
        let next = next_safespot(
            proj.safespot_index,
            proj.site.safespots.len(),
            hurt,
            blind_ms,
        );
        if next == proj.safespot_index {
            return Ladder::Held;
        }
        self.blind_since = self.now();
        self.skip.clear();
        Ladder::Walk
    }
}
