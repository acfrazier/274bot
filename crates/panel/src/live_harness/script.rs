//! Headed `script_<name>` watch: mirror the shared frontend-core runner each
//! frame, print proof records, and latch the PASS/FAIL terminal outcome.

use std::time::Instant;

use frontend_core::lock_order::Mutex;

use crate::session::Session;
use crate::window::{ShotState, ShotStatus};

use super::capture::{
    hold_script_terminal_shot, request_clean_stop_capture, request_native_failure_capture,
};
use super::soak::soak_capture_tick;
use super::state::{LiveScript, SoakCapture, SOAK_POSTPASS_SUFFIX};

#[cfg(feature = "js")]
use super::capture::enqueue_external_terminal_shot;

/// Per-frame watch context: the runner's decision, its evidence record, the
/// terminal-shot plumbing and the frame clock, shared by every branch.
struct ScriptTick<'a> {
    decision: &'a frontend_core::live::WatchDecision,
    evidence: &'a Option<String>,
    terminal_shot: Option<&'a str>,
    terminal_shot_status: &'a ShotStatus,
    shots: Option<&'a Mutex<ShotState>>,
    now: Instant,
}

/// Outcome of the terminal-shot hold shared by every FAIL path: `Holding`
/// keeps the window pumping (the tick returns `None`); `Proceed` falls
/// through to the FAIL record.
enum ScriptHold {
    Holding,
    Proceed,
}

fn hold_or_fail(live: &mut LiveScript, session: &Session, tick: &ScriptTick<'_>) -> ScriptHold {
    match hold_script_terminal_shot(
        live,
        session,
        tick.terminal_shot,
        tick.terminal_shot_status,
        tick.shots,
    ) {
        Ok(true) => ScriptHold::Holding,
        Err(error) => {
            eprintln!("[panel] {error}");
            ScriptHold::Proceed
        }
        Ok(false) => ScriptHold::Proceed,
    }
}

fn script_proof_line(evidence: Option<&str>, external: Option<&str>) -> String {
    external.or(evidence).unwrap_or("").to_string()
}

#[cfg(feature = "js")]
fn script_live_line(tick: &ScriptTick<'_>) -> String {
    script_proof_line(tick.evidence.as_deref(), tick.decision.external_record())
}

#[cfg(not(feature = "js"))]
fn script_live_line(tick: &ScriptTick<'_>) -> String {
    script_proof_line(tick.evidence.as_deref(), None)
}

fn emit_script_proof(decision: &frontend_core::live::WatchDecision, proof_name: &str, ok: bool) {
    decision.for_each_record(|tag, witness| {
        if ok {
            println!("{tag}: {proof_name} {witness}");
        } else {
            eprintln!("{tag}: {proof_name} {witness}");
        }
    });
}

fn fail_script(live: &mut LiveScript, message: String, record: String) -> Option<String> {
    eprintln!("FAIL: live {} {record}", live.name);
    live.failed = Some(message.clone());
    Some(message)
}

/// Shared FAIL tail: hold the terminal shot, print the proof records, then
/// print the FAIL record and latch the failure message.
fn script_gate_failure(
    live: &mut LiveScript,
    session: &Session,
    tick: &ScriptTick<'_>,
    message: String,
    record: String,
) -> Option<String> {
    if let ScriptHold::Holding = hold_or_fail(live, session, tick) {
        return None;
    }
    emit_script_proof(tick.decision, &live.name, false);
    fail_script(live, message, record)
}

fn script_running_step(live: &mut LiveScript, step: usize, total: usize) {
    if live.last_step != Some((step, total)) {
        live.last_step = Some((step, total));
        if step >= total {
            println!("live {}: proving proof predicate", live.name);
        } else {
            println!("live {}: running step {}/{}", live.name, step + 1, total);
        }
    }
}

#[cfg(feature = "js")]
fn pump_external_loader(session: &Session, shots: Option<&Mutex<ShotState>>) -> Option<()> {
    let runner = session.core.live_runner();
    // A failed proof still owns its execution. Stop must reach its bounded
    // outcome before a terminal capture or scenario failure can exit the host.
    if runner.external_loader_cleanup_pending() {
        return None;
    }
    let Some(shots) = shots else {
        return Some(());
    };
    if runner.external_loader_needs_terminal_hold() || runner.external_loader_terminal_capture_due()
    {
        let label = frontend_core::live::external_loader_terminal_shot();
        enqueue_external_terminal_shot(session, shots, label);
        let issued = !matches!(
            shots
                .lock()
                .expect("shots lock is never poisoned")
                .status(label),
            ShotStatus::Missing
        );
        if issued {
            runner.note_external_loader_capture_requested();
        } else if runner.external_loader_terminal_capture_due() {
            runner.fail_external_loader(
                "external loader terminal capture without ingame && scene_state == 2",
            );
        }
    }
    Some(())
}

