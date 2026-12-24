use std::collections::BTreeSet;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Instant;

use api::identity::{ExecutionId, RequestId};
use api::selected::{RunKey, Truth};
use script::interact::InteractReq;
use script::manifest::DeclaredHostCapabilities;
use script::native::recovery_hints::RecoveryHintsCell;
use script::native::request::NativeKind;
use script::native::seat::{SeatResult, SeatTerminal};
use script::native::seat_rows::{SeatPageInput, SeatResultValue, SeatStartArgs};
use script::native::snapshot_source::TileInput;
use script::native::SettingsBag;
use script::surface::{
    self, LentOutcome, SurfaceFactory, SurfaceRun, SurfaceStart, SurfaceWake, TickOutcome,
};
use serde_json::json;

use super::scan::scan_api_references;
use super::settle::{apply_seat_settlement, SettledTick};
use super::world::SyntheticWorld;
use super::{collect_valid_api_sets, VerifyInput, VerifyReceipt, VerifyWorldMode};
use crate::{read_manifest, LuauStartCard, LuauSurfaceFactory};

const MAX_SYNTHETIC_TICKS: u64 = 12;
const OPERATOR_PATHS: [&str; 5] = ["/Volumes/", "/Users/", "/home/", ".274bot", "dev-scratch"];

#[derive(Default)]
struct ManifestReport {
    ok: bool,
    error: Option<String>,
    name: Option<String>,
    category: Option<String>,
    tags: Vec<String>,
    settings_keys: Vec<String>,
}

#[derive(Default)]
struct ExecReport {
    compile_ok: bool,
    compile_error: Option<String>,
    exec_ok: bool,
    ticks_run: u64,
    stopped_cleanly: bool,
    stop_reason: Option<String>,
    runtime_errors: Vec<String>,
    paint_errors: Vec<String>,
    paint_ops: usize,
    logs: Vec<String>,
    emitted_native_kinds: BTreeSet<String>,
    emitted_interacts: BTreeSet<String>,
}

struct PendingState {
    seats: Vec<(RequestId, NativeKind, SeatStartArgs)>,
    walk: Option<(u64, i32, i32, i32)>,
    seat_seq: u64,
    walk_seq: u64,
    wedge_first_walk: bool,
}

struct ApiScanReport {
    used_apis: BTreeSet<String>,
    hallucinated_apis: BTreeSet<String>,
    api_static_ok: bool,
}

/// Verifies a single Luau source string under the default nominal world.
pub fn verify_source(id: impl Into<String>, code: impl Into<String>) -> VerifyReceipt {
    let input = VerifyInput {
        id: id.into(),
        code: code.into(),
        ..VerifyInput::default()
    };
    verify_script(&input)
}

/// Runs the full four-tier real-VM verifier on `input`.
pub fn verify_script(input: &VerifyInput) -> VerifyReceipt {
    let started = Instant::now();
    let (valid_members, valid_namespaces) = collect_valid_api_sets();
    let manifest = check_manifest(&input.code);
    let (used_apis, hallucinated_apis) =
        scan_api_references(&input.code, &valid_members, &valid_namespaces);
    let api_static_ok = hallucinated_apis.is_empty() && !used_apis.is_empty();
    let scan = ApiScanReport {
        used_apis,
        hallucinated_apis,
        api_static_ok,
    };
    let exec = if manifest.ok {
        run_sandbox(input)
    } else {
        ExecReport::default()
    };
    build_receipt(input, manifest, exec, scan, started)
}

fn operator_path_hits(code: &str) -> Vec<&'static str> {
    OPERATOR_PATHS
        .iter()
        .copied()
        .filter(|pat| code.contains(pat))
        .collect()
}

