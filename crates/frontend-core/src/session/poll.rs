//! The per-frame poll: removals, worker reaping, capacity, views, operation
//! logging and settlement of script Starts.

use super::*;
use crate::capacity::CapacityWarning;
use crate::operations::{write_op, ActionKind, Outcome};
use crate::views::Inputs;
use api::hostlog::{Category, Level, Source};
use host::CapacityEval;
use host::SlotArm;

impl<Io> OperatorSession<Io> {
    /// One UI frame or headless tick: advances removals, reaps finished workers, resolves
    /// script Start/Stop for every slot, refreshes rows and projections, and settles
    /// operations. The resource meter samples once a second.
    pub fn poll(&mut self) {
        self.poll_at(Instant::now());
    }

    /// Post the operator Login for slots whose live fixture relogged itself. A real
    /// one-shot Login for any bot, scripted or not.
    #[cfg(feature = "live-harness")]
    pub(super) fn service_live_relog_logins(&mut self) {
        let Some(play) = self.play.as_ref() else {
            return;
        };
        for name in self.live_runner.take_relog_logins() {
            if let Some(arm) = play.arm(&name) {
                arm.arm_explicit_login();
            }
        }
    }

    pub fn poll_at(&mut self, now: Instant) {
        self.advance_removals(now);
        self.poll_host_at(now);
    }

    /// Second half of [`Self::poll`]. Front ends that run their own work between the
    /// phases call the two halves directly.
    pub fn poll_host(&mut self) {
        self.poll_host_at(Instant::now());
    }

    pub(super) fn poll_host_at(&mut self, now: Instant) {
        self.prepare_host_poll();
        let status_changed = self.poll_play_statuses();
        self.maybe_refresh_views(now, status_changed);
        self.resources
            .poll(now, self.play.as_ref(), self.selected.as_deref());
        self.refresh_capacity(now);
        self.settle_commands();
        if self.commands.book.has_pending() || !self.op_changes.is_empty() {
            self.host_poll_seen = None;
        }
    }

    fn prepare_host_poll(&mut self) {
        #[cfg(feature = "live-harness")]
        self.service_live_relog_logins();
        self.sync_snapshot();
        self.reconcile_profile_order();
        self.poll_order_writes();
        self.refresh_fleet_result();
        self.transitions.clear();
        self.op_changes.clear();
        self.take_preparations(false);
        self.take_writes();
        self.take_native_deliveries(false);
        self.log_operations();
    }

    fn poll_play_statuses(&mut self) -> bool {
        let Some(play) = self.play.as_ref() else {
            return false;
        };
        play.pump_script_lifecycles();
        play.statuses_into(&mut self.polled);
        self.poll_starts();
        let status_changed = statuses_changed(&self.statuses, &self.polled);
        record_transitions(&self.statuses, &self.polled, &mut self.transitions);
        std::mem::swap(&mut self.statuses, &mut self.polled);
        self.finish_memory_relogs();
        self.log_poll();
        self.settle_operations();
        self.log_operations();
        status_changed
    }

    fn maybe_refresh_views(&mut self, now: Instant, status_changed: bool) {
        let key = (
            self.frames
                .generation
                .load(std::sync::atomic::Ordering::Relaxed),
            self.host_poll_generation(),
        );
        if !status_changed && self.host_poll_seen == Some(key) {
            return;
        }
        self.refresh_views(now);
        self.host_poll_seen = Some(key);
    }

    fn host_poll_generation(&self) -> u64 {
        self.capacity_generation
            .wrapping_add(self.profiles_generation)
            .wrapping_add(self.start_places.len() as u64)
            .wrapping_add(hash_optional_name(self.selected.as_deref()))
    }

    /// Evaluate host capacity once per [`CAPACITY_EVAL_EVERY`]; the notice
    /// text is rebuilt only when the warning's figures change.
    pub(super) fn refresh_capacity(&mut self, now: Instant) {
        if self.capacity_due.is_some_and(|due| now < due) {
            return;
        }
        self.capacity_due = Some(now + CAPACITY_EVAL_EVERY);
        let eval = self.play.as_ref().map_or(CapacityEval::Clear, |play| {
            play.capacity()
                .evaluate(now, self.capacity_render.to_host())
        });
        self.apply_capacity(eval);
    }

