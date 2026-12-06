use super::*;
use crate::native::tickcycle::{
    AnimClass, AnimInstruction, CycleDiagnostic, CycleSignals, CycleSpec, CycleStep, OffReason,
    RollSignal, Shape, TickCycle, TickPolicy, Verdict,
};
use crate::native::ServerOrderedCompletion;
use api::gather_methods::{TickArmKind, TickRollSignal};
use api::interact::server_ordered::{
    ExactLocOrNpcRef, ExactLocReference, ExactNpcReference, InventoryItemReference, KnifeArmShape,
    ServerOrderedRequest,
};
use api::snapshot::{ItemView, NpcView, SnapshotView};

/// The live machine owns its cycle. The runner retains the run-level policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GatherTiming {
    pub(crate) cycle: TickCycle,
    pub(crate) policy: TickPolicy,
    pub(crate) kit: [i32; 2],
    pub(crate) skill_anim: i32,
    /// Selected static own-op proof, rechecked against the live type before every arm/click.
    pub(crate) ordinary_npc: Option<i32>,
}

impl GatherTiming {
    pub(crate) fn spec(method: &GatherMethod, tool: i32) -> Option<CycleSpec> {
        let arm = &method.tick_arm;
        let tool_fact = arm.for_tool(tool);
        Some(CycleSpec::new(
            match arm.kind {
                TickArmKind::Continuing => Shape::Continuing,
                TickArmKind::Ending => Shape::Ending,
                TickArmKind::None => return None,
            },
            match arm.roll_signal {
                TickRollSignal::Always => RollSignal::Always,
                TickRollSignal::Sometimes => RollSignal::Sometimes,
                TickRollSignal::Never => RollSignal::Never,
            },
            crate::native::tickcycle::CycleFlags {
                delay_drop: arm.delay_drop,
                depletes: arm.depletes,
                act_silent: arm.act_silent,
            },
            tool_fact.map(|row| row.native_arm).or(arm.native_arm)?,
            arm.act_min_d,
        ))
    }
}

impl GatherRun {
    /// Observe on every poll, including wakes. Only the core consumes animation edges.
    pub(super) fn drive_timing(
        &mut self,
        cx: &mut ActionContext<'_>,
        product_rose: bool,
    ) -> Result<bool, ActionError> {
        let Some(timing) = &mut self.args.timing else {
            return Ok(false);
        };
        let snapshot = cx.snapshot();
        let method = &self.args.catalog.methods()[usize::from(self.args.target.method_index)];
        let before = timing.policy.diagnostic();
        let chat = chat_scan(&snapshot, &mut timing.cycle);
        let anim = animation_of(&snapshot, method, timing);
        if let Some(instruction) = anim.filter(|instruction| {
            timing
                .cycle
                .fresh_animation_at(cx.evidence().tick, instruction.serial)
        }) {
            note_animation_edge(
                &mut self.waiting_target_change,
                method.tick_arm.depletes,
                instruction,
            );
        }
        let active = target_active(
            snapshot,
            &self.args.catalog,
            &self.args.target,
            timing.ordinary_npc,
        );
        let target_ready = active && !self.waiting_target_change;
        let request = target_ready
            .then(|| knife_request(snapshot, timing, method, &self.args.target))
            .flatten();
        let (receipt, checked_receipt) = frame_receipts(cx, &timing.cycle);
        let prior_click_kind = timing.cycle.click_kind();
        let signals = CycleSignals {
            tick: cx.evidence().tick,
            anim,
            act_line: chat.act_line,
            success_line: chat.success_line,
            fletch: fletch_progress(
                &snapshot,
                timing.kit[1],
                &mut self.previous_logs,
                &mut self.previous_fletch_xp,
            ),
            content_refusal: chat.content_refusal || chat.members_refusal,
            menu_open: menu_open(snapshot),
            product_rose,
            target_ready,
            batch_permitted: batch_permitted(cx, snapshot, request.is_some()),
            receipt: receipt.map(|completion| (completion.evidence.tick, &completion.dispatch)),
            checked_receipt,
        };
        let window = signals.tick;
        let step = timing.cycle.drive(&signals, &mut timing.policy);
        if chat.members_refusal {
            timing.policy.disable(OffReason::MembersOnlyArm);
        }
        let diagnostic = timing.policy.diagnostic();
        if is_noteworthy(diagnostic, before, receipt, step, checked_receipt) {
            log_frame(
                snapshot,
                &self.args.target,
                &timing.cycle,
                &FrameReport {
                    diagnostic,
                    window,
                    step,
                    prior_click_kind,
                    receipt,
                    checked_receipt,
                    anim: signals.anim,
                    target_ready,
                },
            );
        }
        self.emit_cycle_step(cx, window, step, request, active)?;
        Ok(diagnostic != before
            && matches!(
                diagnostic.verdict,
                Some(Verdict::Verified | Verdict::Delayed | Verdict::Unobserved)
            ))
    }

