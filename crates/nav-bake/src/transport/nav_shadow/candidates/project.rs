//! Projection of one candidate run path onto an admitted transport edge.

use crate::transport::stage_doors::{gated_edge, Needs};
use crate::transport::{
    door_dir, edge_ticks, extra_ticks, in_world_box, straight_door_landing, VarpGateAudit,
};
use nav_planner::transport::TransportKind;
use rs2vm::machine::{Cond, PathResult};

use super::*;

/// One path's summary row and the edge it projects, when admitted.
pub(super) type Projection = (CandidateSummary, Option<TransportEdge>);

/// Per-run inputs shared by every path projection of one placed entry.
pub(super) struct Frame<'a> {
    run: &'a Run,
    candidate: CandidateEntry<'a>,
    placed_id: PlacedId,
    gates: Gates<'a>,
    program: &'a Program,
    worn_slots: &'a HashMap<i32, i32>,
    at: WorldTile,
    expected_wall_landing: Option<WorldTile>,
    ladder_ticks: Option<i32>,
}

impl<'a> Frame<'a> {
    pub(super) fn new(
        run: &'a Run,
        candidate: CandidateEntry<'a>,
        placed_id: PlacedId,
        gates: Gates<'a>,
        program: &'a Program,
        worn_slots: &'a HashMap<i32, i32>,
    ) -> Self {
        let placement = candidate.placement;
        let at = WorldTile {
            x: placement.x,
            z: placement.z,
            level: placement.level,
        };
        let expected_wall_landing = match (
            candidate.role_name,
            candidate.direction,
            door_dir(placement.angle),
        ) {
            ("wall", Some(direction), Some(angle_dir)) => {
                straight_door_landing(at, angle_dir, direction, gates.collision)
            }
            _ => None,
        };
        Self {
            run,
            candidate,
            placed_id,
            gates,
            program,
            worn_slots,
            at,
            expected_wall_landing,
            ladder_ticks: extra_ticks("ladder_cellar").and_then(edge_ticks),
        }
    }

    /// Project one path: its summary row, and the admitted edge when it has one.
    pub(super) fn project(&self, index: usize, path: &PathResult) -> Projection {
        let landing = candidate_landing(
            path,
            self.candidate.role_name,
            self.at,
            self.candidate.stand,
        );
        let mut row = CandidateSummary {
            path: index,
            landing: landing.map(|(tile, _)| tile_summary(tile)),
            covered: false,
            selected: is_selected(
                self.run,
                path,
                self.program,
                self.worn_slots,
                self.gates.observable,
            ),
            conditions: Vec::new(),
            ticks: None,
            edge: None,
            rejection: None,
            blocked_by: Vec::new(),
            last_move: last_move_source(path, self.program),
            world_reads_after_suspend: path.world_reads_after_suspend,
            members_allocation: false,
            members_sources: Vec::new(),
        };
        match self.admit(index, path, landing, &mut row) {
            Ok(edge) => (row, Some(edge)),
            Err(reason) => {
                row.rejection = Some(reason);
                (row, None)
            }
        }
    }

    /// The landing must be a real move, off the stand, and fixed by the role's consumer rule.
    fn landing_gate(&self, path: &PathResult, landing: WorldTile) -> Result<(), String> {
        if !path_effects_admitted(path) {
            return Err("movement path violates the effect rule".to_owned());
        }
        if landing
            == self.candidate.stand.unwrap_or(WorldTile {
                x: i32::MIN,
                z: i32::MIN,
                level: i32::MIN,
            })
        {
            return Err("landing is the stand".to_owned());
        }
        let expected = match self.candidate.role_name {
            "wall" => self.expected_wall_landing,
            "ladder" => in_world_box(&landing).then_some(landing),
            _ => None,
        };
        if expected != Some(landing) {
            return Err("landing does not satisfy the role's consumer rule".to_owned());
        }
        Ok(())
    }

    /// Whether a rival path admits the same landing with the same effects.
    fn same_landing(&self, rival: &PathResult, landing: WorldTile) -> bool {
        candidate_landing(
            rival,
            self.candidate.role_name,
            self.at,
            self.candidate.stand,
        )
        .is_some_and(|(other, _)| other == landing)
            && path_effects_admitted(rival)
    }