fn script_self_stop_observed(session: &Session, focused: &Option<String>, needle: &str) -> bool {
    focused
        .as_deref()
        .is_some_and(|profile| session.core.live_script_self_stop_observed(profile, needle))
}

fn script_hold_timed_out(
    live: &mut LiveScript,
    session: &Session,
    tick: &ScriptTick<'_>,
    hold: &frontend_core::live::PassHold,
) -> Option<String> {
    let message = hold
        .failure_message()
        .expect("timed-out live hold includes its failure")
        .to_owned();
    request_native_failure_capture(live, session, tick.shots, tick.terminal_shot);
    let record = {
        let runner = session.core.live_runner();
        runner.failure_record(&live.name, &message)
    };
    script_gate_failure(live, session, tick, message, record)
}

fn script_soak_branch(
    live: &mut LiveScript,
    session: &Session,
    tick: &ScriptTick<'_>,
) -> Option<Option<String>> {
    let Some(shots) = tick.shots else {
        if live
            .soak_until
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            live.passed = true;
        }
        return Some(None);
    };
    match soak_capture_tick(live, session, shots, tick.terminal_shot) {
        Ok(true) => Some(None),
        Ok(false) => {
            live.passed = true;
            Some(None)
        }
        Err(error) => {
            live.failed = Some(error.clone());
            Some(Some(error))
        }
    }
}

/// Announce the scenario PASS once and, for soak runs, arm the post-pass
/// checkpoint capture. Returns `Some(None)` when the frame is done.
fn script_pass_announce(
    live: &mut LiveScript,
    session: &Session,
    tick: &ScriptTick<'_>,
) -> Option<Option<String>> {
    if live.announced_pass {
        return None;
    }
    emit_script_proof(tick.decision, &live.name, true);
    println!("PASS: live {} {}", live.name, script_live_line(tick));
    live.announced_pass = true;
    if live.soak {
        let base = tick.terminal_shot.unwrap_or(&live.name);
        let label = format!("{base}{SOAK_POSTPASS_SUFFIX}");
        if let Some(shots) = tick.shots {
            super::capture::enqueue_soak_capture(session, shots, &label);
            live.soak_capture = SoakCapture::PostPass {
                label,
                started: None,
            };
            return Some(None);
        }
    }
    None
}

/// Drive the post-PASS outcome: soak captures while `BUDGET_S` holds the
/// window, otherwise latch `passed` for the caller's exit 0.
fn script_pass_settle(
    live: &mut LiveScript,
    session: &Session,
    tick: &ScriptTick<'_>,
) -> Option<String> {
    if live.soak {
        return script_soak_branch(live, session, tick).unwrap_or_default();
    }
    live.passed = true;
    None
}

/// Resolve the PASS hold. `Some(result)` ends the tick with `result`
/// (Core/CleanStop hold, TimedOut failure, or the clean-stop recapture
/// error); `None` continues the frame past the hold.
fn script_pass_gate(
    live: &mut LiveScript,
    session: &Session,
    tick: &ScriptTick<'_>,
    hold: &frontend_core::live::PassHold,
) -> Option<Option<String>> {
    match hold.kind() {
        frontend_core::live::PassHoldKind::Core | frontend_core::live::PassHoldKind::CleanStop => {
            Some(None)
        }
        frontend_core::live::PassHoldKind::TimedOut => {
            Some(script_hold_timed_out(live, session, tick, hold))
        }
        frontend_core::live::PassHoldKind::Release => {
            if hold.clean_stop() {
                if let Err(error) =
                    request_clean_stop_capture(live, session, tick.shots, tick.terminal_shot)
                {
                    live.failed = Some(error.clone());
                    return Some(Some(error));
                }
            }
            None
        }
    }
}

fn script_runner_prelude(
    session: &mut Session,
) -> (
    Option<frontend_core::live::RunnerStatus>,
    Option<String>,
    Option<&'static str>,
) {
    let runner = session.core.live_runner();
    (
        runner.status(),
        runner.evidence_json(),
        runner.terminal_shot(),
    )
}

fn script_passed(
    live: &mut LiveScript,
    session: &mut Session,
    tick: &ScriptTick<'_>,
) -> Option<String> {
    let runner = session.core.live_runner();
    let mut grace = session.live_script_stop_wait_started;
    let wait_script_stop = runner.wait_script_stop();
    let focused = session.focused_name();
    let hold = decision_pass_hold(tick, session, &focused, wait_script_stop, &mut grace);
    session.live_script_stop_wait_started = grace;
    if let Some(result) = script_pass_gate(live, session, tick, &hold) {
        return result;
    }
    if runner.catalog_core_configured() && tick.decision.catalog().is_qualified() {
        request_native_failure_capture(live, session, tick.shots, tick.terminal_shot);
    }
    match hold_script_terminal_shot(
        live,
        session,
        tick.terminal_shot,
        tick.terminal_shot_status,
        tick.shots,
    ) {
        Ok(true) => return None,
        Err(error) => {
            live.failed = Some(error.clone());
            return Some(error);
        }
        Ok(false) => {}
    }
    if let Some(done) = script_pass_announce(live, session, tick) {
        return done;
    }
    script_pass_settle(live, session, tick)
}

