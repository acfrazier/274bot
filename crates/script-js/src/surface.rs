//! JavaScript cards and the run that carries their isolate and wire state.

use crate::library::prepare::CheckedLoad;
use crate::runtime::isolate::{GameplayFactory, IsolateLoad, LoadIsolate, Ready};
use crate::wire::{IsolateBuf, SnapshotFingerprint};
use api::identity::ExecutionId;
use script::interact::{InteractReq, QueuedInteract};
use script::native::recovery_hints::RecoveryHintsCell;
use script::native::seat_rows::QueuedSeatBatch;
use script::native::snapshot_source::{NativeFactsInput, SnapshotInput};
use script::native::SettingsBag;
use script::paint::ScriptPaint;
use script::surface::{
    PostedSnapshotFacts, RouteInspectIdentities, ScriptRuntimeContext, ScriptStopReceipt,
    SnapshotWakeFlags, StopCompletion, SurfaceCard, SurfaceError, SurfaceExchange, SurfaceFactory,
    SurfaceFamily, SurfaceKind, SurfaceLifecycle, SurfaceObservation, SurfaceReady, SurfaceRun,
    SurfaceStart, TickOutcome,
};
use std::any::Any;
use std::sync::{mpsc::Sender, Arc};
use std::time::Instant;

/// Frozen JavaScript inputs retained by the slot across run restarts: the
/// execution source and its checked identity from preparation. Recreation
/// reuses this identity and never reads it from execution JavaScript.
#[derive(Debug)]
pub struct JsStartCard {
    pub card_name: Arc<str>,
    pub source: Arc<str>,
    pub checked: CheckedLoad,
    pub siblings: Arc<[(String, String)]>,
}

impl SurfaceCard for JsStartCard {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Js
    }

    fn family(&self) -> Option<SurfaceFamily> {
        Some(SurfaceFamily::JsV1)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Profile-attributed wrapper around a shared [`JsStartCard`] so multiple
/// accounts running the same card register their own profiling identity
/// without duplicating script source or sibling bytes.
#[cfg(feature = "memory-profile")]
#[derive(Debug)]
pub struct ProfiledJsStartCard {
    pub card: Arc<JsStartCard>,
    pub profile_account: Arc<str>,
}

#[cfg(feature = "memory-profile")]
impl SurfaceCard for ProfiledJsStartCard {
    fn kind(&self) -> SurfaceKind {
        self.card.kind()
    }

    fn family(&self) -> Option<SurfaceFamily> {
        self.card.family()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Creates gameplay isolates for JavaScript cards.
#[derive(Default)]
pub struct JsSurfaceFactory;

impl JsSurfaceFactory {
    fn spawn_inner(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
        recovery_hints: Arc<RecoveryHintsCell>,
        local_state: Option<Arc<script::local_state::SlotState>>,
        world_members: api::selected::Truth,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        #[cfg(feature = "memory-profile")]
        let (card, profile_account) =
            if let Some(profiled) = start.card.as_any().downcast_ref::<ProfiledJsStartCard>() {
                (
                    profiled.card.as_ref(),
                    Some(Arc::clone(&profiled.profile_account)),
                )
            } else {
                let card = js_start_card(start)?;
                let profile_account = local_state
                    .as_ref()
                    .map(|state| Arc::from(state.account().account()));
                (card, profile_account)
            };
        #[cfg(not(feature = "memory-profile"))]
        let card = js_start_card(start)?;
        let isolate = GameplayFactory::spawn_with_content_and_state(
            IsolateLoad {
                js: card.source.to_string(),
                card_name: card.card_name.clone(),
                checked: card.checked,
                siblings: card.siblings.iter().cloned().collect(),
                game_data: start.game_data.clone(),
                named_banks: Arc::clone(&start.named_banks),
                wilderness_rules: Arc::clone(&start.wilderness_rules),
                execution: Some(execution),
                local_state,
            },
            #[cfg(feature = "memory-profile")]
            profile_account,
        )
        .map_err(|error| SurfaceError::Spawn(error.to_string()))?;
        post_spawn_facts(&isolate, start, recovery_hints, world_members);
        Ok(Box::new(JsSurfaceRun {
            isolate,
            ipc: IsolateBuf::new(),
            last_snapshot: None,
        }))
    }
}

/// The first rows of an inventory or bank page, as the memory report reads them.
#[cfg(feature = "memory-profile")]
fn inventory_rows(rows: &[crate::wire::ItemRowFp]) -> Vec<serde_json::Value> {
    rows.iter()
        .take(32)
        .map(|row| serde_json::json!({"name":row.name,"count":row.count,"ops":row.ops}))
        .collect()
}

/// The start card of a plain JavaScript surface.
fn js_start_card(start: &SurfaceStart) -> Result<&JsStartCard, SurfaceError> {
    start
        .card
        .as_any()
        .downcast_ref::<JsStartCard>()
        .ok_or(SurfaceError::ForeignCard(SurfaceKind::Js))
}

/// Posts the start facts an isolate needs before its first snapshot.
fn post_spawn_facts(
    isolate: &LoadIsolate,
    start: &SurfaceStart,
    recovery_hints: Arc<RecoveryHintsCell>,
    world_members: api::selected::Truth,
) {
    isolate.post_loadouts(&start.loadouts);
    isolate.post_recovery_hints(recovery_hints);
    isolate.post_world_members(world_members);
    if let Some(bag) = start.settings_bag.as_deref() {
        isolate.post_settings_bag(bag);
    }
}

impl SurfaceFactory for JsSurfaceFactory {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Js
    }

    fn spawn(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
        recovery_hints: Arc<RecoveryHintsCell>,
        world_members: api::selected::Truth,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        self.spawn_inner(start, execution, recovery_hints, None, world_members)
    }

    fn spawn_with_state(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
        recovery_hints: Arc<RecoveryHintsCell>,
        local_state: Option<Arc<script::local_state::SlotState>>,
        world_members: api::selected::Truth,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        self.spawn_inner(start, execution, recovery_hints, local_state, world_members)
    }
}

/// One JavaScript run. Its builder and fingerprint never survive retirement.
pub struct JsSurfaceRun {
    isolate: LoadIsolate,
    ipc: IsolateBuf,
    last_snapshot: Option<SnapshotFingerprint>,
}

impl JsSurfaceRun {
    /// Give a completion-path test a wider teardown-hook deadline.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn set_onstop_timeout_for_test(&mut self, timeout: std::time::Duration) {
        self.isolate.set_onstop_timeout_for_test(timeout);
    }

    fn post_encoded_snapshot(
        &mut self,
        bytes: Vec<u8>,
        fingerprint: SnapshotFingerprint,
        evidence_changed: bool,
    ) -> bool {
        self.last_snapshot = Some(fingerprint);
        self.isolate
            .record_snapshot_evidence_change(evidence_changed);
        let accepted = self.isolate.post_snapshot(bytes);
        if !accepted {
            self.last_snapshot = None;
        }
        accepted
    }
}

/// Run `f` against the real isolate of a slot's JavaScript surface run. Seat
/// page tests use it to block the isolate thread, fill its queue and count
/// the dispatches that executed.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn with_isolate_for_test<R>(
    slot: &mut script::SlotScript,
    f: impl FnOnce(&LoadIsolate) -> R,
) -> R {
    slot.with_surface_run_for_test(|run| {
        let run = run
            .as_any_mut()
            .downcast_mut::<JsSurfaceRun>()
            .expect("JavaScript surface run");
        f(&run.isolate)
    })
    .expect("active surface run")
}

