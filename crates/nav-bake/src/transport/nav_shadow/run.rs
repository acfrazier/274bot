//! Auxiliary procedure and scripted-door runs, and the stage run driver.

use std::path::Path;
use std::time::Instant;

use crate::transport::stage_doors::worn_slot_facts;
use crate::transport::{dir_delta, door_dir, opposite};
use client_adapter::dash3d::LocShape;
use nav_planner::collision::WorldCollision;
use rs2vm::machine::{Entry, Machine, Run, View};

use super::*;

impl NavShadow {
    pub(in crate::transport) fn new(
        program: Program,
        world: NavWorld,
        profile: EngineProfile,
        revision: u16,
        content_root: &Path,
    ) -> Self {
        let setup_started = Instant::now();
        let objects = super::super::obj_ids_by_name(content_root);
        let constants = super::super::script_constants(content_root);
        let worn_slots = worn_slot_facts(content_root, &objects, &constants);
        let report = NavShadowReport {
            schema: 1,
            revision,
            world: WorldSummary {
                mapsquares: world.mapsquare_count(),
                zones: world.zone_count(),
                active_placements: world.placed_count(),
            },
            machine_entries: 0,
            stage_elapsed_ns: 0,
            entries: Vec::new(),
            diffs: Vec::new(),
            limits: LimitSummary {
                paths: BoundSummary::default(),
                instructions: BoundSummary::default(),
                bytes: BoundSummary::default(),
            },
        };
        let mut shadow = Self {
            program,
            world,
            profile,
            worn_slots,
            report,
            peaks: RunPeaks::default(),
        };
        shadow.record_stage_elapsed(setup_started);
        shadow
    }

    /// Run the procedure and scripted-door entries that have no legacy stage edge owner.
    pub(in crate::transport) fn run_auxiliary_entries(
        &mut self,
        content_root: &Path,
        collision: &WorldCollision,
        observable: &super::super::ObservableGates,
    ) {
        let started = Instant::now();
        self.run_climb_helper();
        let ids = super::super::loc_ids_by_name(content_root);
        for name in MACHINE_ONLY_SCRIPTED_DOOR_NAMES {
            let Some(loc_type) = ids
                .iter()
                .find_map(|(candidate, id)| candidate.eq_ignore_ascii_case(name).then_some(*id))
            else {
                continue;
            };
            let placements: Vec<Placement> = self
                .world
                .placements(loc_type)
                .iter()
                .map(|world_placement| world_placement.placement)
                .collect();
            for placement in placements {
                match placement.shape {
                    LocShape::WALL_STRAIGHT => {
                        self.wall_entries(loc_type, &placement, collision, observable);
                    }
                    LocShape::CENTREPIECE_STRAIGHT | LocShape::CENTREPIECE_DIAGONAL
                        if !self.has_entry(loc_type, &placement, None) =>
                    {
                        self.run_candidate_inner(
                            CandidateEntry {
                                loc_type,
                                placement: &placement,
                                role_name: "ladder",
                                direction: None,
                                stand: None,
                                stage_owned: false,
                                legacy_handler: "machine-only scripted-door entry",
                                baseline: &[],
                            },
                            collision,
                            observable,
                        );
                    }
                    _ => {}
                }
            }
        }
        self.record_stage_elapsed(started);
    }

    /// The two sides of a placed wall: each direction the wall is crossed from its stand.
    fn wall_entries(
        &mut self,
        loc_type: i32,
        placement: &Placement,
        collision: &WorldCollision,
        observable: &super::super::ObservableGates,
    ) {
        let at = WorldTile {
            x: placement.x,
            z: placement.z,
            level: placement.level,
        };
        let Some(angle_dir) = door_dir(placement.angle) else {
            return;
        };
        for direction in [angle_dir, opposite(angle_dir)] {
            let stand = if direction == angle_dir {
                at
            } else {
                let (dx, dz) = dir_delta(angle_dir);
                WorldTile {
                    x: at.x + dx,
                    z: at.z + dz,
                    level: at.level,
                }
            };
            if !self.has_entry(loc_type, placement, Some(stand)) {
                self.run_candidate_inner(
                    CandidateEntry {
                        loc_type,
                        placement,
                        role_name: "wall",
                        direction: Some(direction),
                        stand: Some(stand),
                        stage_owned: false,
                        legacy_handler: "machine-only scripted-door entry",
                        baseline: &[],
                    },
                    collision,
                    observable,
                );
            }
        }
    }

