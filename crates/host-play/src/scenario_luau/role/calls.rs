use super::*;

impl Role {
    /// This call site is between staging VM rows and the ordinary native dispatch.
    pub(crate) fn dispatch_calls(
        &self,
        run: &super::super::FileRun,
        snapshot: &GameSnapshot,
        source: Option<(u64, u64, u64)>,
    ) {
        if self.fenced() || !run.0.check_deadline() {
            return;
        }
        let mut state = self.state.lock();
        let Some(binding) = state.binding else {
            return;
        };
        if let Err(error) = self.drain_calls(&run.0, &mut state, snapshot, source, binding) {
            run.0.fail(format!("{} scenario call: {error}", self.name));
        }
    }

    /// Admit every call the bound VM staged for this dispatch, in order.
    pub(super) fn drain_calls(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        source: Option<(u64, u64, u64)>,
        binding: RunBinding,
    ) -> Result<(), String> {
        while let Some(call) = self.dock.take(binding).map_err(|err| format!("{err:?}"))? {
            let (sequence, entry) = (call.sequence, call.entry);
            let finishes = call.mode == ExtensionMode::Request && !call.name.starts_with("watch.");
            if let Err(error) = self.admit_call(run, state, snapshot, source, call) {
                self.dock.latch_fault(
                    binding,
                    Some(sequence),
                    entry,
                    ExtensionFaultCode::Protocol,
                    &error,
                );
                return Err(error);
            }
            if finishes {
                self.dock
                    .finish_request(binding, sequence)
                    .map_err(|err| format!("{err:?}"))?;
            }
        }
        Ok(())
    }

    /// Admit one staged call against the role's current frontier.
    pub(super) fn admit_call(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        source: Option<(u64, u64, u64)>,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let session = snapshot.gens().session;
        if state.session != Some(session) {
            return Err("command has a stale session".into());
        }
        if state.sealed {
            return Err("scenario stream already sealed".into());
        }
        state.last_call_tick = Some(u64::from(snapshot.tick()));
        let name = call.name;
        if name.starts_with("seed.") || matches!(name, "relog" | "expect.server_var") {
            return queue_fixture(state, call);
        }
        if let Some((scope @ ("expect" | "watch" | "probe"), check)) = name.split_once('.') {
            return admit_check(state, snapshot, source, call, scope, check);
        }
        self.admit_capability(run, state, snapshot, source, call)
    }

    /// Admit a capability call (step, phase, mark, signal, note, shot, seal, finish) by name.
    fn admit_capability(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        source: Option<(u64, u64, u64)>,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let tick = u64::from(snapshot.tick());
        let session = snapshot.gens().session;
        let name = call.name;
        match name {
            "step" => admit_step(run, state, tick, call),
            "phase" => admit_phase(state, call),
            "mark" => admit_mark(state, snapshot, source, call),
            "signal" => self.admit_signal(run, state, tick, session, call),
            "note" => admit_note(state, call),
            "shot" => self.admit_shot(run, state, snapshot, call),
            "seal" => self.admit_seal(run, state, tick, call),
            "finish" => admit_finish(state, tick, call),
            _ => Err(format!("unsupported scenario capability {name:?}")),
        }
    }

    /// Admit a signal, claiming this role's bit on the shared signal name.
    pub(super) fn admit_signal(
        &self,
        run: &Run,
        state: &mut State,
        tick: u64,
        session: u64,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let seq = call.sequence;
        let name = text(
            positional(call.arguments, 1, 1)?
                .pop()
                .expect("validated arity"),
        )?;
        state.record(
            json!({"sequence":seq,"tick":tick,"session":session,"signal":name,"role":self.name}),
        )?;
        let mut signals = run.signals.lock();
        if signals.len() >= super::super::MAX_SIGNALS && !signals.contains_key(&name) {
            return Err("scenario signal capacity exhausted".into());
        }
        let actors = signals.entry(name).or_default();
        let actor = 1_u16 << self.id;
        if *actors & actor != 0 {
            return Err("duplicate signal from the same role".into());
        }
        *actors |= actor;
        Ok(())
    }

