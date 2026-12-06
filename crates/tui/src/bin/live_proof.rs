//! `--live` proof lines: PASS/FAIL text, timing records and witness lines.

use super::*;

/// One machine-readable `--live` proof line. PASS stays on stdout for
/// harness scrapers; FAIL stays on stderr and still exits 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProofLine {
    Stdout(String),
    Stderr(String),
}

impl ProofLine {
    pub(super) fn write(&self) {
        match self {
            Self::Stdout(line) => println!("{line}"),
            Self::Stderr(line) => eprintln!("{line}"),
        }
    }
}

pub(super) fn write_proof_lines(lines: &[ProofLine]) {
    for line in lines {
        line.write();
    }
}

pub(super) fn live_timing_record(
    name: &str,
    timing: frontend_core::live::LiveTimingView,
) -> String {
    let millis = |duration: Duration| duration.as_millis().min(u128::from(u64::MAX)) as u64;
    let receipt = serde_json::json!({
        "setup_elapsed_ms": millis(timing.setup_elapsed()),
        "script_elapsed_ms": timing.script_elapsed().map(millis),
    });
    format!("LIVE_TIMING: script_{name} {receipt}")
}

/// Proof text and exit for one `--live` poll. `announced_pass` is the
/// caller's latch so a `BUDGET_S` soak does not reprint PASS.
pub(super) struct LiveProofRequest<'a> {
    pub(super) name: &'a str,
    pub(super) status: Option<frontend_core::live::RunnerStatus>,
    pub(super) evidence: &'a str,
    pub(super) failure: Option<&'a str>,
    pub(super) soaking: bool,
    pub(super) announced_pass: bool,
}

pub(super) fn live_proof(request: LiveProofRequest<'_>) -> (Option<i32>, Vec<ProofLine>, bool) {
    match request.status {
        Some(frontend_core::live::RunnerStatus::Passed) => {
            let mut lines = Vec::new();
            let announced = if request.announced_pass {
                true
            } else {
                lines.push(ProofLine::Stdout(format!(
                    "PASS: live {} {}",
                    request.name, request.evidence
                )));
                true
            };
            if request.soaking {
                (None, lines, announced)
            } else {
                (Some(0), lines, announced)
            }
        }
        Some(frontend_core::live::RunnerStatus::Failed) => {
            let message = request
                .failure
                .expect("failed runner exposes its failure reason");
            (
                Some(1),
                vec![
                    ProofLine::Stderr(format!("FAIL: live {} {}", request.name, request.evidence)),
                    ProofLine::Stderr(format!("FAIL: {message}")),
                ],
                request.announced_pass,
            )
        }
        _ => (None, Vec::new(), request.announced_pass),
    }
}

pub(super) fn witness_lines(
    decision: &frontend_core::live::WatchDecision,
    name: &str,
    ok: bool,
) -> Vec<ProofLine> {
    let mut lines = Vec::new();
    decision.for_each_record(|tag, witness| {
        let line = format!("{tag}: script_{name} {witness}");
        lines.push(if ok {
            ProofLine::Stdout(line)
        } else {
            ProofLine::Stderr(line)
        });
    });
    lines
}

pub(super) fn live_proof_witnesses(
    code: Option<i32>,
    announce: bool,
    decision: &frontend_core::live::WatchDecision,
    name: &str,
) -> Vec<ProofLine> {
    match code {
        Some(1) => witness_lines(decision, name, false),
        _ if announce => witness_lines(decision, name, true),
        _ => Vec::new(),
    }
}

pub(super) fn live_setup_expired(
    name: &str,
    timing: Option<frontend_core::live::LiveTimingView>,
) -> (Option<i32>, Vec<ProofLine>) {
    let mut lines = Vec::new();
    if let Some(timing) = timing {
        lines.push(ProofLine::Stderr(live_timing_record(name, timing)));
    }
    lines.push(ProofLine::Stderr(format!(
        "FAIL: live {name} setup: paired fixture did not reach successful relog and scene readiness before its bounded pre-Start deadline"
    )));
    (Some(1), lines)
}
