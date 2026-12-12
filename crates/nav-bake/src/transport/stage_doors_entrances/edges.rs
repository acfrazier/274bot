//! The entrance producer: every loc, option, placement and stand tile is
//! walked, its bounded trajectory alternatives probed, and the admitted
//! door/ladder edges recorded with the stage windows they need.
use super::reads::Reads;
use super::scenery::has_certified_paired_gate;
use super::stages::stage_dimensions;
use super::stages::stage_unions;
use super::stages::stage_variants;
use super::stages::StageDimension;
use super::stages::StagePartition;
use super::trajectory::trajectory;
use super::trajectory::weaker_than;
use super::trajectory::Trajectory;
use super::trajectory::TrajectoryInputs;
use super::*;
use api_read::obj_names::LocDefView;

pub(in super::super) fn edges(input: EntranceInputs<'_>) {
    let mut producer = EntranceProducer {
        src: input.args.src,
        positions: input.args.positions,
        defs: input.args.defs,
        collision: input.args.collision,
        skipped: input.args.skipped,
        observable: input.args.observable,
        audit: input.args.audit,
        facts: input.facts,
        proofs: input.proofs,
        supported: input.supported,
        selectors: input.selectors,
        dialogue_procs: input.dialogue_procs,
        first_new_edge: input.args.graph.edges.len(),
        covered: covered_door_pairs(input.args.graph),
        graph: input.args.graph,
    };
    let mut locs: Vec<_> = producer.positions.keys().copied().collect();
    locs.sort_unstable();
    let empty_loc_facts = LocFacts::default();
    for id in locs {
        producer.entrance_loc(id, &empty_loc_facts);
    }
    producer.compact_suffix();
}

struct EntranceProducer<'a> {
    src: &'a Sources,
    positions: &'a HashMap<i32, Vec<Placement>>,
    defs: &'a LocDefs,
    graph: &'a mut TransportGraph,
    collision: &'a WorldCollision,
    skipped: &'a mut HashMap<&'static str, usize>,
    observable: &'a ObservableGates,
    audit: &'a mut VarpGateAudit,
    facts: &'a Facts,
    proofs: &'a HashSet<String>,
    supported: &'a HashSet<String>,
    selectors: &'a HashMap<String, Vec<Tool>>,
    dialogue_procs: &'a HashSet<String>,
    first_new_edge: usize,
    covered: HashSet<(i32, i32)>,
}