    /// Sends the batch or click the cycle asked for this frame.
    fn emit_cycle_step(
        &mut self,
        cx: &mut ActionContext<'_>,
        window: u64,
        step: CycleStep,
        request: Option<ServerOrderedRequest>,
        active: bool,
    ) -> Result<(), ActionError> {
        let Some(timing) = self.args.timing.as_mut() else {
            return Ok(());
        };
        match step {
            CycleStep::Batch => {
                if let Some(request) = request {
                    let id = cx.emit_server_ordered(request)?;
                    timing.cycle.note_emit(window, step, id);
                    self.last_emit_tick = window;
                }
            }
            CycleStep::Click if active => match cx.emit(click_request(&self.args.target)?) {
                Ok(id) => {
                    timing.cycle.note_emit(window, step, id);
                    self.last_emit_tick = window;
                }
                Err(ActionError::BudgetExhausted) => {}
                Err(error) => return Err(error),
            },
            CycleStep::Wait | CycleStep::Native(_) | CycleStep::Click => {}
        }
        Ok(())
    }
}

/// Whether the target this frame observes is the live instance the cycle may act on.
fn target_active(
    snapshot: SnapshotView<'_>,
    catalog: &GatherCatalog,
    target: &TargetPlan,
    ordinary_npc: Option<i32>,
) -> bool {
    observe_target(snapshot, catalog, target) == Some(TargetObservation::Active)
        && match target.entity {
            EntityId::Npc(id) => ordinary_npc == Some(id),
            EntityId::Loc(_) => true,
            EntityId::Obj(_) => false,
        }
}

/// The chat modal the stray-menu check reads.
fn menu_open(snapshot: SnapshotView<'_>) -> bool {
    snapshot
        .chat_modal()
        .is_some_and(|modal| modal.value.root == 8880)
}

/// What one frame's cycle step reports to the host log.
struct FrameReport<'a> {
    diagnostic: CycleDiagnostic,
    window: u64,
    step: CycleStep,
    prior_click_kind: Option<&'static str>,
    receipt: Option<&'a ServerOrderedCompletion>,
    checked_receipt: Option<(u64, bool)>,
    anim: Option<AnimInstruction>,
    target_ready: bool,
}

fn log_frame(
    snapshot: SnapshotView<'_>,
    target: &TargetPlan,
    cycle: &TickCycle,
    report: &FrameReport<'_>,
) {
    let receipt = report.receipt;
    let target_npc = snapshot
        .npcs()
        .and_then(|rows| find_npc_index(rows.value, target.npc_index));
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Debug,
        "gatherer tick: verdict={:?} reason={:?} sequence={} window={} step={:?} click_kind={:?} request={:?} prefix={:?} terminal={:?} checked={:?} anim={:?} target_npc={:?} target_ready={} cycle={:?}",
        report.diagnostic.verdict, report.diagnostic.reason, report.diagnostic.sequence, report.window, report.step,
        cycle.click_kind().or(report.prior_click_kind),
        receipt.map(|completion| completion.dispatch.request_id), receipt.map(|completion| completion.dispatch.dispatched_prefix),
        receipt.and_then(|completion| completion.dispatch.terminal), report.checked_receipt, report.anim,
        target_npc.map(|npc| (npc.index, npc.r#type, snapshot.npc_info_generation())),
        report.target_ready, cycle,
    );
}

/// The batch receipt and the checked interaction receipt the cycle reads this frame.
fn frame_receipts<'a>(
    cx: &'a ActionContext<'_>,
    cycle: &TickCycle,
) -> (Option<&'a ServerOrderedCompletion>, Option<(u64, bool)>) {
    let receipt = cycle
        .batch_request_id()
        .and_then(|id| cx.server_ordered_completion(id));
    let checked_receipt = cycle
        .checked_request_id()
        .and_then(|id| accepted_receipt(cx, id));
    (receipt, checked_receipt)
}

