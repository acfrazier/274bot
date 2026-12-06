use super::*;

pub(super) fn root_owner(run: &Run, state: &State) -> Result<bool, String> {
    if !state.sealed {
        return Ok(false);
    }
    match run.plan.scenario.subject {
        Some(grammar::FileSubject::SealedBody) => Ok(true),
        None => Err("a sealed File body without a declared subject cannot open a root".into()),
    }
}

/// The closure record of a settled walk root, refusing a product nav-paint
/// requirement that the root's own route did not satisfy. Route ownership
/// is always required; a headed run (images written) also requires a frame
/// that a renderer published with this route drawn. A headless functional
/// run has no renderer, so its record shows zero painted frames.
pub(super) fn walk_closure(
    run: &Run,
    root: &WalkRoot,
    send: WalkSend,
    first: u64,
    snapshot: &GameSnapshot,
) -> Result<Value, String> {
    let scenario = &run.plan.scenario;
    if scenario
        .visual
        .and_then(|visual| visual.nav_paint)
        .is_some()
    {
        if root.route_owner != Some(root.request) {
            return Err("walk closed without owning the product script-walk route".into());
        }
        if scenario.write_images && root.painted_frames == 0 {
            return Err("walk closed without a frame that painted its product route".into());
        }
    }
    Ok(root.closure_record(send, first, snapshot))
}
impl Role {
    pub(crate) fn admit_walk(
        &self,
        run: &super::super::FileRun,
        snapshot: &GameSnapshot,
        target: WorldTile,
        radius: u16,
        id: u64,
    ) -> bool {
        if self.fenced() || !run.0.check_deadline() {
            return false;
        }
        let mut state = self.state.lock();
        match self.open_walk(&run.0, &mut state, snapshot, target, radius, id) {
            Ok(()) => {
                self.ready.store(false, Ordering::Release);
                true
            }
            Err(error) => {
                run.0.fail(error);
                false
            }
        }
    }

    /// Open the ground walk root once its contract admits the target.
    fn open_walk(
        &self,
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        target: WorldTile,
        radius: u16,
        id: u64,
    ) -> Result<(), String> {
        let subject = self
            .check_walk_admission(run, state, snapshot, target, radius, id)
            .map_err(|error| {
                format!(
                    "{} unsupported File walk/effect-closure contract: {error}",
                    self.name
                )
            })?;
        state
            .journal
            .record_action(snapshot.gens().session, id, false)?;
        let source = snapshot
            .tile()
            .map(|(x, z, level)| WorldTile { x, z, level });
        state.record(json!({"root":id,"disposition":"Admitted","session":snapshot.gens().session,
            "tick":snapshot.tick(),"target":target,"radius":radius,"subject":subject,"contract":"r289-ground-walk",
            "citations":super::super::plan::WALK_CITATIONS,
            "ground":[source.and_then(super::super::plan::walk_ground_citation),super::super::plan::walk_ground_citation(target)]}))?;
        state.root = Some(WalkRoot {
            request: id,
            route_pending: true,
            session: snapshot.gens().session,
            target,
            radius,
            send: None,
            subject,
            arrived_at: None,
            route_owner: None,
            painted_frames: 0,
        });
        Ok(())
    }

    /// Whether the source-backed walk contract admits this target; returns whether the owner is a subject.
    fn check_walk_admission(
        &self,
        run: &Run,
        state: &State,
        snapshot: &GameSnapshot,
        target: WorldTile,
        radius: u16,
        id: u64,
    ) -> Result<bool, String> {
        if id == 0 || state.root.is_some() || state.action.is_some() {
            return Err("conflicting open root".into());
        }
        if state.session != Some(snapshot.gens().session) {
            return Err("File walk has a stale session".into());
        }
        let subject = root_owner(run, state)?;
        run.plan
            .provenance
            .walk_contract()
            .ok_or("no source-backed walk contract for the selected engine/content heads")?
            .admits(snapshot, target, radius)?;
        Ok(subject)
    }
    /// The renderer painted `frames` frames that drew the slot's script
    /// route owned by product walk request `route`. They count only for the
    /// open walk root with that request.
    pub(crate) fn note_nav_paint(&self, route: u64, frames: u64) {
        if let Some(root) = self
            .state
            .lock()
            .root
            .as_mut()
            .filter(|root| root.request == route)
        {
            root.painted_frames = root.painted_frames.saturating_add(frames);
        }
    }
    /// Advance the open walk root from one owner poll's observation.
    pub(super) fn observe_walk(
        state: &mut State,
        snapshot: &GameSnapshot,
        walk: WalkObservation,
    ) -> Result<(), String> {
        let Some(root) = &mut state.root else {
            return Ok(());
        };
        check_walk_owner(root, snapshot, walk)?;
        if walk.route_owned {
            root.route_owner = Some(walk.request);
        }
        if !root.route_pending {
            return check_settled_walk(root, walk);
        }
        if let Some(send) = walk.send.filter(|send| send.nav_request == root.request) {
            if root.send.is_none() {
                state.journal.note_sent(root.session, root.request)?;
            }
            root.send = Some(send);
        }
        if walk.outcome != root.request {
            return Ok(());
        }
        if !check_walk_arrival(root, snapshot, walk)? {
            return Ok(());
        }
        if root.send.is_some() {
            root.route_pending = false;
        } else {
            let request = root.request;
            state.root = None;
            state.record(json!({"root":request,"disposition":"NeverSent"}))?;
        }
        Ok(())
    }
}

/// Walk observations must belong to the open root's session and owner request.
fn check_walk_owner(
    root: &WalkRoot,
    snapshot: &GameSnapshot,
    walk: WalkObservation,
) -> Result<(), String> {
    if root.session != snapshot.gens().session {
        return Err("walk changed sessions before closure".into());
    }
    if walk.request != root.request {
        return Err("normal walk owner was replaced".into());
    }
    if walk.unsupported_continuation {
        return Err("File walk crossed into an unsupported continuation".into());
    }
    if snapshot
        .local_player()
        .is_some_and(|player| player.player.actor.in_combat)
    {
        // A stun or freeze walktrigger arrives only through combat or a
        // thieving failure (plan::WALK_CITATIONS); the walk family's
        // contract excludes both.
        return Err("File walk root crossed combat".into());
    }
    Ok(())
}

/// After the owner's terminal outcome a walk root may show no new activity.
fn check_settled_walk(root: &WalkRoot, walk: WalkObservation) -> Result<(), String> {
    if walk.failed
        || walk.pending
        || walk.send.map(|send| send.commit) != root.send.map(|send| send.commit)
    {
        return Err(
            "normal walk produced new activity after its owner reached a terminal outcome".into(),
        );
    }
    Ok(())
}

/// Whether the walk's destination is reached: `Ok(true)` once it closes the root.
fn check_walk_arrival(
    root: &WalkRoot,
    snapshot: &GameSnapshot,
    walk: WalkObservation,
) -> Result<bool, String> {
    if walk.failed {
        return Err("native walk did not reach the admitted goal".into());
    }
    if walk.pending {
        return Ok(false);
    }
    if !snapshot.tile().is_some_and(|(x, z, l)| {
        l == root.target.level
            && (x - root.target.x).abs().max((z - root.target.z).abs()) <= i32::from(root.radius)
    }) {
        return Err("owner walk result does not match the admitted destination".into());
    }
    Ok(true)
}