    /// Show, keep, hide or clear the warning, logging each transition into
    /// or out of it once.
    pub(super) fn apply_capacity(&mut self, eval: CapacityEval) {
        let was_warning = self.capacity_kind == CapacityKind::Warn;
        let kind = match eval {
            CapacityEval::Warn(host_warning) => {
                let warning = CapacityWarning::from_host(host_warning);
                if self.capacity.as_ref().map(CapacityNotice::warning) != Some(warning) {
                    self.capacity = Some(CapacityNotice::from_warning(warning));
                    self.capacity_generation = self.capacity_generation.wrapping_add(1);
                }
                if !was_warning {
                    if let Some(notice) = self.capacity.as_ref() {
                        host_log!(Category::Lifecycle, Level::Warn, "{}", notice.notice_text());
                    }
                }
                CapacityKind::Warn
            }
            CapacityEval::Silence => {
                if was_warning {
                    host_log!(
                        Category::Lifecycle,
                        Level::Info,
                        "Host warning hidden: no game packets for 10 s, so the game server is \
                         quiet, not this machine"
                    );
                }
                CapacityKind::Silence
            }
            CapacityEval::Clear => {
                if was_warning {
                    host_log!(Category::Lifecycle, Level::Info, "Host is keeping up again");
                }
                CapacityKind::Clear
            }
        };
        if kind != CapacityKind::Warn && self.capacity.take().is_some() {
            self.capacity_generation = self.capacity_generation.wrapping_add(1);
        }
        self.capacity_kind = kind;
    }

    /// Move the operation outcomes recorded since the last take onto each
    /// slot's log (`op#<id> <action> <outcome>`) and keep them for the
    /// rows.
    pub(super) fn log_operations(&mut self) {
        let start = self.op_changes.len();
        self.operations.append_changes(&mut self.op_changes);
        if self.op_changes.len() == start {
            return;
        }
        let log = crate::log::global();
        for change in self.op_changes[start..]
            .iter()
            .filter(|c| crate::views::tracked(c))
        {
            self.op_line.clear();
            let _ = write_op(&mut self.op_line, change.id, change.action, &change.outcome);
            let (source, level) = crate::views::log_class(change);
            log.slot_line(&change.slot, source, level, &self.op_line);
        }
    }

    /// Replace the Start-all / marked-Start places used by [`update_row`].
    /// Called only when the admit queue published a change.
    pub fn publish_start_queue(&mut self, place_of: impl Fn(&str) -> Option<QueuePlace>) {
        self.start_places.clear();
        for name in self.fleet.members() {
            if let Some(place) = place_of(name) {
                self.start_places.insert(name.clone(), place);
            }
        }
        self.refresh_views(Instant::now());
    }

    pub(super) fn refresh_views(&mut self, now: Instant) {
        let selected = self.selected.as_deref();
        let card = selected
            .and_then(|name| self.vault.as_ref()?.get(name))
            .and_then(|profile| profile.settings.script_assignment.as_ref())
            .map(|assignment| {
                if assignment.display_name.is_empty() {
                    assignment.identity.as_str()
                } else {
                    assignment.display_name.as_str()
                }
            });
        let walks = {
            let guard = self
                .frames
                .walk_arms()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.clone()
        };
        let input = Inputs {
            members: self.fleet.members(),
            selected,
            statuses: &self.statuses,
            play: self.play.as_ref(),
            walks: Some(&walks),
            card,
            start_places: &self.start_places,
            now,
        };
        self.views.refresh(&input, &self.op_changes);
    }