    /// Run the landing, rival, condition and selection gates, then project the edge.
    fn admit(
        &self,
        index: usize,
        path: &PathResult,
        landing: Option<(WorldTile, Option<WorldTile>)>,
        row: &mut CandidateSummary,
    ) -> Result<TransportEdge, String> {
        let Some((landing, delta)) = landing else {
            return Err(landing_rejection(path));
        };
        self.landing_gate(path, landing)?;
        let same = |rival: &PathResult| self.same_landing(rival, landing);
        row.covered = self.run.covered(index, same);
        if !row.covered {
            row.blocked_by = self.blocking_rivals(path, same);
            return Err("an overlapping rival does not preserve this landing".to_owned());
        }
        let generalized = self.generalise_conditions(index, path, same, row);
        if !row.selected {
            return Err("candidate is not selected by the legacy threshold rule".to_owned());
        }
        let needs = self.needs(&generalized)?;
        self.record_members(&generalized, row);
        self.project_edge(path, landing, delta, needs, row)
    }

    /// Generalise the covered landing's conditions and record them and the tick range on the row.
    fn generalise_conditions(
        &self,
        index: usize,
        path: &PathResult,
        same: impl Fn(&PathResult) -> bool,
        row: &mut CandidateSummary,
    ) -> Vec<Cond> {
        let generalized = self.run.generalise(index, same, |condition| {
            condition_order(
                self.run,
                condition,
                self.program,
                self.worn_slots,
                self.gates.observable,
            )
        });
        row.conditions = generalized
            .iter()
            .map(|condition| condition_summary(condition, self.run, self.program))
            .collect();
        row.ticks = Some(
            self.run
                .rivals(&generalized)
                .iter()
                .fold([path.ticks.min, path.ticks.max], |range, rival| {
                    [range[0].min(rival.ticks.min), range[1].max(rival.ticks.max)]
                }),
        );
        generalized
    }

    /// The consumer fields every generalised condition requires.
    fn needs(&self, generalized: &[Cond]) -> Result<Needs, String> {
        let mut needs = Needs::default();
        for condition in generalized {
            match condition_needs(
                self.run,
                condition,
                self.program,
                self.worn_slots,
                self.gates.observable,
            ) {
                Some(mut condition_needs) => needs.merge(std::mem::take(&mut condition_needs)),
                None => {
                    return Err(format!(
                        "condition has no consumer field: {:?} at {}",
                        condition.pred,
                        self.program.format_site(condition.site)
                    ));
                }
            }
        }
        Ok(needs)
    }

    fn record_members(&self, generalized: &[Cond], row: &mut CandidateSummary) {
        let member_sources = members_sources(self.run, generalized, self.program);
        row.members_allocation = member_sources
            .iter()
            .any(|source| source.starts_with("allocation: "));
        row.members_sources = member_sources;
    }

    /// Build the candidate edge for this landing, then admit it through the observable gates.
    fn project_edge(
        &self,
        path: &PathResult,
        landing: WorldTile,
        delta: Option<WorldTile>,
        needs: Needs,
        row: &mut CandidateSummary,
    ) -> Result<TransportEdge, String> {
        let loc_type = self.candidate.loc_type;
        let kind = if self.candidate.role_name == "wall" {
            TransportKind::Door
        } else {
            TransportKind::Ladder
        };
        let mut edge = gated_edge(kind, loc_type, self.at, landing, needs.clone());
        if let Some(direction) = self.candidate.direction {
            edge.dir = Some(direction);
            edge.open_loc_id = opened_type(&path.effects, LocObj::Placed(self.placed_id), loc_type);
        } else {
            let relative_safe =
                delta.is_some() && needs == Needs::default() && relative_effects_safe(path);
            if relative_safe {
                edge.player_delta = delta;
            }
            let Some(ticks) = self.ladder_ticks else {
                return Err("ladder price is unavailable".to_owned());
            };
            edge.ticks = ticks;
        }
        let mut admitted_graph = nav_planner::transport::TransportGraphBuilder::default();
        let mut admission_audit = VarpGateAudit::default();
        if !self
            .gates
            .observable
            .admit_edge(&mut admitted_graph, edge, &mut admission_audit)
        {
            return Err("observable-gate consumer refused the edge".to_owned());
        }
        let Some(edge) = admitted_graph.edges.pop() else {
            return Err("consumer admitted no graph edge".to_owned());
        };
        row.edge = Some(edge_summary(&edge));
        Ok(edge)
    }

    /// Rival paths that overlap this one and do not preserve the landing.
    fn blocking_rivals(
        &self,
        path: &PathResult,
        same: impl Fn(&PathResult) -> bool,
    ) -> Vec<RivalSummary> {
        let rivals = self.run.rivals(&path.conds);
        let mut blocked_by = Vec::new();
        for (rival_index, rival) in self.run.paths.iter().enumerate() {
            if rivals
                .iter()
                .any(|candidate| std::ptr::eq(*candidate, rival))
                && !same(rival)
            {
                blocked_by.push(RivalSummary {
                    path: rival_index,
                    end: format!("{:?}", rival.end),
                    site: site_summary(rival.at, self.program),
                });
            }
        }
        blocked_by
    }
}
