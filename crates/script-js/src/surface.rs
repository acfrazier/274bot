//! JavaScript cards and the run that carries their isolate and wire state.

use crate::library::prepare::CheckedLoad;
use crate::library::shape::ApiFamily;
use crate::runtime::isolate::{GameplayFactory, LoadIsolate, Ready};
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
    StopCompletion, SurfaceCard, SurfaceError, SurfaceFactory, SurfaceFamily, SurfaceKind,
    SurfaceReady, SurfaceRun, SurfaceStart, TickOutcome,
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
        Some(match self.checked.family() {
            ApiFamily::V1 => SurfaceFamily::JsV1,
            ApiFamily::V2 => SurfaceFamily::JsV2,
        })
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
                let card = start
                    .card
                    .as_any()
                    .downcast_ref::<JsStartCard>()
                    .ok_or(SurfaceError::ForeignCard(SurfaceKind::Js))?;
                let profile_account = local_state
                    .as_ref()
                    .map(|state| Arc::from(state.account().account()));
                (card, profile_account)
            };
        #[cfg(not(feature = "memory-profile"))]
        let card = start
            .card
            .as_any()
            .downcast_ref::<JsStartCard>()
            .ok_or(SurfaceError::ForeignCard(SurfaceKind::Js))?;
        let isolate = GameplayFactory::spawn_with_content_and_state(
            card.source.to_string(),
            card.card_name.clone(),
            card.checked,
            card.siblings.iter().cloned().collect(),
            start.game_data.clone(),
            Arc::clone(&start.named_banks),
            Arc::clone(&start.wilderness_rules),
            Some(execution),
            local_state,
            #[cfg(feature = "memory-profile")]
            profile_account,
        )
        .map_err(|error| SurfaceError::Spawn(error.to_string()))?;
        isolate.post_loadouts(&start.loadouts);
        isolate.post_recovery_hints(recovery_hints);
        isolate.post_world_members(world_members);
        if let Some(bag) = start.settings_bag.as_deref() {
            isolate.post_settings_bag(bag);
        }
        Ok(Box::new(JsSurfaceRun {
            isolate,
            ipc: IsolateBuf::new(),
            last_snapshot: None,
        }))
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