    /// Move this poll's transitions and every slot's staged script lines
    /// onto the shared log. Script lines stay readable for one poll through
    /// [`Self::script_lines`] (harness watches).
    pub(super) fn log_poll(&mut self) {
        let log = crate::log::global();
        for change in &self.transitions {
            let routine = self.slot_stream_routine(&change.slot);
            let scene_level = if routine { Level::Debug } else { Level::Info };
            let (source, level, text) =
                Self::transition_log_line(change, scene_level, &mut self.ingame_streams);
            log.slot_line(&change.slot, source, level, &text);
        }
        for status in &self.statuses {
            if status.ingame
                && self.ingame_streams.get(&status.username) != Some(&status.stream_epoch)
            {
                self.ingame_streams
                    .insert(status.username.clone(), status.stream_epoch);
            }
        }
        self.script_lines.clear();
        let Some(play) = self.play.as_ref() else {
            return;
        };
        for status in &self.statuses {
            for line in play.script_take_pending_logs(&status.username) {
                let (source, level) = crate::log::classify_script_line(&line);
                log.slot_line(&status.username, source, level, &line);
                self.script_lines.push((status.username.clone(), line));
            }
        }
    }

    /// Whether `slot`'s stream is already in game, so an `ingame`/scene flip
    /// is a routine region rebuild rather than a first sight.
    fn slot_stream_routine(&self, slot: &str) -> bool {
        self.statuses
            .iter()
            .find(|status| status.username == slot)
            .is_some_and(|status| self.ingame_streams.get(slot) == Some(&status.stream_epoch))
    }