    /// Admit a screenshot request, or record its omission under a headless caller.
    pub(super) fn admit_shot(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let seq = call.sequence;
        let mut args = named(call.arguments)?;
        let label = grammar::take_string(&mut args, "label")?;
        if optional_text(&mut args, "settle")?.is_some_and(|kind| kind != "frame") {
            return Err("shot.settle: expected frame".into());
        }
        let options = ShotOptions::parse(&mut args)?;
        grammar::empty(&args)?;
        if run.plan.scenario.write_images {
            self.request_shot(run, snapshot, Some(seq), label, options)?;
        } else {
            // A functional twin without a head records the omission.
            state.record(json!({"sequence":seq,"shot":label,"omitted":"functional visual profile, headless caller"}))?;
            state.omitted_shots.push(seq);
        }
        Ok(())
    }

    /// Seal the scenario: close the stream, then retire the subject's handles.
    pub(super) fn admit_seal(
        &self,
        run: &Run,
        state: &mut State,
        tick: u64,
        call: ExtensionCall,
    ) -> Result<(), String> {
        let seq = call.sequence;
        let mut args = named(call.arguments)?;
        state.logout = match args.remove("logout") {
            Some(Value::Bool(value)) => value,
            None => false,
            _ => return Err("seal.logout: expected Boolean".into()),
        };
        grammar::empty(&args)?;
        self.dock
            .seal(state.binding.ok_or("unbound seal")?)
            .map_err(|err| format!("seal: {err:?}"))?;
        state.sealed = true;
        state.active_step = None;
        let observers: Vec<u64> = state
            .checks
            .iter()
            .filter(|check| check.outcome.is_none())
            .map(|check| check.seq)
            .collect();
        state.record(
            json!({"sequence":seq,"tick":tick,"seal":{"logout":state.logout,
            "subject":run.plan.scenario.subject,"subject_observers":observers}}),
        )?;
        self.retire_subject_handles(run, state)
    }
}

/// Queue a fixture or relog behind the open operations; the owner starts it later.
fn queue_fixture(state: &mut State, call: ExtensionCall) -> Result<(), String> {
    // An open root is not an overtake: the owner starts this queued
    // fixture only after the root closes (see `owner_poll`).
    if state.queued.is_some() || state.seed.is_some() || state.relog.is_some() {
        return Err("fixture or relog cannot overtake another operation".into());
    }
    if call.name == "relog" && state.checks.iter().any(|check| check.outcome.is_none()) {
        return Err("relog cannot cross an open check".into());
    }
    state.queued = Some(call);
    Ok(())
}

/// Admit an expect, watch or probe check with its deadline and optional order.
fn admit_check(
    state: &mut State,
    snapshot: &GameSnapshot,
    source: Option<(u64, u64, u64)>,
    call: ExtensionCall,
    scope: &str,
    check: &str,
) -> Result<(), String> {
    let seq = call.sequence;
    let tick = u64::from(snapshot.tick());
    let session = snapshot.gens().session;
    let mut args = named(call.arguments)?;
    let within = take_optional_u64(&mut args, "within", 1, 12000)?.unwrap_or(20);
    let label = optional_text(&mut args, "label")?.unwrap_or_else(|| check.to_owned());
    let follows = take_optional_u64(&mut args, "follows", 1, u64::MAX)?;
    if let Some(follows) = follows {
        if !state.checks.iter().any(|earlier| earlier.seq == follows) {
            return Err("check.follows: expected the handle of an earlier check".into());
        }
    }
    let last_tick = tick.checked_add(within).ok_or("check deadline overflow")?;
    state.record(json!({"sequence":seq,"label":label,"admission":scope,"check":check,"arguments":args,"tick":tick,"last_tick":last_tick,"follows":follows,"session":session,"source":source}))?;
    let check_name = check.to_owned();
    let check = CheckKind::parse(check, args)?;
    if let CheckKind::Proof(proof) = &check {
        proof.admit(&state.journal)?;
    }
    if state.checks.len() == MAX_RECORDS {
        return Err("scenario check capacity exhausted".into());
    }
    let root = state.action.as_ref().map(|root| root.request);
    let link_future_root = scope == "watch" && root.is_none();
    state.checks.push(Check {
        seq,
        name: check_name,
        label,
        check,
        last_tick,
        within,
        follows,
        probe: scope == "probe",
        handle: scope == "watch",
        root,
        link_future_root,
        outcome: None,
    });
    Ok(())
}

