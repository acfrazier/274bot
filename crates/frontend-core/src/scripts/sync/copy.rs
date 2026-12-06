use std::collections::VecDeque;
use std::sync::Arc;

use serde_json::{Map, Value};

use super::report::SyncReport;
use super::scope::SyncScope;
#[cfg(any(feature = "js", feature = "luau"))]
use super::LiveSettings;
use super::{CompiledCardId, Scripts, COPY_CANCELLED, GONE, OTHER_CARD, RENAMED};
use crate::operations::{ActionKind, OperationId, Outcome};
#[cfg(any(feature = "js", feature = "luau"))]
use crate::session::ArmMirror;
use crate::session::{NativeCopyCancellation, OperatorSession};

type CopySkips = Vec<(String, String)>;
type CopyPendingWrites = Vec<(OperationId, String)>;

impl Scripts {
    /// target left in the frozen scope (marked Apply), gets the snapshot
    /// bag. Unassigned targets are assigned the card in the same write as
    /// the accepted parameters; a rejected copy leaves the old assignment.
    /// A target whose run of the card is live at this moment receives the
    /// merged bag once its write is durable, fenced to that run. Native copies
    /// also hold new Starts through preparation and persistence; JS copies
    /// release after their bag has been staged. A native copy keeps a
    /// bounded number of saves in flight and queues the other targets,
    /// written as earlier saves finish ([`Self::poll`]); the start hold
    /// lasts until the last of them is accepted. Returns the sync operation.
    pub(crate) fn apply_settings_sync<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
    ) -> Result<OperationId, String> {
        let scope = self
            .sync
            .prepared
            .take()
            .ok_or_else(|| "Apply to all: nothing prepared".to_string())?;
        let start_hold = self.sync.start_hold.take();
        let op = core.open_operation(ActionKind::SyncSettings);
        let native = matches!(scope.selection, script::ScriptSel::Compiled(_));
        let copy_cancellation = native.then(|| NativeCopyCancellation::new(op));
        let assignment = match self.assignment_for(&scope.selection, None) {
            Ok(Some(assignment)) => Ok(assignment),
            Ok(None) => Err("catalog preparation pending".into()),
            Err(error) => Err(error),
        };
        let mut remaining: VecDeque<String> = scope.targets.clone().into();
        let mut skipped = scope.skipped.clone();
        let steps = self.copy_targets(
            core,
            &scope,
            &assignment,
            start_hold.as_ref(),
            copy_cancellation.as_ref(),
            &mut remaining,
        );
        let (failed, pending) = settle_copy_steps(core, op, steps, &mut skipped, &remaining);
        let queued = build_copy_queue(&scope, assignment, start_hold, remaining);
        let mut report = build_sync_report(
            &scope,
            op,
            (skipped, failed, pending),
            queued,
            copy_cancellation,
            self.planned_run,
        );
        report.refresh();
        self.sync.announce = false;
        if !report.quiet {
            self.show(report.text.clone());
        }
        self.sync.push(report);
        Ok(op)
    }

    fn copy_targets<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        scope: &SyncScope,
        assignment: &Result<vault::ScriptAssignment, String>,
        start_hold: Option<&Arc<String>>,
        copy_cancellation: Option<&NativeCopyCancellation>,
        remaining: &mut VecDeque<String>,
    ) -> Vec<CopyStep> {
        let native = matches!(scope.selection, script::ScriptSel::Compiled(_));
        let copy = CopyTarget {
            card: &scope.card,
            card_name: &scope.card_name,
            selection: &scope.selection,
            overrides: &scope.overrides,
            excluded: &scope.excluded,
            field: scope.field.as_deref(),
            frozen: scope.frozen.as_deref(),
            assignment,
            start_hold,
            cancellation: copy_cancellation,
            follow_rename: true,
        };
        let mut steps = Vec::new();
        while !native || core.native_copy_room() > 0 {
            let Some(target) = remaining.pop_front() else {
                break;
            };
            steps.push(self.copy_target(core, &copy, target));
        }
        steps
    }

    /// Write the queued targets of every copy as room frees; a cancelled
    /// copy writes nothing more and reports its queued targets skipped.
    pub(in crate::scripts) fn pump_copy_queues<Io>(&mut self, core: &mut OperatorSession<Io>) {
        let reports = self.sync.earlier.len() + usize::from(self.sync.last.is_some());
        let last_was_open = self
            .sync
            .last
            .as_ref()
            .is_some_and(|last| !last.is_settled());
        for slot in 0..reports {
            self.pump_slot(core, slot);
        }
        self.sync.finish_settled_reports(last_was_open);
    }

    fn pump_slot<Io>(&mut self, core: &mut OperatorSession<Io>, slot: usize) {
        let Some(report) = self.sync.report_mut(slot) else {
            return;
        };
        let cancelled = report
            .copy_cancellation
            .as_ref()
            .is_some_and(|c| c.is_cancelled());
        let Some(mut queue) = report.queued.take() else {
            return;
        };
        if !cancelled && (queue.remaining.is_empty() || core.native_copy_room() == 0) {
            report.queued = Some(queue);
            return;
        }
        let op = report.op;
        let card = report.card.clone();
        let card_name = report.card_name.clone();
        let selection = report.selection.clone();
        let cancellation = report.copy_cancellation.clone();
        let steps = self.pump_queued_steps(
            core,
            &card,
            &card_name,
            &selection,
            &cancellation,
            &mut queue,
        );
        if steps.is_empty() {
            if let Some(report) = self.sync.report_mut(slot) {
                report.queued = Some(queue);
            }
            return;
        }
        for step in &steps {
            match step {
                CopyStep::Skipped(member, reason) => {
                    core.set_outcome(op, member, Outcome::skipped(reason.clone()));
                }
                CopyStep::Failed(member, error) => {
                    core.set_outcome(op, member, Outcome::failed(error.clone()));
                }
                CopyStep::Pending(..) => {}
            }
        }
        let Some(report) = self.sync.report_mut(slot) else {
            return;
        };
        for step in steps {
            match step {
                CopyStep::Skipped(member, reason) => report.skipped.push((member, reason)),
                CopyStep::Failed(member, error) => report.failed.push((member, error)),
                CopyStep::Pending(write, member) => report.pending.push((write, member)),
            }
        }
        if !queue.remaining.is_empty() {
            report.queued = Some(queue);
        }
        report.refresh();
    }

    fn pump_queued_steps<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        card: &str,
        card_name: &str,
        selection: &script::ScriptSel,
        cancellation: &Option<NativeCopyCancellation>,
        queue: &mut CopyQueue,
    ) -> Vec<CopyStep> {
        let mut steps = Vec::new();
        if cancellation.as_ref().is_some_and(|c| c.is_cancelled()) {
            steps.extend(
                queue
                    .remaining
                    .drain(..)
                    .map(|member| CopyStep::Skipped(member, COPY_CANCELLED.to_string())),
            );
            return steps;
        }
        let copy = CopyTarget {
            card,
            card_name,
            selection,
            overrides: &queue.overrides,
            excluded: &queue.excluded,
            field: queue.field.as_deref(),
            frozen: queue.frozen.as_deref(),
            assignment: &queue.assignment,
            start_hold: queue.start_hold.as_ref(),
            cancellation: cancellation.as_ref(),
            follow_rename: false,
        };
        while core.native_copy_room() > 0 {
            let Some(target) = queue.remaining.pop_front() else {
                break;
            };
            steps.push(self.copy_target(core, &copy, target));
        }
        steps
    }

    /// Write one target of a copy: its skip, its failure, or its pending
    /// write.
    fn copy_target<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        copy: &CopyTarget<'_>,
        prepared_name: String,
    ) -> CopyStep {
        let (target, row) = match resolve_copy_row(core, copy, &prepared_name) {
            Ok(resolved) => resolved,
            Err(step) => return step,
        };
        let target_identity = crate::selection::ProfileIdentity::uid(row.uid);
        let unassigned = row.settings.script_assignment.is_none();
        let same_card = row
            .settings
            .script_assignment
            .as_ref()
            .is_some_and(|asg| asg.key() == copy.card);
        if !same_card && !unassigned {
            return CopyStep::Skipped(target, OTHER_CARD.to_string());
        }
        let assign = match assign_for(copy, &target, unassigned) {
            Ok(assign) => assign,
            Err(step) => return step,
        };
        let result = match copy.selection {
            script::ScriptSel::Compiled(id) => {
                self.write_compiled(core, copy, (&target, &prepared_name), *id, assign)
            }
            #[cfg(any(feature = "js", feature = "luau"))]
            script::ScriptSel::Loaded(source, lookup) => {
                self.write_loaded(core, copy, row, assign, *source, lookup)
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            script::ScriptSel::Loaded(..) => Err(script::surface::SurfaceError::NoFactory(
                script::surface::SurfaceKind::Js,
            )
            .to_string()),
        };
        self.settle_copy_result(core, copy, &target, target_identity, &prepared_name, result)
    }

    fn write_compiled<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        copy: &CopyTarget<'_>,
        names: (&str, &str),
        id: script::CompiledId,
        assign: Option<vault::ScriptAssignment>,
    ) -> Result<OperationId, String> {
        let (target, prepared_name) = names;
        let fields = copy
            .excluded
            .iter()
            .find(|(member, _)| member == prepared_name)
            .map_or(&[][..], |(_, fields)| fields.as_slice());
        match self.compiled_overrides(core, target, CompiledCardId::from_script(id)) {
            Ok(current) => {
                let values = bulk_values(copy.overrides, &current, fields, copy.field);
                self.set_compiled_overrides_assigning(core, target, id, values, assign)
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn write_loaded<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        copy: &CopyTarget<'_>,
        mut row: vault::Profile,
        assign: Option<vault::ScriptAssignment>,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<OperationId, String> {
        if let Some(assignment) = assign {
            row.settings.script_assignment = Some(assignment);
        }
        let schema = self
            .loaded_settings_context(source, lookup)
            .map_or(&[][..], |(schema, _, _)| schema);
        row.settings
            .script_settings
            .insert(copy.card.to_owned(), copy.overrides.clone());
        let audit = self.script_settings_log(copy.card, "apply-to-all");
        let target = row.username.clone();
        let live = super::live_fence(core, &target, copy.card).map(|(identity, generation)| {
            LiveSettings {
                identity,
                generation,
                run: None,
                prepared: None,
                bag: Arc::new(self.run_bag(core, &target, schema, copy.overrides)),
            }
        });
        let result = core.save_profile_with_log_action(
            row,
            ArmMirror::script_settings(copy.card.to_owned(), live),
            "apply to all",
            "settings sync",
        );
        if let Ok(operation) = &result {
            core.track_script_settings_log(*operation, audit);
        }
        result
    }

    fn settle_copy_result<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        copy: &CopyTarget<'_>,
        target: &str,
        target_identity: crate::selection::ProfileIdentity,
        prepared_name: &str,
        result: Result<OperationId, String>,
    ) -> CopyStep {
        match result {
            Ok(write) => {
                if matches!(copy.selection, script::ScriptSel::Loaded(..)) {
                    self.track_settings_card(write, copy.selection.clone(), copy.card_name);
                }
                if let (Some(token), Some(cancellation)) = (copy.start_hold, copy.cancellation) {
                    core.hold_native_copy_start(
                        write,
                        target_identity,
                        prepared_name.to_string(),
                        Arc::clone(token),
                        cancellation.clone(),
                    );
                }
                CopyStep::Pending(write, target.to_string())
            }
            Err(error) => CopyStep::Failed(target.to_string(), error),
        }
    }
}

fn resolve_copy_row<Io>(
    core: &mut OperatorSession<Io>,
    copy: &CopyTarget<'_>,
    prepared_name: &str,
) -> Result<(String, vault::Profile), CopyStep> {
    let (target, row) = match copy.frozen {
        Some(frozen) => {
            let Some(row) = frozen_row(core, frozen, prepared_name) else {
                return Err(CopyStep::Skipped(
                    prepared_name.to_string(),
                    GONE.to_string(),
                ));
            };
            if !copy.follow_rename && row.username != prepared_name {
                return Err(CopyStep::Skipped(
                    prepared_name.to_string(),
                    RENAMED.to_string(),
                ));
            }
            if core.profile_write_pending(&row.username) {
                return Err(CopyStep::Skipped(
                    row.username,
                    crate::session::SAVING.to_string(),
                ));
            }
            (row.username.clone(), Some(row))
        }
        None => {
            let row = core.vault().and_then(|v| v.get(prepared_name)).cloned();
            (prepared_name.to_string(), row)
        }
    };
    let Some(row) = row else {
        return Err(CopyStep::Failed(target, "no profile".to_string()));
    };
    Ok((target, row))
}

fn frozen_row<Io>(
    core: &mut OperatorSession<Io>,
    frozen: &[(crate::selection::ProfileIdentity, String)],
    prepared_name: &str,
) -> Option<vault::Profile> {
    let identity = frozen
        .iter()
        .find(|(_, name)| *name == prepared_name)
        .map(|(identity, _)| identity)?;
    core.vault()?
        .profiles()
        .find(|profile| crate::selection::ProfileIdentity::uid(profile.uid) == *identity)
        .cloned()
}

fn assign_for(
    copy: &CopyTarget<'_>,
    target: &str,
    unassigned: bool,
) -> Result<Option<vault::ScriptAssignment>, CopyStep> {
    if !unassigned {
        return Ok(None);
    }
    match copy.assignment {
        Ok(assignment) => Ok(Some(assignment.clone())),
        Err(reason) => Err(CopyStep::Failed(target.to_string(), reason.clone())),
    }
}

fn settle_copy_steps<Io>(
    core: &mut OperatorSession<Io>,
    op: OperationId,
    steps: Vec<CopyStep>,
    skipped: &mut Vec<(String, String)>,
    remaining: &VecDeque<String>,
) -> (CopySkips, CopyPendingWrites) {
    let mut failed = Vec::new();
    let mut pending = Vec::new();
    for step in steps {
        match step {
            CopyStep::Skipped(member, reason) => skipped.push((member, reason)),
            CopyStep::Failed(member, error) => failed.push((member, error)),
            CopyStep::Pending(write, member) => pending.push((write, member)),
        }
    }
    for (member, reason) in skipped.iter() {
        core.set_outcome(op, member, Outcome::skipped(reason.clone()));
    }
    for (member, error) in &failed {
        core.set_outcome(op, member, Outcome::failed(error.clone()));
    }
    for member in pending
        .iter()
        .map(|(_, member)| member)
        .chain(remaining.iter())
    {
        core.set_outcome(op, member, Outcome::PENDING);
    }
    (failed, pending)
}

fn build_copy_queue(
    scope: &SyncScope,
    assignment: Result<vault::ScriptAssignment, String>,
    start_hold: Option<Arc<String>>,
    remaining: VecDeque<String>,
) -> Option<Box<CopyQueue>> {
    (!remaining.is_empty()).then(|| {
        Box::new(CopyQueue {
            remaining,
            overrides: scope.overrides.clone(),
            excluded: scope.excluded.clone(),
            field: scope.field.clone(),
            frozen: scope.frozen.clone(),
            assignment,
            start_hold,
        })
    })
}

fn build_sync_report(
    scope: &SyncScope,
    op: OperationId,
    results: (CopySkips, CopySkips, CopyPendingWrites),
    queued: Option<Box<CopyQueue>>,
    copy_cancellation: Option<NativeCopyCancellation>,
    quiet: bool,
) -> SyncReport {
    let (skipped, failed, pending) = results;
    SyncReport {
        op,
        source: scope.source.clone(),
        card: scope.card.clone(),
        card_name: scope.card_name.clone(),
        selection: scope.selection.clone(),
        skipped,
        saved: 0,
        superseded: 0,
        failed,
        delivered: 0,
        unchanged: 0,
        stale: 0,
        not_running: 0,
        applied: 0,
        pending_boundary: 0,
        restart_required: 0,
        restart_profiles: Vec::new(),
        live_rejected: Vec::new(),
        excluded: scope.excluded.clone(),
        unmarked: scope.unmarked,
        pending,
        queued,
        copy_cancellation,
        quiet,
        text: String::new(),
    }
}

/// What one copy writes to every target.
struct CopyTarget<'a> {
    card: &'a str,
    card_name: &'a str,
    selection: &'a script::ScriptSel,
    overrides: &'a Map<String, Value>,
    excluded: &'a [(String, Vec<String>)],
    field: Option<&'a str>,
    frozen: Option<&'a [(crate::selection::ProfileIdentity, String)]>,
    assignment: &'a Result<vault::ScriptAssignment, String>,
    start_hold: Option<&'a Arc<String>>,
    cancellation: Option<&'a NativeCopyCancellation>,
    /// A planned copy writes a frozen profile renamed since the plan
    /// (Apply); a queued target renamed while it waited is skipped.
    follow_rename: bool,
}

