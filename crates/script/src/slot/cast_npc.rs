use super::*;
use crate::combat::{CastNpc, CastNpcRequest};
use crate::native::request::NativeKind;
use crate::native::{ActionError, ActionHandle, NativeActions};
use api::selected::{ClientRevision, RunKey};
use std::task::Poll;

use crate::native::ActionContext;

struct CastNpcRun {
    id: RequestId,
    run: RunKey,
    selected: Arc<api::game_data::SelectedGameData>,
    revision: ClientRevision,
    request: CastNpcRequest,
    handle: Option<ActionHandle<CastNpc>>,
    needs_resume: bool,
}

#[derive(Default)]
pub(super) struct CastNpcSeat {
    // Keep this family's large live state out of every otherwise idle API seat.
    active: Option<Box<CastNpcRun>>,
    values: Vec<(RequestId, Vec<u8>)>,
}

/// Whether `results` carries a Done terminal for request `id`.
fn is_done_result(results: &[crate::native::seat::SeatResult], id: RequestId) -> bool {
    results.iter().any(|result| {
        result.id == id && matches!(result.outcome, crate::native::seat::SeatTerminal::Done)
    })
}

/// What one frame of a CastNpc drive decided.
enum CastStep {
    /// Keep the run and try the next phase.
    Poll,
    /// Keep the run and wait for a later frame.
    Hold,
    /// The run ended with this value.
    Done(bool),
}