fn check_manifest(code: &str) -> ManifestReport {
    let mut report = ManifestReport::default();
    let read = match read_manifest(code) {
        Ok(read) => read,
        Err(err) => {
            report.error = Some(format!("{err}"));
            return report;
        }
    };
    populate_manifest_metadata(&mut report, read.manifest());
    let operator_hits = operator_path_hits(code);
    if read.manifest().api_version() != 2 {
        report.error = Some(format!(
            "expected apiVersion=2, got {}",
            read.manifest().api_version()
        ));
    } else if read.manifest().capabilities() != DeclaredHostCapabilities::EMPTY {
        report.error = Some("capabilities must be empty".to_owned());
    } else if !operator_hits.is_empty() {
        report.error = Some(format!("contains operator paths: {operator_hits:?}"));
    } else {
        report.ok = true;
    }
    report
}

fn populate_manifest_metadata(report: &mut ManifestReport, m: &script::manifest::ScriptManifest) {
    report.name = Some(m.name().to_owned());
    report.category = Some(m.category().to_owned());
    report.tags = m.tags().iter().map(|t| (*t).to_owned()).collect();
    report.settings_keys = m.settings_schema().iter().map(|d| d.id.clone()).collect();
}

fn run_sandbox(input: &VerifyInput) -> ExecReport {
    let mut report = ExecReport::default();
    let start = SurfaceStart {
        card: Arc::new(LuauStartCard::new(input.id.as_str(), input.code.as_str())),
        settings_bag: Some(Arc::new(default_settings_bag(&input.code))),
        game_data: None,
        named_banks: Arc::default(),
        wilderness_rules: surface::no_wilderness(),
        loadouts: Arc::default(),
    };
    let run_key = RunKey {
        slot: 1,
        run: 1,
        session: 1,
    };
    let mut run = match LuauSurfaceFactory.spawn(
        &start,
        ExecutionId::first(run_key),
        Arc::new(RecoveryHintsCell::default()),
        Truth::Unknown,
    ) {
        Ok(run) => run,
        Err(err) => {
            report.compile_error = Some(format!("{err}"));
            return report;
        }
    };
    report.compile_ok = true;
    drive_ticks(&mut *run, input.world_mode, &mut report);
    let stop_ok = stop_surface(run);
    report.exec_ok = report.runtime_errors.is_empty() && report.paint_errors.is_empty() && stop_ok;
    report
}

fn drive_ticks(run: &mut dyn SurfaceRun, mode: VerifyWorldMode, report: &mut ExecReport) {
    let world = SyntheticWorld::build_world(mode);
    let mut pending = PendingState {
        seats: Vec::new(),
        walk: None,
        seat_seq: 0,
        walk_seq: 0,
        wedge_first_walk: mode == VerifyWorldMode::NavWedge,
    };
    for tick_num in 1..=MAX_SYNTHETIC_TICKS {
        report.ticks_run = tick_num;
        if !step_one_tick(run, &world, tick_num, &mut pending, report) {
            break;
        }
    }
}

fn step_one_tick(
    run: &mut dyn SurfaceRun,
    world: &SyntheticWorld,
    tick_num: u64,
    pending: &mut PendingState,
    report: &mut ExecReport,
) -> bool {
    let settled = settle_pending_seats(pending);
    let seat_val_refs: Vec<SeatResultValue<'_>> = settled
        .encoded_values
        .iter()
        .map(|(id, bytes)| SeatResultValue {
            id: *id,
            value: bytes.as_slice(),
        })
        .collect();
    let mut snap = world.synthetic_snapshot(tick_num);
    if !pending.wedge_first_walk {
        if let Some((_, wx, wz, wl)) = pending.walk {
            snap.here = Some(TileInput {
                x: wx,
                z: wz,
                level: wl,
            });
        }
    }
    let mut facts = world.synthetic_facts();
    attach_tick_facts(&mut facts, &settled, &seat_val_refs, pending);
    let lent = run.dispatch_lent(
        SurfaceWake::Tick { held: false },
        tick_num,
        tick_num,
        &snap,
        facts,
    );
    if lent != LentOutcome::Accepted {
        report
            .runtime_errors
            .push(format!("tick {tick_num}: dispatch returned {lent:?}"));
        return false;
    }
    collect_tick_outputs(run, tick_num, pending, report)
}