/// Post through the real JS wire owner and inspect the emitted gather pages.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn post_snapshot_delta_pages_for_test(
    slot: &mut script::SlotScript,
    input: &SnapshotInput<'_>,
    native: NativeFactsInput<'_>,
    force_banks: bool,
) -> (bool, bool) {
    assert!(
        slot.post_snapshot_delta(input, native, force_banks),
        "reconnect keyframe is accepted by the real isolate"
    );
    slot.with_surface_run_for_test(|run| {
        let run = run
            .as_any_mut()
            .downcast_mut::<JsSurfaceRun>()
            .expect("JavaScript surface run");
        let encoded = crate::wire::Snapshot::from_bytes(run.ipc.finished_snapshot_bytes_for_test())
            .expect("the accepted snapshot remains in its builder");
        (
            encoded
                .api_gather()
                .is_some_and(|page| page.request_id() != 0),
            encoded.api_gather_outcome().is_some(),
        )
    })
    .expect("active surface run")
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

impl SurfaceRun for JsSurfaceRun {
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

    fn post_snapshot_delta(
        &mut self,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        force_banks: bool,
    ) -> bool {
        let (bytes, fingerprint, evidence_changed) =
            self.ipc.encode_snapshot_delta_with_native_and_evidence(
                self.last_snapshot.as_ref(),
                input,
                &native,
                force_banks,
            );
        self.post_encoded_snapshot(bytes, fingerprint, evidence_changed)
    }

    fn post_snapshot_wake(
        &mut self,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        force_banks: bool,
        preserve_inv: bool,
    ) -> bool {
        let (bytes, fingerprint, evidence_changed) =
            self.ipc.encode_snapshot_wake_with_native_and_evidence(
                self.last_snapshot.as_mut(),
                input,
                &native,
                force_banks,
                preserve_inv,
            );
        self.post_encoded_snapshot(bytes, fingerprint, evidence_changed)
    }

    fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.last_snapshot.as_ref().map(|fingerprint| {
            let route = &fingerprint.route_inspect;
            PostedSnapshotFacts {
                withdraw_x_result_seq: fingerprint.withdraw_x_result_seq,
                bank_op_result_seq: fingerprint.bank_op_result_seq,
                walk_outcome_seq: fingerprint.walk_outcome_seq,
                bank_selection: fingerprint.bank_selection,
                route_inspect: RouteInspectIdentities {
                    latest: (
                        route.latest.seq,
                        route.latest.generation,
                        route.latest.request_id,
                    ),
                    prev: (route.prev.seq, route.prev.generation, route.prev.request_id),
                    replaced_id: route.replaced_id,
                    replaced_prev_id: route.replaced_prev_id,
                    refused: [route.refused_id, route.refused_id_2, route.refused_id_3],
                },
            }
        })
    }

    fn post_channel_events(&self, events: &[InteractReq]) -> bool {
        self.isolate
            .post_channel_events(crate::wire::encode_interact_batch(events))
    }

    fn post_settings_bag(&self, bag: &SettingsBag) {
        self.isolate.post_settings_bag(bag);
    }

    fn post_loadouts(&self, loadouts: &[api::loadout::Loadout]) {
        self.isolate.post_loadouts(loadouts);
    }

    fn on_game_tick_at(&self, snap_tick: u64, input_identity: u64) {
        self.isolate.on_game_tick_at(snap_tick, input_identity);
    }

    fn on_snapshot_change_at(&self, snap_tick: u64, input_identity: u64) {
        self.isolate.on_snapshot_change_at(
            snap_tick,
            input_identity,
            self.isolate.snapshot_evidence_sequence(),
        );
    }

    fn on_seat_page_at(&self, snap_tick: u64, input_identity: u64, release_floor: u64) -> bool {
        self.isolate
            .on_seat_page_at(snap_tick, input_identity, release_floor)
    }

    fn drain_interacts_stamped(&self) -> Vec<QueuedInteract> {
        self.isolate.drain_interacts_stamped()
    }

    fn restore_interacts_stamped(&self, drained: Vec<QueuedInteract>) {
        self.isolate.restore_interacts_stamped(drained);
    }

    fn drain_seat_batches(&self) -> Vec<QueuedSeatBatch> {
        self.isolate.drain_seat_batches()
    }

    fn restore_seat_batches(&self, drained: Vec<QueuedSeatBatch>) {
        self.isolate.restore_seat_batches(drained);
    }

    fn drain_lifecycle(&self) -> Vec<InteractReq> {
        self.isolate.drain_lifecycle()
    }

    fn drain_tick_outcomes(&self) -> Vec<TickOutcome> {
        self.isolate.drain_tick_outcomes()
    }

    fn discard_mouse_interacts(&self) {
        self.isolate.discard_mouse_interacts();
    }

    fn rearm_host_discarded_walk(&self, token: u64) {
        self.isolate.rearm_host_discarded_walk(token);
    }

    fn request_recovery_anchor(&self) {
        self.isolate.request_recovery_anchor();
    }

    fn live_walking_operation(&self) -> bool {
        self.isolate.live_walking_operation()
    }

    fn note_manual_walk_takeover(&self, user_move_intent_seq: u64) {
        self.isolate.note_manual_walk_takeover(user_move_intent_seq);
    }

    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        self.isolate.paint()
    }

    fn paint_click(&self, id: &str) {
        self.isolate.paint_click(id);
    }

    fn paint_select(&self, key: &str, name: &str) {
        self.isolate.paint_select(key, name);
    }

    fn journal_paint_hidden(&self, now: Instant) -> bool {
        self.isolate.compat_journal_paint_hidden(now)
    }

    fn journal_wait(&self, now: Instant) -> Option<script::surface::JournalWait> {
        self.isolate.compat_journal_wait(now)
    }

    fn expired_hold_owners(&self, now: Instant) -> [Option<api::identity::RequestId>; 2] {
        self.isolate.compat_journal_expired_owners(now)
    }

    fn probe(&self, expr: &str) -> Result<serde_json::Value, SurfaceError> {
        self.isolate.probe(expr).map_err(SurfaceError::Probe)
    }

    fn drain_logs(&self) -> Vec<String> {
        self.isolate.drain_logs()
    }

    fn ignored_randoms(&self) -> Vec<String> {
        self.isolate.ignored_randoms()
    }

    fn ignores_random(&self, name: &str) -> bool {
        self.isolate.ignores_random(name)
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        #[cfg(feature = "memory-profile")]
        {
            Some(self.isolate.memory_metrics())
        }
        #[cfg(not(feature = "memory-profile"))]
        {
            None
        }
    }

    fn memory_progress(&self) -> serde_json::Value {
        #[cfg(feature = "memory-profile")]
        {
            let mut value = self.isolate.memory_progress();
            if let Some(fingerprint) = &self.last_snapshot {
                let rows = |rows: &[crate::wire::ItemRowFp]| {
                    rows.iter()
                        .take(32)
                        .map(|row| serde_json::json!({"name":row.name,"count":row.count,"ops":row.ops}))
                        .collect::<Vec<_>>()
                };
                value["inventory"] = serde_json::json!(rows(&fingerprint.inv));
                value["bank"] = serde_json::json!(rows(&fingerprint.bank));
                value["bank_open"] = serde_json::json!(fingerprint.bank_open);
                value["bank_loaded"] = serde_json::json!(fingerprint.bank_loaded);
            }
            value
        }
        #[cfg(not(feature = "memory-profile"))]
        {
            serde_json::json!({})
        }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        self.isolate.seat_batch_backlog()
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        self.isolate.held_fold_len()
    }
}