impl EntranceProducer<'_> {
    fn entrance_loc(&mut self, id: i32, empty_loc_facts: &LocFacts) {
        let fact = match self.facts.locs.get(&id) {
            Some(Some(fact)) => fact,
            Some(None) => return,
            None => empty_loc_facts,
        };
        let Some(def) = self.defs.loc(id) else {
            return;
        };
        for option in 1..=5 {
            self.entrance_option(id, option, fact, def);
        }
    }

    fn entrance_option(&mut self, id: i32, option: i32, fact: &LocFacts, def: &LocDefView) {
        let own = own_handlers(self.src, id, option);
        let category_handler: Option<String>;
        let (handler_name, handler) = match own.as_slice() {
            [(name, Lookup::Found(block))] => (*name, *block),
            [] => {
                category_handler = fact.category.as_ref().map(|name| format!("_{name}"));
                match category_handler.as_deref().map(|name| {
                    (
                        name,
                        Sources::one(&self.src.oplocs[(option - 1) as usize], name),
                    )
                }) {
                    Some((name, Lookup::Found(block))) => (name, block),
                    _ => return,
                }
            }
            _ => return,
        };
        let obstacle = obstacles::classify(handler_name, handler, self.src);
        if self.covered.contains(&(id, option)) && obstacle != Some(obstacles::Class::Ladder) {
            return;
        }
        if !handler_moves_player(handler, self.src) {
            return;
        }
        let Some(analysis) = self.option_analysis(obstacle, handler) else {
            return;
        };
        let entrance = EntranceOption {
            id,
            option,
            fact,
            reads: analysis.reads,
            above: analysis.above,
            stage_variants: analysis.stage_variants,
            paired_gate: analysis.paired_gate,
            member_path: self.src.has_member_reads(handler),
            kind: if self
                .defs
                .op_at(id, option)
                .is_some_and(|operation| operation.eq_ignore_ascii_case("Pass-through"))
            {
                TransportKind::Door
            } else {
                TransportKind::Ladder
            },
            obstacle,
            choice_values: analysis.choice_values,
            handler,
        };
        for placement in self.positions[&id].iter() {
            self.entrance_placement(&entrance, placement, def);
        }
    }

    fn option_analysis(
        &mut self,
        obstacle: Option<obstacles::Class>,
        handler: &Block,
    ) -> Option<EntranceAnalysis> {
        let reads = collect_reads(obstacle, handler, self.src);
        let paired_gate = has_certified_paired_gate(handler, self.src);
        let above = above_quests(&reads, self.src);
        if !reads.valid {
            self.skip_bounded();
            return None;
        }
        let stage_dimensions = match stage_dimensions(&reads, self.src) {
            Ok(dimensions) => dimensions,
            Err(()) => {
                self.skip_bounded();
                return None;
            }
        };
        if !admission_bounds(&reads, &stage_dimensions, &above) {
            self.skip_bounded();
            return None;
        }
        let choice_values = if obstacle == Some(obstacles::Class::Cart) {
            obstacles::choice_return_values(handler, self.src)?
        } else {
            Vec::new()
        };
        let stage_variants = stage_dimensions.as_deref().map(stage_variants);
        Some(EntranceAnalysis {
            reads,
            above,
            stage_variants,
            paired_gate,
            choice_values,
        })
    }

    fn entrance_placement(
        &mut self,
        entrance: &EntranceOption<'_>,
        placement: &Placement,
        def: &LocDefView,
    ) {
        let at = WorldTile {
            x: placement.x,
            z: placement.z,
            level: placement.level,
        };
        let Some(stands) = placement_stands(placement, at, entrance.obstacle, def, self.collision)
        else {
            return;
        };
        for stand in stands
            .into_iter()
            .filter(|stand| self.collision.standable(*stand))
        {
            let trajectory_inputs = TrajectoryInputs {
                src: self.src,
                facts: self.facts,
                loc_facts: entrance.fact,
                positions: self.positions,
                proofs: self.proofs,
                supported: self.supported,
                selectors: self.selectors,
                dialogue_procs: self.dialogue_procs,
                handler: entrance.handler,
                id: entrance.id,
                placement,
                stand,
                absent: &[],
                npc: &entrance.reads.npc,
                above: &entrance.above,
                scenery: &entrance.reads.scenery,
                obstacle: entrance.obstacle,
                complete: true,
                stage_ranges: None,
                above_mask: 0,
                choice_value: None,
            };
            self.admit_paths(entrance, &trajectory_inputs, at, stand);
        }
    }

    fn admit_paths(
        &mut self,
        entrance: &EntranceOption<'_>,
        trajectory_inputs: &TrajectoryInputs<'_>,
        at: WorldTile,
        stand: WorldTile,
    ) {
        for mask in 0..(1usize << entrance.reads.items.len()) {
            let absent: Vec<_> = entrance
                .reads
                .items
                .iter()
                .enumerate()
                .filter_map(|(index, &item_id)| (mask & (1usize << index) != 0).then_some(item_id))
                .collect();
            let trajectory_inputs = TrajectoryInputs {
                absent: &absent,
                ..*trajectory_inputs
            };
            let candidates = if entrance.obstacle == Some(obstacles::Class::Cart) {
                cart_candidates(entrance, &trajectory_inputs)
            } else if let Some(variants) = &entrance.stage_variants {
                let paths: Vec<_> = variants
                    .iter()
                    .map(|stage_ranges| {
                        trajectory(TrajectoryInputs {
                            stage_ranges: Some(stage_ranges),
                            ..trajectory_inputs
                        })
                    })
                    .collect();
                let unions = stage_unions(self.src, variants, &paths);
                paths
                    .into_iter()
                    .flatten()
                    .chain(unions)
                    .collect::<Vec<_>>()
            } else {
                above_candidates(entrance, &trajectory_inputs)
            };
            self.admit_candidates(entrance, at, stand, candidates);
        }
    }

    fn admit_candidates(
        &mut self,
        entrance: &EntranceOption<'_>,
        at: WorldTile,
        stand: WorldTile,
        candidates: Vec<Trajectory>,
    ) {
        for result in candidates {
            self.admit_result(entrance, at, stand, result);
        }
    }

    fn admit_result(
        &mut self,
        entrance: &EntranceOption<'_>,
        at: WorldTile,
        stand: WorldTile,
        result: Trajectory,
    ) {
        let admission = EntranceAdmission {
            obstacle: entrance.obstacle.is_some(),
            paired_gate: entrance.paired_gate,
            stage_partitioned: entrance.stage_variants.is_some(),
        };
        if !passes_entrance_admission_filter(&result.needs, admission) {
            return;
        }
        if !self.collision.standable(result.to) {
            return;
        }
        if self.covered.contains(&(entrance.id, entrance.option))
            && self.graph.edges[..self.first_new_edge].iter().any(|edge| {
                edge.loc_id == entrance.id && edge.option == entrance.option && edge.to == result.to
            })
        {
            return;
        }
        let mut edge = gated_edge(
            entrance
                .obstacle
                .map_or(entrance.kind, obstacles::Class::kind),
            entrance.id,
            at,
            result.to,
            result.needs,
        );
        edge.takeoff = Some(stand);
        edge.option = entrance.option;
        edge.ticks = result.ticks;
        if self.observable.admit_edge(self.graph, edge, self.audit) && entrance.member_path {
            self.audit
                .record_member_path(self.graph.edges.last().expect("admitted edge"));
        }
    }

    fn skip_bounded(&mut self) {
        bump(
            self.skipped,
            "loc entrance exceeds bounded content alternatives",
            1,
        );
    }

    fn compact_suffix(&mut self) {
        self.graph.edges[self.first_new_edge..].sort_by(edge_order);
        let mut write = self.first_new_edge;
        for read in self.first_new_edge..self.graph.edges.len() {
            if write > self.first_new_edge
                && edge_order(&self.graph.edges[write - 1], &self.graph.edges[read]).is_eq()
            {
                continue;
            }
            if write != read {
                self.graph.edges.swap(write, read);
            }
            write += 1;
        }
        self.graph.edges.truncate(write);
    }
}