mod exchange;
mod observation;

impl SurfaceLifecycle for JsSurfaceRun {
    fn poll_ready(&self) -> SurfaceReady {
        match self.isolate.poll_ready() {
            Ready::Pending => SurfaceReady::Pending,
            Ready::Ready => SurfaceReady::Ready,
            Ready::Failed(message) => SurfaceReady::Failed(message),
        }
    }

    fn generation(&self) -> u64 {
        self.isolate.generation()
    }
    fn bind_runtime_context(&mut self, context: Arc<ScriptRuntimeContext>) {
        self.isolate.bind_runtime_context(context);
    }

    fn execution_active(&self) -> bool {
        self.isolate.execution_active()
    }

    fn execution_sequence(&self) -> (u64, bool) {
        self.isolate.execution_sequence()
    }

    fn align_execution(&self, execution: ExecutionId) {
        self.isolate.align_execution(execution);
    }

    fn reset_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.last_snapshot = None;
        self.isolate.reset_session_work(execution)
    }

    fn reconnect_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.last_snapshot = None;
        self.isolate.reconnect_session_work(execution)
    }

    fn pause(&self) {
        self.isolate.pause();
    }

    fn pause_after_manual_move(&self) {
        self.isolate.pause_after_manual_move();
    }

    fn resume(&self) {
        self.isolate.resume();
    }
    fn begin_client_frame(&mut self) -> Option<Arc<dyn script::surface::ClientFrameDispatch>> {
        self.isolate.begin_client_frame()
    }
    fn loc_projection_wanted(&self) -> bool {
        self.isolate.loc_projection_wanted()
    }

    fn stop(self: Box<Self>, done: Sender<StopCompletion>) {
        let Self {
            isolate,
            ipc,
            last_snapshot,
        } = *self;
        drop(ipc);
        drop(last_snapshot);
        isolate.join_detached(done);
    }

    fn stopped(&self) -> bool {
        self.isolate.stopped()
    }

    fn script_stop_receipt(&self) -> Option<ScriptStopReceipt> {
        self.isolate.script_stop_receipt()
    }

    fn take_script_cut(&self) -> bool {
        self.isolate.take_script_cut()
    }
}
