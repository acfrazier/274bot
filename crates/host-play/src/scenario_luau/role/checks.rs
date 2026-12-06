use super::super::actions::ActionRoot;
use super::super::contracts::{closes_direct_root, Closure};
use super::*;

/// Results of one check sweep, applied to the role once every check is visited.
#[derive(Default)]
pub(super) struct CheckSweep {
    finished: Vec<Value>,
    closed_terminal: Option<(u64, u64, Value)>,
    labelled: Vec<(String, u64, Vec<u64>)>,
    completed: Vec<u64>,
}

/// What one check's proof or signal matched on this poll.
pub(super) struct CheckMatch<'a> {
    proof: Option<&'a FileCheck>,
    signal_actor: Option<u32>,
    matched: Option<Vec<u64>>,
}

impl Role {
    /// Sweep every unresolved check once: activate, match, close roots and settle.
    pub(super) fn evaluate_checks(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        selected: &api::game_data::SelectedGameData,
    ) -> Result<(), String> {
        let mut sweep = CheckSweep {
            completed: state
                .checks
                .iter()
                .filter(|check| check.outcome.is_some())
                .map(|check| check.seq)
                .collect(),
            ..CheckSweep::default()
        };
        for index in 0..state.checks.len() {
            if state.checks[index].outcome.is_none() {
                self.sweep_check(run, state, snapshot, selected, index, &mut sweep)?;
            }
        }
        for (label, tick, serials) in sweep.labelled {
            state
                .context
                .record(label, self.id, snapshot.gens().session, tick, serials);
        }
        if let Some((request, check, evidence)) = sweep.closed_terminal {
            Self::close_terminal_root(state, request, check, evidence)?;
        }
        for result in sweep.finished {
            state.record(result)?;
        }
        let binding = state.binding.ok_or("unbound checker")?;
        if let Some(sequence) = self.dock.pending_await(binding) {
            let payload = state
                .checks
                .iter_mut()
                .find(|check| check.seq == sequence && check.outcome.is_some())
                .and_then(|check| {
                    // The awaiting VM consumes this handle with the completion.
                    check.handle = false;
                    check.outcome
                });
            if let Some(payload) = payload {
                self.complete(state, sequence, payload)?;
            }
        }
        self.retire_subject_handles(run, state)
    }

    /// Visit one check: activation, matching, root closure, then its outcome.
    pub(super) fn sweep_check(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        selected: &api::game_data::SelectedGameData,
        index: usize,
        sweep: &mut CheckSweep,
    ) -> Result<(), String> {
        let tick = u64::from(snapshot.tick());
        let check = &mut state.checks[index];
        if !activate_follow(tick, check, &sweep.completed, &mut sweep.finished)? {
            return Ok(());
        }
        let found = self.match_check(
            run,
            snapshot,
            selected,
            check,
            &state.journal,
            &state.context,
        )?;
        let mut holds = found.matched.is_some();
        if holds && !check.probe {
            holds = close_walk_root(
                run,
                &mut state.root,
                snapshot,
                check.seq,
                found.proof,
                sweep,
            )?;
        }
        if holds && !check.probe {
            holds = close_direct_root(
                &mut state.action,
                snapshot,
                check,
                found.proof,
                selected,
                sweep,
            )?;
        }
        if holds || (check.probe && tick >= check.last_tick) {
            let limitation = found
                .proof
                .and_then(FileCheck::limitation)
                .map(|limitation| json!({"sequence":check.seq,"limitation":limitation}));
            let gameplay = !check.probe
                && state.product_phase
                && found.proof.is_some_and(FileCheck::is_gameplay);
            let signal_actor = found.signal_actor;
            let matched = found.matched;
            check.outcome = Some(if check.probe {
                ExtensionPayload::Boolean(holds)
            } else {
                ExtensionPayload::Unit
            });
            sweep.completed.push(check.seq);
            if let (Some(serials), false) = (matched, check.probe) {
                sweep.labelled.push((check.label.clone(), tick, serials));
            }
            sweep.finished.extend(limitation);
            if gameplay {
                state.gameplay_checks += 1;
                self.gameplay_matched.store(true, Ordering::Release);
            }
            sweep.finished.push(json!({"sequence":check.seq,"label":check.label,"tick":tick,"session":snapshot.gens().session,"root":check.root,"matched":holds,"probe":check.probe,"signal_actor":signal_actor}));
        } else if tick >= check.last_tick {
            return Err(format!(
                "check {:?} failed at its last admitted tick {tick}",
                check.label
            ));
        }
        Ok(())
    }