struct EntranceOption<'a> {
    id: i32,
    option: i32,
    fact: &'a LocFacts,
    reads: Reads,
    above: Vec<String>,
    stage_variants: Option<Vec<Vec<StagePartition>>>,
    paired_gate: bool,
    member_path: bool,
    kind: TransportKind,
    obstacle: Option<obstacles::Class>,
    choice_values: Vec<i32>,
    handler: &'a Block,
}

fn own_handlers(src: &Sources, id: i32, option: i32) -> Vec<(&str, Lookup<'_>)> {
    src.ids
        .iter()
        .filter(|(_, value)| **value == id)
        .map(|(name, _)| {
            (
                name.as_str(),
                Sources::one(&src.oplocs[(option - 1) as usize], name),
            )
        })
        .filter(|(_, value)| !matches!(value, Lookup::Missing))
        .collect()
}

fn handler_moves_player(handler: &Block, src: &Sources) -> bool {
    let calls = reachable_calls(handler, src);
    calls.iter().any(|call| {
        matches!(
            call.as_str(),
            "p_teleport"
                | "p_telejump"
                | "~forcemove"
                | "~agility_exactmove"
                | "~agility_force_move"
                | "p_exactmove"
        ) || call.strip_prefix('~').is_some_and(is_open_proc)
    })
}

fn collect_reads(obstacle: Option<obstacles::Class>, handler: &Block, src: &Sources) -> Reads {
    let mut reads = Reads {
        stage_partitionable: true,
        skip_rolls: matches!(
            obstacle,
            Some(obstacles::Class::Rocks | obstacles::Class::Log | obstacles::Class::Cart)
        ),
        skip_dialogue_guards: obstacle == Some(obstacles::Class::Gate),
        valid: true,
        ..Reads::default()
    };
    reads.body(&handler.body, src);
    if obstacle != Some(obstacles::Class::Wall) {
        reads.scenery.clear();
    }
    reads.items.sort_unstable();
    reads.items.dedup();
    reads
}

fn above_quests(reads: &Reads, src: &Sources) -> Vec<String> {
    let mut above: Vec<_> = reads
        .quests
        .iter()
        .filter_map(|name| above_quest(name, src))
        .collect();
    above.sort_unstable();
    above
}

fn admission_bounds(
    reads: &Reads,
    stage_dimensions: &Option<Vec<StageDimension>>,
    above: &[String],
) -> bool {
    let Some(stage_count) = stage_product(stage_dimensions) else {
        return false;
    };
    let Some(mask_bits) = mask_bits(reads, stage_dimensions, above) else {
        return false;
    };
    mask_bits < usize::BITS as usize
        && !(1usize << mask_bits)
            .checked_mul(stage_count)
            .is_none_or(|count| count > MAX_ALTERNATIVES)
}

fn placement_stands(
    placement: &Placement,
    at: WorldTile,
    obstacle: Option<obstacles::Class>,
    def: &LocDefView,
    collision: &WorldCollision,
) -> Option<Vec<WorldTile>> {
    let mut stands = Vec::new();
    if placement.shape == 0 {
        let dir = door_dir(placement.angle)?;
        let (dx, dz) = dir_delta(dir);
        stands.extend([
            at,
            WorldTile {
                x: at.x + dx,
                z: at.z + dz,
                level: at.level,
            },
        ]);
    } else if placement.shape == 4 && obstacle == Some(obstacles::Class::Window) {
        stands.push(at);
    } else if matches!(placement.shape, 10 | 11 | 22) {
        stands.extend(approach_stands(at, def, placement, collision)?);
    }
    Some(stands)
}

/// A stage split does not make an ungated path depend on the stage.
fn passes_entrance_admission_filter(needs: &Needs, admission: EntranceAdmission) -> bool {
    admission.obstacle
        || admission.paired_gate
        || admission.stage_partitioned
        || !needs.quests.is_empty()
        || !needs.forbidden_held.is_empty()
        || !needs.forbidden_worn.is_empty()
        || !needs.items.is_empty()
        || !needs.worn.is_empty()
}