/// One target's result at its turn.
enum CopyStep {
    Skipped(String, String),
    Failed(String, String),
    /// The write operation and the member's name.
    Pending(OperationId, String),
}

/// A native copy's targets beyond its in-flight bound
/// ([`OperatorSession::native_copy_room`]), written in order as earlier
/// saves finish.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CopyQueue {
    pub(super) remaining: VecDeque<String>,
    overrides: Map<String, Value>,
    excluded: Vec<(String, Vec<String>)>,
    field: Option<String>,
    frozen: Option<Vec<(crate::selection::ProfileIdentity, String)>>,
    assignment: Result<vault::ScriptAssignment, String>,
    /// Holds new Starts until the last queued target's save is accepted.
    start_hold: Option<Arc<String>>,
}

fn bulk_values(
    source: &Map<String, Value>,
    target: &Map<String, Value>,
    excluded: &[String],
    field: Option<&str>,
) -> Map<String, Value> {
    let mut values = if let Some(field) = field {
        let mut values = target.clone();
        if let Some(value) = source.get(field) {
            values.insert(field.into(), value.clone());
        } else {
            values.remove(field);
        }
        values
    } else {
        source.clone()
    };
    for key in excluded {
        if let Some(value) = target.get(key) {
            values.insert(key.clone(), value.clone());
        } else {
            values.remove(key);
        }
    }
    values
}