fn decision_pass_hold(
    tick: &ScriptTick<'_>,
    session: &Session,
    focused: &Option<String>,
    wait_script_stop: Option<&str>,
    grace: &mut Option<Instant>,
) -> frontend_core::live::PassHold {
    tick.decision.pass_hold(
        wait_script_stop,
        |needle| script_self_stop_observed(session, focused, needle),
        grace,
        tick.now,
    )
}

fn script_failed(
    live: &mut LiveScript,
    session: &mut Session,
    tick: &ScriptTick<'_>,
) -> Option<String> {
    let runner = session.core.live_runner();
    let message = runner
        .failure_message()
        .expect("failed live runner includes its failure message");
    script_gate_failure(live, session, tick, message, script_live_line(tick))
}

/// Preparation can fail before the scenario runner receives its first
/// client tick. Only producer-marked terminal asset failures end the run.
fn script_startup_failure(
    live: &mut LiveScript,
    session: &mut Session,
    tick: &ScriptTick<'_>,
) -> Option<String> {
    let message = session.core.live_terminal_startup_failure()?;
    emit_script_proof(tick.decision, &live.name, false);
    eprintln!(
        "FAIL: live {} {}",
        live.name,
        session
            .core
            .live_runner()
            .failure_record(&live.name, &message)
    );
    live.failed = Some(message.clone());
    Some(message)
}

/// Native-core gate failures: the catalog gate also re-arms the native
/// failure capture. Each failure ends the run through the shared hold/fail
/// tail; `None` means no gate failed and the frame continues.
fn script_gate_checks(
    live: &mut LiveScript,
    session: &mut Session,
    tick: &ScriptTick<'_>,
) -> Option<Option<String>> {
    if let Some(message) = tick.decision.catalog().failure_message().map(str::to_owned) {
        request_native_failure_capture(live, session, tick.shots, tick.terminal_shot);
        let record = session
            .core
            .live_runner()
            .failure_record(&live.name, &message);
        return Some(script_gate_failure(live, session, tick, message, record));
    }
    if let Some(message) = tick.decision.pair().failure_message().map(str::to_owned) {
        return Some(script_gate_failure(
            live,
            session,
            tick,
            message,
            script_live_line(tick),
        ));
    }
    #[cfg(feature = "js")]
    if let Some(message) = tick
        .decision
        .external()
        .failure_message()
        .map(str::to_owned)
    {
        return Some(script_gate_failure(
            live,
            session,
            tick,
            message,
            script_live_line(tick),
        ));
    }
    None
}

#[cfg(feature = "js")]
fn script_external_prelude(session: &mut Session, now: Instant) {
    session
        .core
        .live_runner()
        .note_external_loader_prerequisite();
    session.core.pump_live_external_loader(
        &mut session.scripts,
        &mut session.script_sel,
        &session.statuses,
        now,
    );
}

/// Headed script watch: mirror the shared frontend-core runner each frame.
/// PASS prints the JSON evidence record and latches `passed` (the caller
/// exits 0); FAIL prints the record and returns the message (exit 1).
/// When the runner armed a terminal shot, either outcome holds until the
/// capture writes (or [`TERMINAL_SHOT_DRAIN`] lapses).
pub(super) fn live_script_tick(
    live: &mut LiveScript,
    session: &mut Session,
    terminal_shot_status: &ShotStatus,
    shots: Option<&Mutex<ShotState>>,
) -> Option<String> {
    if live.passed || live.failed.is_some() {
        return None;
    }
    let now = Instant::now();
    #[cfg(feature = "js")]
    script_external_prelude(session, now);
    let (status, evidence, terminal_shot) = script_runner_prelude(session);

    #[cfg(feature = "js")]
    pump_external_loader(session, shots)?;
    let decision = session
        .core
        .live_runner()
        .watch_decision(live.core_deadline, now);
    let tick = ScriptTick {
        decision: &decision,
        evidence: &evidence,
        terminal_shot,
        terminal_shot_status,
        shots,
        now,
    };

    if let Some(message) = script_startup_failure(live, session, &tick) {
        return Some(message);
    }

    if let Some(result) = script_gate_checks(live, session, &tick) {
        return result;
    }

    match status {
        Some(frontend_core::live::RunnerStatus::Passed) => script_passed(live, session, &tick),
        Some(frontend_core::live::RunnerStatus::Failed) => script_failed(live, session, &tick),
        Some(
            frontend_core::live::RunnerStatus::Seeding
            | frontend_core::live::RunnerStatus::Retiring,
        ) => None,
        Some(frontend_core::live::RunnerStatus::Running { step, total }) => {
            script_running_step(live, step, total);
            None
        }
        None => None,
    }
}