fn settle_pending_seats(pending: &mut PendingState) -> SettledTick {
    let mut settled = SettledTick::default();
    for (id, kind, args) in pending.seats.drain(..) {
        pending.seat_seq += 1;
        settled.seat_results.push(SeatResult {
            id,
            seq: pending.seat_seq,
            outcome: SeatTerminal::Done,
            prior_parent: None,
            session: None,
            authority_revoked: false,
        });
        apply_seat_settlement(id, kind, &args, &mut settled);
    }
    settled
}

fn attach_tick_facts<'a>(
    facts: &mut script::native::snapshot_source::NativeFactsInput<'a>,
    settled: &'a SettledTick,
    seat_val_refs: &'a [SeatResultValue<'a>],
    pending: &mut PendingState,
) {
    if !settled.seat_results.is_empty() {
        if let Ok(page) = SeatPageInput::new(&[], &settled.seat_results, &[], 0)
            .and_then(|p| p.with_result_values(seat_val_refs))
        {
            facts.seat_page = Some(page);
        }
    }
    if let Some((wid, wx, wz, wl)) = pending.walk.take() {
        pending.walk_seq += 1;
        let failed = pending.wedge_first_walk;
        pending.wedge_first_walk = false;
        facts.walk_outcome_seq = pending.walk_seq;
        facts.walk_outcome_generation = 1;
        facts.walk_outcome_request_id = wid;
        facts.walk_outcome_x = wx;
        facts.walk_outcome_z = wz;
        facts.walk_outcome_level = wl;
        facts.walk_outcome_failed = failed;
        facts.walk_outcome_blocked = failed;
        facts.local_player_moving = Some(false);
    }
    facts.api_combat_outcome = settled.combat_end.as_ref();
    facts.api_gather_outcome = settled.gather_end.as_ref();
    facts.api_progress = settled.progress_page.as_ref();
}

fn collect_tick_outputs(
    run: &mut dyn SurfaceRun,
    tick_num: u64,
    pending: &mut PendingState,
    report: &mut ExecReport,
) -> bool {
    for outcome in run.drain_tick_outcomes() {
        if let TickOutcome::Error { message, .. } = outcome {
            report
                .runtime_errors
                .push(format!("tick {tick_num}: {message}"));
        }
    }
    for line in run.drain_logs() {
        if report.logs.len() < 32 {
            report.logs.push(line);
        }
    }
    if let Some(frame) = run.paint() {
        report.paint_ops = report.paint_ops.max(frame.canvas.len());
        report.paint_errors.extend(frame.lines.iter().cloned());
    }
    drain_batches(run, pending, report);
    if let Some(receipt) = run.script_stop_receipt() {
        report.stopped_cleanly = true;
        report.stop_reason = Some(receipt.reason);
        return false;
    }
    report.runtime_errors.is_empty() && report.paint_errors.is_empty()
}

fn drain_batches(run: &mut dyn SurfaceRun, pending: &mut PendingState, report: &mut ExecReport) {
    for batch in run.drain_seat_batches() {
        for start in &batch.batch.starts {
            report
                .emitted_native_kinds
                .insert(native_kind_label(start.kind, &start.args));
            pending
                .seats
                .push((start.id, start.kind, start.args.clone()));
        }
        for row in &batch.batch.reqs {
            record_interact(&row.request, pending, report);
        }
    }
}

fn record_interact(req: &InteractReq, pending: &mut PendingState, report: &mut ExecReport) {
    if let Some(tag) = interact_label(req) {
        report.emitted_interacts.insert(tag);
    }
    if let InteractReq::Walk {
        x,
        z,
        level,
        request_id,
        ..
    }
    | InteractReq::WalkNear {
        x,
        z,
        level,
        request_id,
        ..
    } = *req
    {
        report.emitted_native_kinds.insert("Walk".to_owned());
        if request_id != 0 {
            pending.walk = Some((request_id, x, z, level));
        }
    }
}

fn stop_surface(run: Box<dyn SurfaceRun>) -> bool {
    let (tx, rx) = mpsc::channel();
    run.stop(tx);
    rx.recv().is_ok()
}

struct ExpectedSummary {
    missing_apis: Vec<String>,
    missing_natives: Vec<String>,
    recall: f64,
    behavior_ok: bool,
}