/// Whether a batch may be sent this frame: one is requested, the host accepts
/// batches, and no stray modal is open.
fn batch_permitted(cx: &ActionContext<'_>, snapshot: SnapshotView<'_>, requested: bool) -> bool {
    requested && cx.server_ordered_available() && OneOpArgs::stray_modal(snapshot).is_none()
}

/// The NPC instance the target was selected from, when the snapshot still lists it.
fn find_npc_index(npcs: &[NpcView], index: i32) -> Option<&NpcView> {
    npcs.iter().find(|npc| npc.index == index as usize)
}

/// A fresh animation edge: a depletion's null animation waits for the target
/// to change; a skill, roll or cast animation clears the wait.
fn note_animation_edge(
    waiting_target_change: &mut bool,
    depletes: bool,
    instruction: AnimInstruction,
) {
    if depletes && instruction.class == AnimClass::Null {
        // A depletion's loc update can follow its null animation in a wake.
        // Only a replacement machine may use Idle to arm another target.
        *waiting_target_change = true;
    } else if matches!(
        instruction.class,
        AnimClass::Skill | AnimClass::Roll | AnimClass::Cast
    ) {
        *waiting_target_change = false;
    }
}

/// What this frame's chat lines say about the cycle's action.
#[derive(Default)]
struct ChatScan {
    act_line: bool,
    success_line: bool,
    fletch: bool,
    content_refusal: bool,
    members_refusal: bool,
}

/// Scans the chat lines after the cycle's cursor, then advances the cursor.
fn chat_scan(snapshot: &SnapshotView<'_>, cycle: &mut TickCycle) -> ChatScan {
    let mut scan = ChatScan::default();
    let stored = cycle.chat_cursor();
    let mut cursor = stored;
    if let Some(lines) = snapshot.chat_lines(cursor) {
        for line in lines.value.iter().filter(|line| line.sequence > stored) {
            cursor = cursor.max(line.sequence);
            scan.act_line |= contains_any(
                &line.text,
                &[
                    "You swing your pick at the rock.",
                    "You swing your axe at the tree.",
                    "You attempt to catch a fish.",
                    "You attempt to catch an eel.",
                ],
            );
            scan.success_line |=
                contains_any(&line.text, &["You manage to mine some", "You get some"]);
            scan.fletch |= contains_any(
                &line.text,
                &[
                    "You carefully cut the wood into 15 arrow shafts.",
                    "You have run out of logs.",
                ],
            );
            scan.members_refusal |= contains_any(
                &line.text,
                &[
                    "To use this item please login to a members' server.",
                    "You need to be on a members' world to gain experience in Fletching.",
                ],
            );
            scan.content_refusal |= contains_any(
                &line.text,
                &[
                    "You need a Fletching level of at least",
                    "Nothing interesting happens.",
                ],
            );
        }
    }
    cycle.set_chat_cursor(cursor);
    scan
}

/// Whether the logs fell or the Fletching XP rose since the last observation.
fn fletch_progress(
    snapshot: &SnapshotView<'_>,
    log_id: i32,
    previous_logs: &mut i32,
    previous_xp: &mut i32,
) -> bool {
    let mut fletch = false;
    if let Some(rows) = snapshot.inventory().map(|rows| rows.value) {
        let logs = item_count(rows, log_id);
        fletch |= logs < *previous_logs;
        *previous_logs = logs;
    }
    if let Some(stats) = snapshot.stats() {
        let xp = stat_xp(stats.value, 9);
        fletch |= xp > *previous_xp;
        *previous_xp = xp;
    }
    fletch
}

/// The animation this frame shows, classified by the method's arm.
fn animation_of(
    snapshot: &SnapshotView<'_>,
    method: &GatherMethod,
    timing: &GatherTiming,
) -> Option<AnimInstruction> {
    snapshot
        .local_player()
        .and_then(|player| player.value.animation_update)
        .map(|instruction| AnimInstruction {
            serial: instruction.serial,
            class: anim_class(instruction.sequence, method, timing.skill_anim),
        })
}

