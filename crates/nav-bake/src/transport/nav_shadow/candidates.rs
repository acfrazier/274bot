//! Placed OPLOC1 candidate runs and their comparison against the bake.

use super::*;

impl NavShadow {
    /// Run one placed OPLOC1 entry and compare its projected candidates with the bake.
    pub(in crate::transport) fn run_candidate(
        &mut self,
        candidate: CandidateEntry<'_>,
        collision: &WorldCollision,
        observable: &super::super::ObservableGates,
    ) {
        let started = Instant::now();
        self.run_candidate_inner(candidate, collision, observable);
        self.record_stage_elapsed(started);
    }

    pub(super) fn run_candidate_inner(
        &mut self,
        candidate: CandidateEntry<'_>,
        collision: &WorldCollision,
        observable: &super::super::ObservableGates,
    ) {
        let CandidateEntry {
            loc_type,
            placement,
            role_name,
            stand,
            stage_owned,
            legacy_handler,
            ..
        } = candidate;
        let Some(placed_id) = self
            .world
            .placements(loc_type)
            .iter()
            .find(|world_placement| world_placement.placement == *placement)
            .map(|world_placement| world_placement.placed_id)
        else {
            return;
        };
        let script_id = self.program.trigger("OPLOC1").and_then(|trigger| {
            let category = self
                .program
                .packs
                .locs
                .get(&LocTypeId(loc_type))
                .and_then(|config| config.category);
            self.program.lookup(trigger, Some(loc_type), category)
        });
        let script = script_id.and_then(|id| self.program.script(id));
        let mut entry_report = EntryReport {
            loc_type,
            placed_id: placed_id.0,
            handler_script: script_id.map(|id| id.0),
            handler_name: script.map(|script| script.name.to_string()),
            handler_source: script.map(|script| script.source.to_string()),
            role: role_name.to_owned(),
            placement: Some(placement_summary(placement)),
            stand: stand.map(tile_summary),
            stage_owned,
            legacy_handler: legacy_handler.to_owned(),
            execution: empty_execution("missing OPLOC1 handler"),
        };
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
        entry.stand = stand.map(|tile| Coord::new(tile.x, tile.level, tile.z));
        self.report.machine_entries += 1;
        let run_started = Instant::now();
        let machine = Machine::new(&self.program, self.profile, &self.world);
        let run = machine.run(entry, View::NAV, rs2vm::machine::Limits::default());
        let elapsed_ns = run_started.elapsed().as_nanos();
        match run {
            Err(failure) => {
                entry_report.execution.status = format!("entry failure: {failure}");
                entry_report.execution.elapsed_ns = elapsed_ns;
                let value = failure.count;
                match failure.bound {
                    "paths" => {
                        entry_report.execution.paths = value;
                        self.peaks
                            .paths
                            .push(entry_measurement(&entry_report, value, true));
                    }
                    "instructions" => {
                        entry_report.execution.instructions = value;
                        self.peaks
                            .instructions
                            .push(entry_measurement(&entry_report, value, true));
                    }
                    "bytes" => {
                        entry_report.execution.bytes = value;
                        self.peaks
                            .bytes
                            .push(entry_measurement(&entry_report, value, true));
                    }
                    _ => {}
                }
            }
            Ok(run) => {
                self.peaks
                    .paths
                    .push(entry_measurement(&entry_report, run.stats.paths, false));
                self.peaks.instructions.push(entry_measurement(
                    &entry_report,
                    run.stats.instructions,
                    false,
                ));
                self.peaks
                    .bytes
                    .push(entry_measurement(&entry_report, run.stats.bytes, false));
                let transfer = transfer_summary(run.transfers);
                let assertions = transfer_assertions(&run);
                let candidates = self.candidates(
                    &run,
                    candidate,
                    placed_id,
                    collision,
                    observable,
                    script_source,
                );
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
                        .map(|(i, path)| path_summary(i, path, &run, &self.program))
                        .collect(),
                    candidates,
                };
            }
        }
        self.report.entries.push(entry_report);
    }

    pub(super) fn candidates(
        &mut self,
        run: &Run,
        candidate: CandidateEntry<'_>,
        placed_id: PlacedId,
        collision: &WorldCollision,
        observable: &super::super::ObservableGates,
        handler_source: &str,
    ) -> Vec<CandidateSummary> {
        let CandidateEntry {
            loc_type,
            placement,
            role_name,
            direction,
            stand,
            stage_owned,
            ..
        } = candidate;
        let at = WorldTile {
            x: placement.x,
            z: placement.z,
            level: placement.level,
        };
        let angle_dir = door_dir(placement.angle);
        let expected_wall_landing = match (role_name, direction, angle_dir) {
            ("wall", Some(direction), Some(angle_dir)) => {
                straight_door_landing(at, angle_dir, direction, collision)
            }
            _ => None,
        };
        let ladder_ticks = extra_ticks("ladder_cellar").and_then(edge_ticks);
        let mut projected_edges = Vec::new();
        let mut results = Vec::with_capacity(run.paths.len());
        for (index, path) in run.paths.iter().enumerate() {
            let landing = candidate_landing(path, role_name, at, stand);
            let mut row = CandidateSummary {
                path: index,
                landing: landing.map(|(tile, _)| tile_summary(tile)),
                covered: false,
                selected: is_selected(run, path, &self.program, &self.worn_slots, observable),
                conditions: Vec::new(),
                ticks: None,
                edge: None,
                rejection: None,
                blocked_by: Vec::new(),
                last_move: last_move_source(path, &self.program),
                world_reads_after_suspend: path.world_reads_after_suspend,
                members_allocation: false,
                members_sources: Vec::new(),
            };
            let Some((landing, delta)) = landing else {
                row.rejection = Some(landing_rejection(path));
                results.push(row);
                continue;
            };
            if !path_effects_admitted(path) {
                row.rejection = Some("movement path violates the effect rule".to_owned());
                results.push(row);
                continue;
            }
            if landing
                == stand.unwrap_or(WorldTile {
                    x: i32::MIN,
                    z: i32::MIN,
                    level: i32::MIN,
                })
            {
                row.rejection = Some("landing is the stand".to_owned());
                results.push(row);
                continue;
            }
            let expected = match role_name {
                "wall" => expected_wall_landing,
                "ladder" => in_world_box(&landing).then_some(landing),
                _ => None,
            };
            if expected != Some(landing) {
                row.rejection =
                    Some("landing does not satisfy the role's consumer rule".to_owned());
                results.push(row);
                continue;
            }
            let same = |rival: &PathResult| {
                candidate_landing(rival, role_name, at, stand)
                    .is_some_and(|(other, _)| other == landing)
                    && path_effects_admitted(rival)
            };
            row.covered = run.covered(index, same);
            if !row.covered {
                let rivals = run.rivals(&path.conds);
                for (rival_index, rival) in run.paths.iter().enumerate() {
                    if rivals
                        .iter()
                        .any(|candidate| std::ptr::eq(*candidate, rival))
                        && !same(rival)
                    {
                        row.blocked_by.push(RivalSummary {
                            path: rival_index,
                            end: format!("{:?}", rival.end),
                            site: site_summary(rival.at, &self.program),
                        });
                    }
                }
                row.rejection =
                    Some("an overlapping rival does not preserve this landing".to_owned());
                results.push(row);
                continue;
            }
            let generalized = run.generalise(index, same, |condition| {
                condition_order(run, condition, &self.program, &self.worn_slots, observable)
            });
            row.conditions = generalized
                .iter()
                .map(|condition| condition_summary(condition, run, &self.program))
                .collect();
            row.ticks = Some(
                run.rivals(&generalized)
                    .iter()
                    .fold([path.ticks.min, path.ticks.max], |range, rival| {
                        [range[0].min(rival.ticks.min), range[1].max(rival.ticks.max)]
                    }),
            );
            if !row.selected {
                row.rejection =
                    Some("candidate is not selected by the legacy threshold rule".to_owned());
                results.push(row);
                continue;
            }
            let mut needs = Needs::default();
            let mut fields_complete = true;
            for condition in &generalized {
                match condition_needs(run, condition, &self.program, &self.worn_slots, observable) {
                    Some(mut condition_needs) => needs.merge(std::mem::take(&mut condition_needs)),
                    None => {
                        fields_complete = false;
                        row.rejection = Some(format!(
                            "condition has no consumer field: {:?} at {}",
                            condition.pred,
                            self.program.format_site(condition.site)
                        ));
                        break;
                    }
                }
            }
            if !fields_complete {
                results.push(row);
                continue;
            }
            let member_sources = members_sources(run, &generalized, &self.program);
            row.members_allocation = member_sources
                .iter()
                .any(|source| source.starts_with("allocation: "));
            row.members_sources = member_sources;
            let kind = if role_name == "wall" {
                TransportKind::Door
            } else {
                TransportKind::Ladder
            };
            let mut edge = gated_edge(kind, loc_type, at, landing, needs.clone());
            if let Some(direction) = direction {
                edge.dir = Some(direction);
                edge.open_loc_id = opened_type(&path.effects, LocObj::Placed(placed_id), loc_type);
            } else {
                let relative_safe =
                    delta.is_some() && needs == Needs::default() && relative_effects_safe(path);
                if relative_safe {
                    edge.player_delta = delta;
                }
                let Some(ticks) = ladder_ticks else {
                    row.rejection = Some("ladder price is unavailable".to_owned());
                    results.push(row);
                    continue;
                };
                edge.ticks = ticks;
            }
            let mut admitted_graph = nav_planner::transport::TransportGraphBuilder::default();
            let mut admission_audit = super::super::VarpGateAudit::default();
            if !observable.admit_edge(&mut admitted_graph, edge, &mut admission_audit) {
                row.rejection = Some("observable-gate consumer refused the edge".to_owned());
                results.push(row);
                continue;
            }
            let Some(edge) = admitted_graph.edges.pop() else {
                row.rejection = Some("consumer admitted no graph edge".to_owned());
                results.push(row);
                continue;
            };
            row.edge = Some(edge_summary(&edge));
            projected_edges.push((index, edge));
            results.push(row);
        }
        if stage_owned {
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

    pub(super) fn compare_stand_edges(
        &mut self,
        candidate: CandidateEntry<'_>,
        placed_id: PlacedId,
        candidates: &[(usize, TransportEdge)],
        results: &[CandidateSummary],
        handler_source: &str,
    ) {
        let CandidateEntry {
            loc_type,
            stand,
            direction,
            baseline,
            ..
        } = candidate;
        let mut relevant: Vec<&TransportEdge> = baseline
            .iter()
            .filter(|edge| {
                edge.loc_id == loc_type
                    && edge.option == 1
                    && edge.takeoff.is_none()
                    && edge.dir == direction
                    && matches!(edge.kind, TransportKind::Door | TransportKind::Ladder)
            })
            .collect();
        for (path, candidate) in candidates {
            let candidate_row = results.iter().find(|row| row.path == *path);
            let candidate_summary = edge_summary(candidate);
            let same = relevant
                .iter()
                .position(|edge| edge_identity_eq(edge, candidate));
            let baseline_edge = same.map(|index| relevant.remove(index));
            let baseline_summary = baseline_edge.map(edge_summary);
            let status = match baseline_summary.as_ref() {
                Some(summary) if summary == &candidate_summary => "unchanged",
                Some(_) => "changed",
                None => "added",
            };
            self.report.diffs.push(EdgeDiff {
                status: status.to_owned(),
                changed_fields: baseline_summary.as_ref().map_or_else(Vec::new, |summary| {
                    edge_changed_fields(summary, &candidate_summary)
                }),
                baseline: baseline_summary,
                candidate: Some(candidate_summary),
                loc_type,
                placed_id: placed_id.0,
                stand: stand.map(tile_summary),
                handler_source: Some(handler_source.to_owned()),
                last_move: candidate_row.and_then(|row| row.last_move.clone()),
                blocked_by: candidate_row.map_or_else(Vec::new, |row| row.blocked_by.clone()),
                world_reads_after_suspend: candidate_row
                    .map_or(0, |row| row.world_reads_after_suspend),
                members_allocation: candidate_row.is_some_and(|row| row.members_allocation),
                members_sources: candidate_row
                    .map_or_else(Vec::new, |row| row.members_sources.clone()),
            });
        }
        let mut blocked_by = Vec::new();
        for row in results {
            for rival in &row.blocked_by {
                if !blocked_by
                    .iter()
                    .any(|seen: &RivalSummary| seen.path == rival.path)
                {
                    blocked_by.push(rival.clone());
                }
            }
        }
        let world_reads_after_suspend = results
            .iter()
            .map(|row| row.world_reads_after_suspend)
            .max()
            .unwrap_or(0);
        let last_move = results
            .iter()
            .find(|row| !row.blocked_by.is_empty())
            .and_then(|row| row.last_move.clone());
        for edge in relevant {
            self.report.diffs.push(EdgeDiff {
                status: "removed".to_owned(),
                baseline: Some(edge_summary(edge)),
                candidate: None,
                changed_fields: Vec::new(),
                loc_type,
                placed_id: placed_id.0,
                stand: stand.map(tile_summary),
                handler_source: Some(handler_source.to_owned()),
                last_move: last_move.clone(),
                blocked_by: blocked_by.clone(),
                world_reads_after_suspend,
                members_allocation: false,
                members_sources: Vec::new(),
            });
        }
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