fn summarize_expected(
    input: &VerifyInput,
    used_apis: &BTreeSet<String>,
    emitted_natives: &BTreeSet<String>,
) -> ExpectedSummary {
    let missing_apis: Vec<String> = input
        .expected_apis
        .iter()
        .filter(|api| !used_apis.contains(*api))
        .cloned()
        .collect();
    let recall = if input.expected_apis.is_empty() {
        1.0
    } else {
        (input.expected_apis.len() - missing_apis.len()) as f64 / input.expected_apis.len() as f64
    };
    let missing_natives: Vec<String> = input
        .expected_native_kinds
        .iter()
        .filter(|k| !emitted_natives.contains(*k))
        .cloned()
        .collect();
    let behavior_ok = missing_apis.is_empty() && missing_natives.is_empty();
    ExpectedSummary {
        missing_apis,
        missing_natives,
        recall,
        behavior_ok,
    }
}

fn build_receipt(
    input: &VerifyInput,
    manifest: ManifestReport,
    exec: ExecReport,
    scan: ApiScanReport,
    started: Instant,
) -> VerifyReceipt {
    let expected = summarize_expected(input, &scan.used_apis, &exec.emitted_native_kinds);
    let tier4_pass = manifest.ok
        && exec.compile_ok
        && exec.exec_ok
        && scan.api_static_ok
        && expected.behavior_ok;
    VerifyReceipt {
        id: input.id.clone(),
        domain: input.domain.clone(),
        split: input.split.clone(),
        line_count: input.code.lines().count(),
        byte_count: input.code.len(),
        tier1_manifest_ok: manifest.ok,
        tier2_compile_ok: exec.compile_ok,
        tier3_exec_ok: exec.exec_ok,
        tier4_api_static_ok: scan.api_static_ok,
        tier4_behavior_ok: expected.behavior_ok,
        tier4_pass,
        manifest_name: manifest.name,
        manifest_category: manifest.category,
        manifest_tags: manifest.tags,
        settings_keys: manifest.settings_keys,
        manifest_error: manifest.error,
        compile_error: exec.compile_error,
        ticks_run: exec.ticks_run,
        stopped_cleanly: exec.stopped_cleanly,
        stop_reason: exec.stop_reason,
        paint_ops: exec.paint_ops,
        runtime_errors: exec.runtime_errors,
        paint_errors: exec.paint_errors,
        used_apis: scan.used_apis.into_iter().collect(),
        hallucinated_apis: scan.hallucinated_apis.into_iter().collect(),
        emitted_native_kinds: exec.emitted_native_kinds.into_iter().collect(),
        emitted_interacts: exec.emitted_interacts.into_iter().collect(),
        expected_api_recall: expected.recall,
        missing_expected_apis: expected.missing_apis,
        missing_expected_natives: expected.missing_natives,
        logs_sample: exec.logs,
        wall_ms: (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
    }
}

fn default_settings_bag(code: &str) -> SettingsBag {
    let mut bag = SettingsBag::new();
    if let Ok(read) = read_manifest(code) {
        for def in read.manifest().settings_schema() {
            if def.id == "team" && def.default.as_deref() == Some("") {
                bag.insert(def.id.clone(), json!("alice, bob, carol, dave"));
            }
        }
    }
    bag
}

fn native_kind_label(kind: NativeKind, args: &SeatStartArgs) -> String {
    #[cfg(feature = "neural-combat")]
    if matches!(args, SeatStartArgs::Neural(_)) {
        return "NeuralCombat".to_owned();
    }
    let _ = args;
    format!("{kind:?}")
}

fn interact_label(req: &InteractReq) -> Option<String> {
    if matches!(
        req,
        InteractReq::LoopSettled | InteractReq::WaitEnqueued | InteractReq::WaitSettled
    ) {
        return None;
    }
    let dbg = format!("{req:?}");
    let head = dbg
        .split([' ', '{', '('])
        .next()
        .unwrap_or("Interact")
        .to_owned();
    Some(head)
}