#[derive(Clone, Copy)]
struct EntranceAdmission {
    obstacle: bool,
    paired_gate: bool,
    stage_partitioned: bool,
}

pub(super) fn is_open_proc(name: &str) -> bool {
    OPEN_PROCS.iter().any(|spec| spec.name == name)
}

fn covered_door_pairs(graph: &TransportGraph) -> HashSet<(i32, i32)> {
    graph
        .edges
        .iter()
        .filter(|edge| {
            matches!(
                edge.kind,
                TransportKind::Door
                    | TransportKind::Ladder
                    | TransportKind::Stairs
                    | TransportKind::AgilityShortcut
            )
        })
        .map(|edge| (edge.loc_id, edge.option))
        .collect()
}

fn above_quest(name: &str, src: &Sources) -> Option<String> {
    let varp = &name[1..];
    if src.quest_exact.contains(varp) {
        return None;
    }
    let (_, complete) = src.quest_complete.get(varp)?;
    (*complete < i32::MAX).then(|| name.to_string())
}

fn stage_product(dimensions: &Option<Vec<StageDimension>>) -> Option<usize> {
    let Some(dimensions) = dimensions else {
        return Some(1);
    };
    dimensions.iter().try_fold(1usize, |count, dimension| {
        count.checked_mul(dimension.ranges.len())
    })
}

fn mask_bits(
    reads: &Reads,
    stage_dimensions: &Option<Vec<StageDimension>>,
    above: &[String],
) -> Option<usize> {
    reads
        .items
        .len()
        .checked_add(reads.npc.len())
        .and_then(|bits| bits.checked_add(reads.scenery.len()))
        .and_then(|bits| {
            bits.checked_add(if stage_dimensions.is_some() {
                0
            } else {
                above.len()
            })
        })
}

fn approach_stands(
    at: WorldTile,
    def: &LocDefView,
    placement: &Placement,
    collision: &WorldCollision,
) -> Option<Vec<WorldTile>> {
    let approach =
        LocApproach::from_loc_def(def.width, def.length, placement.angle, def.force_approach)?;
    let mut stands = Vec::new();
    for x in at.x - 1..=at.x + i32::from(approach.width) {
        for z in at.z - 1..=at.z + i32::from(approach.length) {
            let stand = WorldTile {
                x,
                z,
                level: at.level,
            };
            if approach.can_operate(at, stand, collision.walkable_word(x, z, stand.level) as i32) {
                stands.push(stand);
            }
        }
    }
    Some(stands)
}

fn above_candidates(
    entrance: &EntranceOption<'_>,
    trajectory_inputs: &TrajectoryInputs<'_>,
) -> Vec<Trajectory> {
    let mut candidates = Vec::new();
    for above_mask in 0..(1usize << entrance.above.len()) {
        let complete = trajectory(TrajectoryInputs {
            above_mask,
            ..*trajectory_inputs
        });
        let incomplete = (above_mask == 0 && entrance.reads.quests.len() == 1)
            .then(|| {
                trajectory(TrajectoryInputs {
                    complete: false,
                    ..*trajectory_inputs
                })
            })
            .flatten()
            .filter(|candidate| dominates_complete(&complete, candidate));
        candidates.extend([complete, incomplete].into_iter().flatten());
    }
    candidates
}

fn cart_candidates(
    entrance: &EntranceOption<'_>,
    trajectory_inputs: &TrajectoryInputs<'_>,
) -> Vec<Trajectory> {
    let mut moved: Vec<Trajectory> = Vec::new();
    for &choice in &entrance.choice_values {
        let input = TrajectoryInputs {
            choice_value: Some(choice),
            ..*trajectory_inputs
        };
        let found = if let Some(variants) = &entrance.stage_variants {
            variants
                .iter()
                .filter_map(|stage_ranges| {
                    trajectory(TrajectoryInputs {
                        stage_ranges: Some(stage_ranges),
                        ..input
                    })
                })
                .collect::<Vec<_>>()
        } else {
            above_candidates(entrance, &input)
        };
        moved.extend(found);
    }
    if let Some(first) = moved.first() {
        if moved.iter().any(|other| other.to != first.to) {
            return Vec::new();
        }
    }
    moved
}

fn dominates_complete(complete: &Option<Trajectory>, candidate: &Trajectory) -> bool {
    complete.as_ref().is_some_and(|other| {
        other.to == candidate.to && weaker_than(&other.needs, &candidate.needs)
    })
}

struct EntranceAnalysis {
    reads: Reads,
    above: Vec<String>,
    stage_variants: Option<Vec<Vec<StagePartition>>>,
    paired_gate: bool,
    choice_values: Vec<i32>,
}