/// Resume a kept handle, then poll it on the next frame.
fn resume_cast_npc(
    run: &mut CastNpcRun,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> CastStep {
    if !run.needs_resume {
        return CastStep::Poll;
    }
    let Some(handle) = run.handle.as_mut() else {
        run.needs_resume = false;
        return CastStep::Poll;
    };
    match actions.resume_kept(NativeKind::CastNpc, handle, cx) {
        Ok(()) => {
            run.needs_resume = false;
            CastStep::Poll
        }
        Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => CastStep::Hold,
        Err(_) => CastStep::Done(false),
    }
}

/// Begin the machine when no handle is held.
fn begin_cast_npc(
    run: &mut CastNpcRun,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> CastStep {
    if run.handle.is_some() {
        return CastStep::Poll;
    }
    match actions.begin::<CastNpc>((run.request, Arc::clone(&run.selected)), cx) {
        Ok(handle) => {
            run.handle = Some(handle);
            CastStep::Poll
        }
        Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => CastStep::Hold,
        Err(_) => CastStep::Done(false),
    }
}

/// Poll the held machine once.
fn poll_cast_npc(
    run: &mut CastNpcRun,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> CastStep {
    let Some(handle) = run.handle.as_ref() else {
        return CastStep::Poll;
    };
    match actions.poll(handle, cx) {
        Poll::Pending => CastStep::Poll,
        Poll::Ready(Ok(value)) => CastStep::Done(value),
        Poll::Ready(Err(_)) => CastStep::Done(false),
    }
}

/// Drive the CastNpc machine one frame; `Some(value)` is its completion.
fn drive_cast_npc(
    run: &mut CastNpcRun,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> Option<bool> {
    let mut step = resume_cast_npc(run, actions, cx);
    if matches!(step, CastStep::Poll) {
        step = begin_cast_npc(run, actions, cx);
    }
    if matches!(step, CastStep::Poll) {
        step = poll_cast_npc(run, actions, cx);
    }
    match step {
        CastStep::Done(value) => Some(value),
        CastStep::Poll | CastStep::Hold => None,
    }
}

/// The selected content, revision and next control generation a CastNpc start needs.
fn cast_npc_start_inputs(
    start: Option<&SurfaceStart>,
    control_generation: u64,
    runtime_generation: u64,
) -> Option<(Arc<api::game_data::SelectedGameData>, ClientRevision, u64)> {
    let selected = start?.game_data.clone()?;
    let revision = compiled::selected_revision(&selected).ok()?;
    let generation = control_generation.max(runtime_generation).checked_add(1)?;
    Some((selected, revision, generation))
}

impl CastNpcSeat {
    pub(super) fn token(&self) -> Option<u64> {
        self.active.as_ref().map(|run| run.id.get())
    }

    pub(super) fn selected(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.active.as_ref().map(|run| Arc::clone(&run.selected))
    }

    fn has_request(&self, id: RequestId) -> bool {
        self.active.as_ref().is_some_and(|run| run.id == id)
            || self.values.iter().any(|(value, _)| *value == id)
    }

    fn start(&mut self, run: CastNpcRun) {
        self.active = Some(Box::new(run));
    }

    pub(super) fn cancel(&mut self, token: u64) {
        if self.token() == Some(token) {
            self.active = None;
        }
    }

    pub(super) fn reset(&mut self) {
        self.active = None;
        self.values.clear();
    }

    pub(super) fn rekey(&mut self, session: u64) {
        let Some(run) = self.active.as_mut() else {
            return;
        };
        if run.run.session != session {
            run.run.session = session;
            run.needs_resume = run.handle.is_some();
        }
    }

    pub(super) fn retain_results(&mut self, results: &[crate::native::seat::SeatResult]) {
        self.values.retain(|(id, _)| is_done_result(results, *id));
    }

    pub(super) fn result_values<'a>(
        &'a self,
        results: &[crate::native::seat::SeatResult],
        output: &mut [crate::native::seat_rows::SeatResultValue<'a>],
    ) -> usize {
        let mut written = 0;
        for (id, value) in &self.values {
            if !is_done_result(results, *id) {
                continue;
            }
            let Some(out) = output.get_mut(written) else {
                break;
            };
            *out = crate::native::seat_rows::SeatResultValue { id: *id, value };
            written += 1;
        }
        written
    }
}

pub(super) fn complete_api_cast_npc(
    authority: &mut GameplaySeat<SeatEffect>,
    seat: &mut ApiSeat,
    pending_logs: &mut Vec<String>,
    id: RequestId,
    value: bool,
) {
    match crate::channel::encode(&serde_json::Value::Bool(value)) {
        Ok(bytes) => match authority.complete(id, false) {
            Ok(()) => seat.cast_npc.values.push((id, bytes)),
            Err(error) => pending_logs.push(format!("castOnNpc terminal refused: {error:?}")),
        },
        Err(error) => {
            pending_logs.push(format!("castOnNpc terminal encoding failed: {error}"));
            let _ = authority.complete(id, true);
        }
    }
}
impl SlotScript {
    pub(in crate::slot) fn start_api_cast_npc(&mut self, id: RequestId, request: CastNpcRequest) {
        if !self.surface_active() {
            return;
        }
        let Some((selected, revision, generation)) = cast_npc_start_inputs(
            self.surface_start.as_ref(),
            self.control_generation,
            self.runtime_generation,
        ) else {
            self.finish_api_cast_npc(id, false);
            return;
        };
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self
                .seat
                .as_ref()
                .map_or(self.work_epoch, |seat| seat.run().session),
        };
        let busy = {
            let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
            seat.reap();
            if seat.cast_npc.has_request(id) {
                return;
            }
            seat.busy()
        };
        if busy {
            self.finish_api_cast_npc(id, false);
            return;
        }
        self.control_generation = generation;
        self.api
            .as_mut()
            .expect("API seat was created above")
            .cast_npc
            .start(CastNpcRun {
                id,
                run,
                selected,
                revision,
                request,
                handle: None,
                needs_resume: false,
            });
    }

    fn finish_api_cast_npc(&mut self, id: RequestId, value: bool) {
        let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
        complete_api_cast_npc(
            self.seat
                .as_deref_mut()
                .expect("CastNpc request is admitted"),
            seat,
            &mut self.pending_logs,
            id,
            value,
        );
    }

    pub(super) fn tick_api_cast_npc(&mut self, seat: &mut ApiSeat, ctx: &mut ScriptCtx<'_>) {
        let Some(mut run) = seat.cast_npc.active.take() else {
            return;
        };
        if ctx.compiled.hold {
            seat.cast_npc.active = Some(run);
            return;
        }
        let id = run.id;
        let result = self.drive_cast_npc_frame(&mut run, ctx);
        if let Some(value) = result {
            let Some(authority) = self.seat.as_deref_mut() else {
                seat.cast_npc.active = Some(run);
                return;
            };
            complete_api_cast_npc(authority, seat, &mut self.pending_logs, id, value);
        } else {
            seat.cast_npc.active = Some(run);
        }
    }

    /// Lock the retained memory and drive the active CastNpc run one frame.
    fn drive_cast_npc_frame(
        &mut self,
        run: &mut CastNpcRun,
        ctx: &mut ScriptCtx<'_>,
    ) -> Option<bool> {
        let retained = self
            .retained
            .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default())));
        let mut retained = retained
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut cx = compiled::frame_context(
            ctx,
            run.run,
            run.revision,
            &mut retained,
            &mut self.native_runtime,
        );
        let mut actions = NativeActions { _private: () };
        drive_cast_npc(run, &mut actions, &mut cx)
    }
}