    /// The log source, level and text a transition writes, consuming a
    /// SlotUp's in-game stream bookkeeping.
    fn transition_log_line<'a>(
        change: &'a SlotTransition,
        scene_level: Level,
        ingame_streams: &mut HashMap<String, u32>,
    ) -> (Source, Level, std::borrow::Cow<'a, str>) {
        match change.transition.kind() {
            TransitionKind::SlotUp => {
                ingame_streams.remove(&change.slot);
                (Source::Host, Level::Info, "slot up".into())
            }
            TransitionKind::LoginError => {
                let e = change.transition.error().unwrap_or_default();
                let line = if e.starts_with("Login stopped") {
                    std::borrow::Cow::Borrowed(e)
                } else {
                    format!("login {e}").into()
                };
                (Source::Login, Level::Error, line)
            }
            TransitionKind::Ingame => (Source::Login, scene_level, "ingame".into()),
            TransitionKind::Scene => {
                let scene = change.transition.state().unwrap_or_default();
                (Source::Host, scene_level, format!("scene {scene}").into())
            }
            TransitionKind::Welcome => {
                let line = change.transition.text().unwrap_or_default();
                (Source::Login, Level::Info, line.into())
            }
            TransitionKind::WelcomeFailure => {
                let line = change.transition.error().unwrap_or_default();
                (Source::Login, Level::Warn, line.into())
            }
        }
    }

    /// Script lines taken by the last poll, `(slot, line)` in order.
    pub fn script_lines(&self) -> &[(String, String)] {
        &self.script_lines
    }

    /// First half of [`Self::poll`]: reap finished workers, start the
    /// spawns that waited for them and advance pending removals (stop on
    /// disconnect or timeout). Never joins a live worker.
    pub fn advance_removals(&mut self, now: Instant) {
        if let Some(play) = self.play.as_mut() {
            play.pump_worker_reaps();
        }
        self.spawn_deferred();
        if self.removals.is_empty() {
            return;
        }
        let play = self.play.as_ref();
        let ready: Vec<(String, bool)> = self
            .removals
            .iter()
            .map(|(name, pending)| Self::removal_ready(name, pending, play, now))
            .collect();
        for (name, stop) in ready {
            if stop {
                if let Some(play) = self.play.as_mut() {
                    play.begin_stop_slot(&name);
                }
            }
            if stop || !self.still_removal_owner(&name) {
                self.removals.remove(&name);
            }
        }
    }

    /// Whether a pending removal is ready to stop its slot: the arm is gone,
    /// or the current lifetime owns it and is disconnected or timed out.
    fn removal_ready(
        name: &str,
        pending: &PendingRemoval<Io>,
        play: Option<&Play>,
        now: Instant,
    ) -> (String, bool) {
        let current_arm = play.and_then(|p| p.arm(name));
        let owns_current_lifetime = current_arm
            .as_ref()
            .is_some_and(|arm| Arc::ptr_eq(arm, &pending.arm));
        let disconnected = !play.is_some_and(|p| p.slot_connected(name));
        let timed_out = now.saturating_duration_since(pending.started) >= SLOT_REMOVE_TIMEOUT;
        (
            name.to_string(),
            current_arm.is_none() || (owns_current_lifetime && (disconnected || timed_out)),
        )
    }

    /// Whether `name`'s pending removal still belongs to the slot's current
    /// arm; a replacement arm means the stale entry is dropped, not stopped.
    fn still_removal_owner(&self, name: &str) -> bool {
        self.play
            .as_ref()
            .and_then(|play| play.arm(name))
            .is_some_and(|arm| Self::arm_matches_pending_removal(&arm, name, &self.removals))
    }

    /// Whether `arm` is the arm the pending removal for `name` holds.
    fn arm_matches_pending_removal(
        arm: &Arc<SlotArm>,
        name: &str,
        removals: &HashMap<String, PendingRemoval<Io>>,
    ) -> bool {
        removals
            .get(name)
            .is_some_and(|pending| Arc::ptr_eq(arm, &pending.arm))
    }

    /// Start every queued spawn whose previous worker has exited. It spawns
    /// from the durable row as it is now (a save made while it waited
    /// applies), keeping the surface's per-spawn render choices.
    pub(super) fn spawn_deferred(&mut self) {
        if self.deferred.is_empty() {
            return;
        }
        let Some(play) = self.play.as_ref() else {
            return;
        };
        let ready: Vec<String> = self
            .deferred
            .keys()
            .filter(|name| !play.slot_stopping(name))
            .cloned()
            .collect();
        for name in ready {
            let Some(spawn) = self.deferred.remove(&name) else {
                continue;
            };
            self.mem_relog.remove(&name);
            self.old_lifetime_retired(&name);
            let Some(mut profile) = self.durable_profile(&name).cloned() else {
                continue;
            };
            profile.settings.raster = spawn.profile.settings.raster;
            profile.settings.lowmem = spawn.profile.settings.lowmem;
            if let Some(arm) = spawn.arm.as_ref() {
                arm.set_auto_login(profile.settings.auto_login);
            }
            let Some(play) = self.play.as_mut() else {
                return;
            };
            if let Err(error) = play.try_spawn_slot(profile, spawn.input, spawn.mailbox, spawn.arm)
            {
                crate::log::global().slot_line(&name, Source::Host, Level::Error, &error);
            }
        }
    }

    pub(super) fn poll_starts(&mut self) {
        let Some(play) = self.play.as_ref() else {
            return;
        };
        if self.starts.is_empty() {
            return;
        }
        let mut settled = Vec::new();
        for (name, op) in &self.starts {
            match play.script_poll_start(name) {
                script::StartPoll::Pending => {}
                script::StartPoll::Settled(outcome) => {
                    settled.push((name.clone(), *op, Some(outcome)))
                }
                script::StartPoll::NotOwed => settled.push((name.clone(), *op, None)),
            }
        }
        for (slot, op, outcome) in settled {
            self.starts.remove(&slot);
            let result = match &outcome {
                Some(script::StartOutcome::Ready) => Outcome::COMPLETED,
                Some(script::StartOutcome::Failed(error)) => Outcome::failed(error.clone()),
                Some(script::StartOutcome::Rejected(error)) => Outcome::failed(error.to_string()),
                Some(script::StartOutcome::Cancelled) | None => Outcome::CANCELLED,
            };
            self.operations.set(op, &slot, result);
            self.settled_starts.push(StartSettled { slot, op, outcome });
        }
    }

    pub(super) fn settle_operations(&mut self) {
        let play = self.play.as_ref();
        let statuses = &self.statuses;
        let removals = &self.removals;
        let deferred = &self.deferred;
        self.operations.settle(|action, slot| {
            Self::settle_operation_action(action, slot, play, statuses, removals, deferred)
        });
    }

    /// The outcome a pending operation settles to, or `None` to leave it
    /// pending.
    fn settle_operation_action(
        action: ActionKind,
        slot: &str,
        play: Option<&Play>,
        statuses: &[SlotStatus],
        removals: &HashMap<String, PendingRemoval<Io>>,
        deferred: &HashMap<String, DeferredSpawn>,
    ) -> Option<Outcome> {
        let row = statuses.iter().find(|s| s.username == slot);
        let arm = play.and_then(|p| p.arm(slot));
        match action {
            ActionKind::Login => Self::settle_login_action(row, arm.as_ref(), slot, deferred),
            ActionKind::Logout => match row {
                Some(row) if row.connected => None,
                _ => Some(Outcome::COMPLETED),
            },
            ActionKind::Remove => {
                let stopping = play.is_some_and(|p| p.slot_stopping(slot));
                (!removals.contains_key(slot) && arm.is_none() && !stopping)
                    .then_some(Outcome::COMPLETED)
            }
            ActionKind::ScriptStop => {
                let state = play.map_or(script::RunState::Idle, |p| p.script_state(slot));
                matches!(state, script::RunState::Idle | script::RunState::Error)
                    .then_some(Outcome::COMPLETED)
            }
            ActionKind::ScriptPause => Self::settle_script_pause(play, slot),
            ActionKind::ScriptResume => Self::settle_script_resume(play, slot),
            ActionKind::Select
            | ActionKind::Load
            | ActionKind::ScriptStart
            | ActionKind::SaveProfile
            | ActionKind::DeleteProfile
            | ActionKind::SyncSettings => None,
        }
    }

    /// The Login outcome: a row that never spawned with no arm and no deferred
    /// spawn cancels; otherwise the row's terminal state or the arm's latch.
    fn settle_login_action(
        row: Option<&SlotStatus>,
        arm: Option<&Arc<SlotArm>>,
        slot: &str,
        deferred: &HashMap<String, DeferredSpawn>,
    ) -> Option<Outcome> {
        let row = match row {
            Some(row) => row,
            None if arm.is_none() && !deferred.contains_key(slot) => {
                return Some(Outcome::CANCELLED)
            }
            None => return None,
        };
        if row.ingame {
            Some(Outcome::COMPLETED)
        } else if let Some(error) = row.terminal_startup_error() {
            Some(Outcome::failed(error.to_string()))
        } else if row.worker_terminal.is_some() {
            Some(Outcome::failed(
                row.error.clone().unwrap_or_else(|| "worker ended".into()),
            ))
        } else if arm.as_ref().is_some_and(|arm| arm.login_latched()) {
            Some(Outcome::CANCELLED)
        } else {
            None
        }
    }

    /// The ScriptPause outcome: paused completes, idle or errored skips.
    fn settle_script_pause(play: Option<&Play>, slot: &str) -> Option<Outcome> {
        match play.map_or(script::RunState::Idle, |p| p.script_state(slot)) {
            script::RunState::Paused => Some(Outcome::COMPLETED),
            script::RunState::Idle | script::RunState::Error => {
                Some(Outcome::skipped("no running script"))
            }
            _ => None,
        }
    }

    /// The ScriptResume outcome: paused is a no-op, idle or errored skips,
    /// anything else completes.
    fn settle_script_resume(play: Option<&Play>, slot: &str) -> Option<Outcome> {
        match play.map_or(script::RunState::Idle, |p| p.script_state(slot)) {
            script::RunState::Paused => None,
            script::RunState::Idle | script::RunState::Error => Some(Outcome::skipped("no script")),
            _ => Some(Outcome::COMPLETED),
        }
    }
}