/// Admit a step label and open its observed tick budget.
fn admit_step(run: &Run, state: &mut State, tick: u64, call: ExtensionCall) -> Result<(), String> {
    let seq = call.sequence;
    let mut values = positional(call.arguments, 2, 2)?.into_iter();
    let label = text(values.next().expect("validated arity"))?;
    let why = text(values.next().expect("validated arity"))?;
    if state.checks.iter().any(|check| check.outcome.is_none()) {
        return Err("next step would leave an admitted check open".into());
    }
    let last_tick = tick
        .checked_add(u64::from(run.plan.scenario.idle_ticks))
        .ok_or("step deadline overflow")?;
    state.active_step = Some((label.clone(), last_tick));
    state
        .record(json!({"sequence":seq,"tick":tick,"last_tick":last_tick,"step":label,"why":why}))?;
    Ok(())
}

/// Admit a fixture or product phase marker.
fn admit_phase(state: &mut State, call: ExtensionCall) -> Result<(), String> {
    let seq = call.sequence;
    let phase = text(
        positional(call.arguments, 1, 1)?
            .pop()
            .expect("validated arity"),
    )?;
    match phase.as_str() {
        "fixture" => state.product_phase = false,
        "product" => state.product_phase = true,
        _ => return Err("phase: expected fixture or product".into()),
    }
    state.record(json!({"sequence":seq,"phase":phase}))?;
    Ok(())
}

/// Admit a journal mark at the dispatch's source watermark.
fn admit_mark(
    state: &mut State,
    snapshot: &GameSnapshot,
    source: Option<(u64, u64, u64)>,
    call: ExtensionCall,
) -> Result<(), String> {
    let seq = call.sequence;
    let session = snapshot.gens().session;
    let label = positional(call.arguments, 0, 1)?
        .pop()
        .map(text)
        .transpose()?;
    let (client_session, source_serial, application_serial) =
        source.ok_or("dispatch source watermark unavailable")?;
    let at = state.journal.mark(seq, snapshot, session, source_serial)?;
    state.record(json!({"sequence":seq,"mark":label,"session":session,"client_session":client_session,"tick":at.tick,"source_serial":at.source_serial,"application_serial":application_serial}))?;
    Ok(())
}

/// Admit a script note: a unique key/value pair, capped by the record limit.
fn admit_note(state: &mut State, call: ExtensionCall) -> Result<(), String> {
    let mut values = positional(call.arguments, 2, 2)?.into_iter();
    let key = text(values.next().expect("validated arity"))?;
    let value = text(values.next().expect("validated arity"))?;
    if state.notes.len() == MAX_RECORDS {
        return Err("script_notes capacity exhausted".into());
    }
    if state.notes.insert(key, value).is_some() {
        return Err("duplicate script note".into());
    }
    Ok(())
}

/// Admit the finish marker: seal the stream and record the logout choice.
fn admit_finish(state: &mut State, tick: u64, call: ExtensionCall) -> Result<(), String> {
    let seq = call.sequence;
    let mut args = named(call.arguments)?;
    state.logout = match args.remove("logout") {
        Some(Value::Bool(value)) => value,
        None => false,
        _ => return Err("finish.logout: expected Boolean".into()),
    };
    grammar::empty(&args)?;
    state.sealed = true;
    state.active_step = None;
    state.record(json!({"sequence":seq,"tick":tick,"finish":{"logout":state.logout}}))?;
    Ok(())
}