/// The class of an animation sequence under the method's arm: cancellation,
/// fletching, the skill, a roll, a cast, or anything else.
fn anim_class(sequence: i32, method: &GatherMethod, skill_anim: i32) -> AnimClass {
    let arm = &method.tick_arm;
    match sequence {
        -1 => AnimClass::Null,
        _ if Some(sequence) == arm.fletch_anim => AnimClass::Fletching,
        _ if sequence == skill_anim => AnimClass::Skill,
        _ if Some(sequence) == arm.roll_anim => AnimClass::Roll,
        _ if Some(sequence) == arm.cast_anim => AnimClass::Cast,
        _ => AnimClass::Other,
    }
}

pub(in crate::gatherer) fn item_count(rows: &[ItemView], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.def.id == id)
        .map(|row| row.count.max(0))
        .sum()
}

/// The inventory row of a kit item, as a server-ordered reference.
fn kit_item_ref(snapshot: SnapshotView<'_>, id: i32) -> Option<InventoryItemReference> {
    let inventory = snapshot.inventory()?.value;
    let generation = snapshot.inventory_packet_generation()?;
    let item = inventory
        .iter()
        .find(|row| row.def.id == id && row.count > 0)?;
    InventoryItemReference::new(id, item.slot, item.component_id, generation).ok()
}

fn knife_request(
    snapshot: SnapshotView<'_>,
    timing: &GatherTiming,
    method: &GatherMethod,
    target: &TargetPlan,
) -> Option<ServerOrderedRequest> {
    let knife = kit_item_ref(snapshot, timing.kit[0])?;
    let logs = kit_item_ref(snapshot, timing.kit[1])?;
    let operation = known_rows(&method.targets)
        .iter()
        .find(|row| row.entity == target.entity && row.class == TargetClass::Resource)?
        .op;
    let shape = if method.tick_arm.kind == TickArmKind::Ending {
        KnifeArmShape::Ending
    } else {
        let click = match target.entity {
            EntityId::Loc(id) => {
                let loc = snapshot
                    .locs()?
                    .value
                    .iter()
                    .find(|loc| loc.id == id && loc.tile == target.tile)?;
                let (scene, static_locs, _) = snapshot.ground_collision_generations()?;
                ExactLocOrNpcRef::Loc(
                    ExactLocReference::new(
                        id,
                        loc.typecode,
                        loc.tile,
                        scene,
                        static_locs,
                        operation,
                    )
                    .ok()?,
                )
            }
            EntityId::Npc(id) => {
                let npc = snapshot.npcs()?.value.iter().find(|npc| {
                    npc.index == target.npc_index as usize
                        && npc.r#type == Some(id as usize)
                        && npc.network == target.tile
                })?;
                ExactLocOrNpcRef::Npc(
                    ExactNpcReference::new(
                        npc.index,
                        id,
                        npc.network,
                        snapshot.npc_info_generation()?,
                        operation,
                    )
                    .ok()?,
                )
            }
            EntityId::Obj(_) => return None,
        };
        KnifeArmShape::Continuing { click }
    };
    Some(ServerOrderedRequest::KnifeArm { knife, logs, shape })
}

/// Whether this frame's cycle step is worth a host log line: the verdict
/// moved, a receipt terminated, a click or batch went out, or a checked
/// receipt came back.
fn is_noteworthy(
    diagnostic: CycleDiagnostic,
    before: CycleDiagnostic,
    receipt: Option<&ServerOrderedCompletion>,
    step: CycleStep,
    checked_receipt: Option<(u64, bool)>,
) -> bool {
    diagnostic != before
        || receipt.is_some_and(|completion| completion.dispatch.terminal.is_some())
        || matches!(step, CycleStep::Batch | CycleStep::Click)
        || checked_receipt.is_some()
}

/// The checked interaction receipt for `id`, as `(id, accepted)`.
fn accepted_receipt(cx: &ActionContext<'_>, id: u64) -> Option<(u64, bool)> {
    cx.interaction_receipt(id)
        .map(|receipt| (id, receipt.accepted))
}