/// Whether the new rows differ in any field a view derives from. The host
/// writes its status rows directly, bypassing `FrameShared`, so the shared
/// generation alone cannot fence a status change; this exact comparison
/// can. Instant fields are excluded: they only feed the elapsed text of a
/// row whose phase is already derived from the other fields.
fn statuses_changed(previous: &[SlotStatus], current: &[SlotStatus]) -> bool {
    previous.len() != current.len()
        || previous
            .iter()
            .zip(current.iter())
            .any(|(p, s)| status_fields_changed(p, s))
}

fn status_fields_changed(p: &SlotStatus, s: &SlotStatus) -> bool {
    p.username != s.username
        || p.world != s.world
        || p.startup_phase != s.startup_phase
        || p.startup_progress_percent != s.startup_progress_percent
        || p.startup_progress_message != s.startup_progress_message
        || p.connected != s.connected
        || p.ingame != s.ingame
        || p.scene_state != s.scene_state
        || p.login_lowmem != s.login_lowmem
        || p.error != s.error
        || p.login_refusal != s.login_refusal
        || p.worker_terminal != s.worker_terminal
        || p.runenergy != s.runenergy
        || p.run_sends != s.run_sends
        || p.tile_x != s.tile_x
        || p.tile_z != s.tile_z
        || p.tile_level != s.tile_level
        || p.player != s.player
        || p.main_modal_id != s.main_modal_id
        || p.welcome_hold != s.welcome_hold
        || p.welcome_failure != s.welcome_failure
        || p.welcome_notice != s.welcome_notice
        || p.walk_x != s.walk_x
        || p.walk_z != s.walk_z
        || p.walk_level != s.walk_level
        || p.queue_position != s.queue_position
        || p.queue_total != s.queue_total
        || p.queue_blocker != s.queue_blocker
        || p.login_latched != s.login_latched
        || p.login_latch_reason != s.login_latch_reason
        || p.bytes_in != s.bytes_in
        || p.bytes_out != s.bytes_out
        || p.stream_epoch != s.stream_epoch
        || p.chat_head != s.chat_head
        || p.chat_seq != s.chat_seq
        || p.tutorial_pending != s.tutorial_pending
        || p.random != s.random
        || p.condition != s.condition
        || p.survival != s.survival
        || p.script_paint != s.script_paint
}

