//! Placed OPLOC1 candidate runs and their comparison against the bake.

mod diff;
mod entry;
mod project;

use std::time::Instant;

use crate::transport::ObservableGates;
use nav_planner::collision::WorldCollision;
use rs2vm::machine::{Entry, Run};
use rs2vm::world::{LocObj, PlacedId};
use rs2vm::Coord;

use super::*;

/// Admission gates a candidate run is projected through.
#[derive(Clone, Copy)]
pub(super) struct Gates<'a> {
    /// Collision view used for wall landings.
    pub(super) collision: &'a WorldCollision,
    /// Observable-gate consumer that admits projected edges.
    pub(super) observable: &'a ObservableGates,
}

impl NavShadow {
    /// Run one placed OPLOC1 entry and compare its projected candidates with the bake.
    pub(in crate::transport) fn run_candidate(
        &mut self,
        candidate: CandidateEntry<'_>,
        collision: &WorldCollision,
        observable: &ObservableGates,
    ) {
        let started = Instant::now();
        self.run_candidate_inner(candidate, collision, observable);
        self.record_stage_elapsed(started);
    }

    pub(super) fn run_candidate_inner(
        &mut self,
        candidate: CandidateEntry<'_>,
        collision: &WorldCollision,
        observable: &ObservableGates,
    ) {
        let gates = Gates {
            collision,
            observable,
        };
        let Some(placed_id) = self.world_placed_id(candidate.loc_type, candidate.placement) else {
            return;
        };
        let script_id = self.oploc1_script(candidate.loc_type);
        let mut entry_report = self.entry_report(candidate, placed_id, script_id);
        let Some(script_id) = script_id else {
            self.report.entries.push(entry_report);
            return;
        };
        let Some(script_source) = entry_report.handler_source.as_deref() else {
            "lookup returned a missing script".clone_into(&mut entry_report.execution.status);
            self.report.entries.push(entry_report);
            return;
        };
        let mut entry = Entry::new(script_id);
        entry.active_loc = Some(LocObj::Placed(placed_id));
        entry.stand = candidate
            .stand
            .map(|tile| Coord::new(tile.x, tile.level, tile.z));
        self.report.machine_entries += 1;
        let (run, elapsed_ns) = self.run_entry(entry);
        match run {
            Err(failure) => self.record_failure_peaks(&mut entry_report, failure, elapsed_ns),
            Ok(run) => {
                self.record_ok_peaks(
                    &entry_report,
                    run.stats.paths,
                    run.stats.instructions,
                    run.stats.bytes,
                );
                entry_report.execution = self.completed_execution(
                    &run,
                    candidate,
                    placed_id,
                    gates,
                    script_source,
                    elapsed_ns,
                );
            }
        }
        self.report.entries.push(entry_report);
    }

    /// Build the execution report of a completed run and its candidate rows.
    fn completed_execution(
        &mut self,
        run: &Run,
        candidate: CandidateEntry<'_>,
        placed_id: PlacedId,
        gates: Gates<'_>,
        handler_source: &str,
        elapsed_ns: u128,
    ) -> ExecutionReport {
        let transfer = transfer_summary(run.transfers);
        let assertions = transfer_assertions(run);
        let candidates = self.candidates(run, candidate, placed_id, gates, handler_source);
        ExecutionReport {
            status: if assertions.all_hold {
                "completed".to_owned()
            } else {
                "transfer assertion failed".to_owned()
            },
            elapsed_ns,
            paths: run.stats.paths,
            instructions: run.stats.instructions,
            bytes: run.stats.bytes,
            transfer_audit: Some(transfer),
            transfer_assertions: Some(assertions),
            path_results: run
                .paths
                .iter()
                .enumerate()
                .map(|(i, path)| path_summary(i, path, run, &self.program))
                .collect(),
            candidates,
        }
    }

    /// Project every path of a completed run and compare stage-owned edges with the bake.
    pub(super) fn candidates(
        &mut self,
        run: &Run,
        candidate: CandidateEntry<'_>,
        placed_id: PlacedId,
        gates: Gates<'_>,
        handler_source: &str,
    ) -> Vec<CandidateSummary> {
        let frame = project::Frame::new(
            run,
            candidate,
            placed_id,
            gates,
            &self.program,
            &self.worn_slots,
        );
        let mut projected_edges = Vec::new();
        let mut results = Vec::with_capacity(run.paths.len());
        for (index, path) in run.paths.iter().enumerate() {
            let (row, edge) = frame.project(index, path);
            projected_edges.extend(edge.map(|edge| (index, edge)));
            results.push(row);
        }
        if candidate.stage_owned {
            self.compare_stand_edges(
                candidate,
                placed_id,
                &projected_edges,
                &results,
                handler_source,
            );
        }
        results
    }

    pub(super) fn record_stage_elapsed(&mut self, started: Instant) {
        self.report.stage_elapsed_ns += started.elapsed().as_nanos();
    }

    pub(in crate::transport) fn finish(mut self) -> Result<String, serde_json::Error> {
        let finalization_started = Instant::now();
        self.report.limits = LimitSummary {
            paths: bound_summary(self.peaks.paths),
            instructions: bound_summary(self.peaks.instructions),
            bytes: bound_summary(self.peaks.bytes),
        };
        self.report.stage_elapsed_ns += finalization_started.elapsed().as_nanos();
        serde_json::to_string_pretty(&self.report)
    }
}