    /// Match one check against the proof or signal it names.
    pub(super) fn match_check<'a>(
        &self,
        run: &Run,
        snapshot: &GameSnapshot,
        selected: &api::game_data::SelectedGameData,
        check: &'a Check,
        journal: &FileJournal,
        context: &scenario::file_journal::CheckContext,
    ) -> Result<CheckMatch<'a>, String> {
        let session = snapshot.gens().session;
        let (proof, signal_actor) = match &check.check {
            CheckKind::Proof(proof) => (Some(proof), None),
            CheckKind::Signal(name) => (
                None,
                run.signals
                    .lock()
                    .get(name)
                    .map(|actors| actors & !(1_u16 << self.id))
                    .filter(|actors| *actors != 0)
                    .map(u16::trailing_zeros),
            ),
        };
        let matched = match proof {
            Some(proof) => proof.check_matched(snapshot, selected, journal, session, context)?,
            None => signal_actor.is_some().then(Vec::new),
        };
        Ok(CheckMatch {
            proof,
            signal_actor,
            matched,
        })
    }

    /// Close the terminal root a matched check proved, recording its evidence.
    pub(super) fn close_terminal_root(
        state: &mut State,
        request: u64,
        check: u64,
        evidence: Value,
    ) -> Result<(), String> {
        let root = state.action.take().ok_or("closed root disappeared")?;
        debug_assert_eq!(root.request, request);
        state.record(json!({"root":request,"disposition":"EffectClosed","route":"AdmittedCheckMatched",
            "contract":root.contract.id,"citations":root.contract.citations,"check":check,"terminal_record":evidence}))?;
        if let super::super::contracts::FileAction::UseOnHeld { source, target } = root.action {
            let discharged = state.paired.iter().position(|owed| {
                (owed.item == source || owed.item == target)
                    && stat_meets(&root, owed.skill, owed.level)
            });
            if let Some(index) = discharged {
                let owed = state.paired.remove(index);
                state.record(json!({"paired_level_control":{"silent_root":owed.silent_root,"control_root":request,
                    "item":owed.item,"skill":owed.skill,"level":owed.level,
                    "attribution":"separate positive branch evidence; the silent root stays Unattributed"}}))?;
            }
        }
        Ok(())
    }

    /// After a declared subject's seal the body cannot await a watch
    /// (`scenario.await` would fault on a retired handle). A matched
    /// observer's handle is then finished at once, so a clean end has no
    /// disposed handle (LD2 §2.3 Done).
    pub(super) fn retire_subject_handles(
        &self,
        run: &Run,
        state: &mut State,
    ) -> Result<(), String> {
        if !state.sealed || run.plan.scenario.subject.is_none() {
            return Ok(());
        }
        let binding = state.binding.ok_or("unbound subject seal")?;
        let awaiting = self.dock.pending_await(binding);
        let mut retired = Vec::new();
        for check in state
            .checks
            .iter_mut()
            .filter(|check| check.handle && check.outcome.is_some() && awaiting != Some(check.seq))
        {
            self.dock
                .finish_request(binding, check.seq)
                .map_err(|err| format!("subject observer handle: {err:?}"))?;
            check.handle = false;
            retired.push(check.seq);
        }
        if !retired.is_empty() {
            state.record(json!({"subject_observer_handles_retired":retired}))?;
        }
        Ok(())
    }
}

/// Start a sequential check once its predecessor has an outcome. False while it waits.
fn activate_follow(
    tick: u64,
    check: &mut Check,
    completed: &[u64],
    finished: &mut Vec<Value>,
) -> Result<bool, String> {
    // A sequential observer starts, and its budget runs, only once
    // the check it follows has an outcome (declared order).
    let Some(follows) = check.follows else {
        return Ok(true);
    };
    if !completed.contains(&follows) {
        return Ok(false);
    }
    check.follows = None;
    check.last_tick = tick
        .checked_add(check.within)
        .ok_or("check deadline overflow")?;
    finished.push(json!({"sequence":check.seq,"activated":tick,"follows":follows,"last_tick":check.last_tick}));
    Ok(true)
}

/// Close the walk root a matched tile check proves. Returns whether the check still holds.
fn close_walk_root(
    run: &Run,
    root_slot: &mut Option<WalkRoot>,
    snapshot: &GameSnapshot,
    check: u64,
    proof: Option<&FileCheck>,
    sweep: &mut CheckSweep,
) -> Result<bool, String> {
    // A matching checked tile can close only this direct root's last
    // actual movement aim, after the owner exhausted the route and a
    // later PLAYER_INFO than the arrival's confirms the settled cycle.
    let Some(root) = root_slot.as_mut().filter(|root| tile_closes(root, proof)) else {
        return Ok(true);
    };
    let Some((send, first)) = root.settled_closure(snapshot) else {
        return Ok(false);
    };
    let mut record = walk_closure(run, root, send, first, snapshot)?;
    record["check"] = json!(check);
    sweep.finished.push(record);
    *root_slot = None;
    Ok(true)
}

/// Close or mark the direct action root a matched check is linked to.
/// Returns whether the check still holds.
fn close_direct_root(
    action: &mut Option<ActionRoot>,
    snapshot: &GameSnapshot,
    check: &Check,
    proof: Option<&FileCheck>,
    selected: &api::game_data::SelectedGameData,
    sweep: &mut CheckSweep,
) -> Result<bool, String> {
    // A direct non-walk root closes only from an active check linked
    // to that root, observing the family's domain and its fresh
    // post-send terminal record (LD2 §5.1 route 1). Subject roots
    // stay owned by their fresh terminal observer.
    let Some(root) = action
        .as_mut()
        .filter(|root| !root.subject && check.root == Some(root.request) && root.sent())
    else {
        return Ok(true);
    };
    match &root.contract.closure {
        Closure::Terminal(_)
            if proof.is_some_and(|proof| {
                closes_direct_root(&root.contract, &check.name, proof, selected)
            }) =>
        {
            if let Some(evidence) = root.terminal_closure(snapshot)? {
                sweep.closed_terminal = Some((root.request, check.seq, evidence));
                Ok(true)
            } else {
                Ok(false)
            }
        }
        Closure::SilentGuard { .. } | Closure::SilentReturn if check.name == "silent" => {
            root.window_held = true;
            Ok(true)
        }
        _ => Ok(true),
    }
}

/// Whether a matched tile check proves this direct walk root's final aim.
fn tile_closes(root: &WalkRoot, proof: Option<&FileCheck>) -> bool {
    let target = root.target;
    !root.subject
        && proof.is_some_and(|proof| {
            proof.checks_tile((target.x, target.z, target.level), i32::from(root.radius))
        })
}

/// Whether the subject's skill level at the send reaches the paired control's level.
fn stat_meets(root: &ActionRoot, skill: i32, level: i32) -> bool {
    root.stat_at_send(skill)
        .is_some_and(|reached| reached >= level)
}