fn record_transitions(
    previous: &[SlotStatus],
    current: &[SlotStatus],
    out: &mut Vec<SlotTransition>,
) {
    for (index, s) in current.iter().enumerate() {
        let name = s.username.as_str();
        let before = previous
            .get(index)
            .filter(|p| p.username == s.username)
            .or_else(|| find_status_by_name(previous, &s.username));
        record_slot_transition(before, s, name, out);
    }
}

fn find_status_by_name<'a>(previous: &'a [SlotStatus], name: &str) -> Option<&'a SlotStatus> {
    previous.iter().find(|p| p.username == name)
}

/// The transitions one slot's row change records: a new row is a slot up
/// (plus any login error); a changed row reports its error, ingame, scene,
/// welcome and welcome-failure flips.
fn record_slot_transition(
    before: Option<&SlotStatus>,
    s: &SlotStatus,
    name: &str,
    out: &mut Vec<SlotTransition>,
) {
    match before {
        None => {
            out.push(SlotTransition {
                slot: name.to_string(),
                transition: Transition::SLOT_UP,
            });
            if let Some(e) = &s.error {
                out.push(SlotTransition {
                    slot: name.to_string(),
                    transition: Transition::login_error(e.clone()),
                });
            }
        }
        Some(p) => record_slot_changes(p, s, name, out),
    }
}

/// The transitions a changed row records: the error, ingame, scene, welcome
/// and welcome-failure flips between the prior and the current row.
fn record_slot_changes(p: &SlotStatus, s: &SlotStatus, name: &str, out: &mut Vec<SlotTransition>) {
    if p.error != s.error {
        if let Some(e) = &s.error {
            out.push(SlotTransition {
                slot: name.to_string(),
                transition: Transition::login_error(e.clone()),
            });
        }
    }
    if !p.ingame && s.ingame {
        out.push(SlotTransition {
            slot: name.to_string(),
            transition: Transition::INGAME,
        });
    }
    if p.scene_state != s.scene_state {
        out.push(SlotTransition {
            slot: name.to_string(),
            transition: Transition::scene(s.scene_state),
        });
    }
    if p.welcome_notice != s.welcome_notice {
        if let Some(line) = &s.welcome_notice {
            out.push(SlotTransition {
                slot: name.to_string(),
                transition: Transition::welcome(line.clone()),
            });
        }
    }
    if p.welcome_failure.is_none() {
        if let Some(line) = &s.welcome_failure {
            out.push(SlotTransition {
                slot: name.to_string(),
                transition: Transition::welcome_failure(line.clone()),
            });
        }
    }
}

fn hash_optional_name(name: Option<&str>) -> u64 {
    let Some(name) = name else {
        return 0;
    };
    name.bytes().fold(0u64, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u64::from(byte))
    })
}