    pub(super) fn has_entry(
        &self,
        loc_type: i32,
        placement: &Placement,
        stand: Option<WorldTile>,
    ) -> bool {
        let Some(placed_id) = self
            .world
            .placements(loc_type)
            .iter()
            .find(|world_placement| world_placement.placement == *placement)
            .map(|world_placement| world_placement.placed_id.0)
        else {
            return false;
        };
        let stand = stand.map(tile_summary);
        self.report.entries.iter().any(|entry| {
            entry.loc_type == loc_type && entry.placed_id == placed_id && entry.stand == stand
        })
    }

    pub(super) fn run_climb_helper(&mut self) {
        let script_id = self
            .program
            .scripts
            .values()
            .find(|script| script.name.eq_ignore_ascii_case("[proc,climb_ladder]"))
            .map(|script| script.id);
        let Some(script_id) = script_id else {
            self.missing_climb_entry(None, "script not found");
            return;
        };
        let Some(script) = self.program.script(script_id) else {
            self.missing_climb_entry(Some(script_id.0), "script id missing");
            return;
        };
        let mut entry_report = EntryReport {
            loc_type: -1,
            placed_id: 0,
            handler_script: Some(script_id.0),
            handler_name: Some(script.name.to_string()),
            handler_source: Some(script.source.to_string()),
            role: "procedure".to_owned(),
            placement: None,
            stand: None,
            stage_owned: false,
            legacy_handler: "machine-only [proc,climb_ladder] entry".to_owned(),
            execution: empty_execution("not run"),
        };
        self.report.machine_entries += 1;
        let started = Instant::now();
        let run = Machine::new(&self.program, self.profile, &self.world).run(
            Entry::new(script_id),
            View::NAV,
            rs2vm::machine::Limits::default(),
        );
        let elapsed_ns = started.elapsed().as_nanos();
        match run {
            Err(failure) => self.record_failure_peaks(&mut entry_report, failure, elapsed_ns),
            Ok(run) => self.record_completed(&mut entry_report, run, elapsed_ns),
        }
        self.report.entries.push(entry_report);
    }

    /// Record the `[proc,climb_ladder]` entry that could not be run.
    fn missing_climb_entry(&mut self, handler_script: Option<u32>, status: &str) {
        self.report.entries.push(EntryReport {
            loc_type: -1,
            placed_id: 0,
            handler_script,
            handler_name: Some("climb_ladder".to_owned()),
            handler_source: None,
            role: "procedure".to_owned(),
            placement: None,
            stand: None,
            stage_owned: false,
            legacy_handler: "machine-only [proc,climb_ladder] entry".to_owned(),
            execution: empty_execution(status),
        });
    }

    /// Count a completed run's path, instruction and byte peaks.
    pub(super) fn record_ok_peaks(
        &mut self,
        entry_report: &EntryReport,
        paths: u64,
        instructions: u64,
        bytes: u64,
    ) {
        self.peaks
            .paths
            .push(entry_measurement(entry_report, paths, false));
        self.peaks
            .instructions
            .push(entry_measurement(entry_report, instructions, false));
        self.peaks
            .bytes
            .push(entry_measurement(entry_report, bytes, false));
    }

    /// Record a run that stopped at a bound: its status, time and the bound reached.
    pub(super) fn record_failure_peaks(
        &mut self,
        entry_report: &mut EntryReport,
        failure: rs2vm::machine::EntryFailure,
        elapsed_ns: u128,
    ) {
        entry_report.execution.status = format!("entry failure: {failure}");
        entry_report.execution.elapsed_ns = elapsed_ns;
        let value = failure.count;
        match failure.bound {
            "paths" => {
                entry_report.execution.paths = value;
                self.peaks
                    .paths
                    .push(entry_measurement(entry_report, value, true));
            }
            "instructions" => {
                entry_report.execution.instructions = value;
                self.peaks
                    .instructions
                    .push(entry_measurement(entry_report, value, true));
            }
            "bytes" => {
                entry_report.execution.bytes = value;
                self.peaks
                    .bytes
                    .push(entry_measurement(entry_report, value, true));
            }
            _ => {}
        }
    }

    /// Record a completed run: its peaks, then its execution summary.
    pub(super) fn record_completed(
        &mut self,
        entry_report: &mut EntryReport,
        run: Run,
        elapsed_ns: u128,
    ) {
        self.record_ok_peaks(
            entry_report,
            run.stats.paths,
            run.stats.instructions,
            run.stats.bytes,
        );
        let transfer = transfer_summary(run.transfers);
        let assertions = transfer_assertions(&run);
        entry_report.execution = ExecutionReport {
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
                .map(|(index, path)| path_summary(index, path, &run, &self.program))
                .collect(),
            candidates: Vec::new(),
        };
    }
}
