//! The lever pass: each recognised lever gate becomes a state variable, an
//! operate action, its two crossing edges and the walk sequence to the lever.

use api::snapshot::LocLayer;
use client_adapter::dash3d::LocShape;
use nav_planner::transport::{
    Condition, EdgeExtra, Probe, SlotContent, StateTerm, StateValue, StateVarId,
};

use super::*;

/// Every `oploc1` and `label` body under `scripts`, by `(op, name)`.
type Blocks = HashMap<(String, String), Vec<String>>;

/// The read-only inputs of the lever pass.
#[derive(Clone, Copy)]
struct GateWorld<'a> {
    ids: &'a HashMap<String, i32>,
    positions: &'a HashMap<i32, Vec<Placement>>,
    loc_defs: &'a LocDefs,
    collision: &'a WorldCollision,
}

/// The lever pass state shared across gates.
struct LeverPass<'a> {
    world: GateWorld<'a>,
    blocks: &'a Blocks,
    done: HashSet<(i32, WorldTile)>,
    baked: LeverGateBake,
}

/// A gate's loc ids and its wall's shape, angle and facing.
struct GateWall {
    lever_id: i32,
    wall_id: i32,
    leaf_id: i32,
    shape: i32,
    angle: i32,
    angle_dir: DoorDir,
}

/// A gate's wall crossing: both landings and the outside takeoff.
struct GateGeometry {
    lever_id: i32,
    wall_id: i32,
    leaf_id: i32,
    inward_dir: DoorDir,
    outward_dir: DoorDir,
    inward_to: WorldTile,
    outward_to: WorldTile,
    outside_takeoff: WorldTile,
}

/// The lever's chosen operate tile, its shape and the walk to the crossing.
struct LeverPick {
    at: WorldTile,
    shape: i32,
    stand: WorldTile,
    path: Vec<WorldTile>,
}

/// Bake every recognised lever gate in name order. A gate that fails any
/// check is skipped with its reason counted in `skipped`.
pub(in crate::transport) fn lever_gate_edges(
    world: LocWorld<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) -> LeverGateBake {
    let LocWorld {
        content_root,
        ids,
        positions,
        loc_defs,
        collision,
    } = world;
    let blocks = read_blocks(content_root);
    let lever_blocks = lever_blocks_of(&blocks, ids);
    let mut names: Vec<&String> = lever_blocks.keys().collect();
    names.sort();
    let mut pass = LeverPass {
        world: GateWorld {
            ids,
            positions,
            loc_defs,
            collision,
        },
        blocks: &blocks,
        done: HashSet::new(),
        baked: LeverGateBake::default(),
    };
    for name in names {
        let [body] = lever_blocks[name].as_slice() else {
            continue;
        };
        let Some(gate) = lever_gate(name, body) else {
            continue;
        };
        pass.gate(&gate, graph, skipped);
    }
    pass.baked
}

fn read_blocks(content_root: &Path) -> Blocks {
    let mut blocks: Blocks = HashMap::new();
    visit_rs2(&content_root.join("scripts"), &mut |text| {
        for (op, name, body) in script_blocks(text) {
            if op == "oploc1" || op == "label" {
                blocks.entry((op, name)).or_default().push(body);
            }
        }
    });
    blocks
}

/// The bodies of each `oploc1` block whose name is a known loc.
fn lever_blocks_of(blocks: &Blocks, ids: &HashMap<String, i32>) -> HashMap<String, Vec<String>> {
    let mut lever_blocks = HashMap::new();
    for ((op, name), bodies) in blocks {
        if op == "oploc1" && ids.contains_key(name) {
            lever_blocks.insert(name.clone(), bodies.clone());
        }
    }
    lever_blocks
}

/// The placement of a loc at exactly tile `at`.
fn placement_at(placements: &[Placement], at: WorldTile) -> Option<&Placement> {
    placements
        .iter()
        .find(|p| p.x == at.x && p.z == at.z && p.level == at.level)
}

/// The gate's loc ids and wall. `Err(None)` is a silent skip; `Err(Some)`
/// counts its reason.
fn gate_wall(
    world: GateWorld<'_>,
    gate: &LeverGate,
    done: &mut HashSet<(i32, WorldTile)>,
) -> Result<GateWall, Option<&'static str>> {
    let (Some(&lever_id), Some(&wall_id), Some(&leaf_id)) = (
        world.ids.get(&gate.lever),
        world.ids.get(&gate.wall),
        world.ids.get(&gate.leaf),
    ) else {
        return Err(None);
    };
    let Some(wall) = world
        .positions
        .get(&wall_id)
        .and_then(|placements| placement_at(placements, gate.at))
    else {
        return Err(None);
    };
    if wall.shape != LocShape::WALL_STRAIGHT {
        return Err(Some(SKIP_LEVER_GATE_PLACEMENT));
    }
    let Some(angle_dir) = door_dir(wall.angle) else {
        return Err(Some(SKIP_LEVER_GATE_PLACEMENT));
    };
    if !done.insert((wall_id, gate.at)) {
        return Err(None);
    }
    Ok(GateWall {
        lever_id,
        wall_id,
        leaf_id,
        shape: wall.shape,
        angle: wall.angle,
        angle_dir,
    })
}

/// Zone-local checks: the wall must cross on the open side and the lever must
/// be walkable to from there.
fn zone_ok(gate: &LeverGate, lever_at: WorldTile, stand: WorldTile, outside: WorldTile) -> bool {
    [gate.at, leaf_tile(gate)]
        .iter()
        .all(|&tile| within_two_zones(tile, stand) && within_two_zones(tile, outside))
        && within_two_zones(lever_at, stand)
        && within_two_zones(lever_at, outside)
}

/// `loc_add`-keyed state of the closed wall.
fn closed_state(at: WorldTile, wall_id: i32) -> StateValue {
    StateValue {
        probes: Box::new([Probe {
            tile: at,
            layer: LocLayer::Wall,
            content: SlotContent::Loc(wall_id),
        }]),
    }
}

/// The open state: the wall tile empty and the open leaf on its offset.
fn open_state(gate: &LeverGate, leaf_id: i32) -> StateValue {
    StateValue {
        probes: Box::new([
            Probe {
                tile: gate.at,
                layer: LocLayer::Wall,
                content: SlotContent::Empty,
            },
            Probe {
                tile: leaf_tile(gate),
                layer: LocLayer::Wall,
                content: SlotContent::Loc(leaf_id),
            },
        ]),
    }
}

fn condition(spec: &Arc<StateVar>, var: StateVarId, want: u8) -> Condition {
    Condition::State(StateTerm {
        var,
        want,
        spec: Arc::clone(spec),
    })
}

fn edge(
    at: WorldTile,
    to: WorldTile,
    wall_id: i32,
    leaf_id: i32,
    dir: DoorDir,
    extra: Option<Box<EdgeExtra>>,
) -> TransportEdge {
    TransportEdge {
        extra,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at,
        to,
        loc_id: wall_id,
        option: 1,
        ticks: 1,
        dir: Some(dir),
        open_loc_id: Some(leaf_id),
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

impl LeverPass<'_> {
    /// Bake one gate when it passes every check.
    fn gate(
        &mut self,
        gate: &LeverGate,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
    ) {
        let Some(geo) = self.geometry(gate, skipped) else {
            return;
        };
        let Some(pick) = self.lever_pick(gate, &geo, skipped) else {
            return;
        };
        self.emit(gate, &geo, pick, graph, skipped);
    }

    /// The gate's wall crossing: both landings, the outside takeoff, and that
    /// the wall blocks one way and opens to the other with the leaf.
    fn geometry(
        &mut self,
        gate: &LeverGate,
        skipped: &mut HashMap<&'static str, usize>,
    ) -> Option<GateGeometry> {
        let wall = match gate_wall(self.world, gate, &mut self.done) {
            Ok(wall) => wall,
            Err(reason) => {
                if let Some(reason) = reason {
                    bump(skipped, reason, 1);
                }
                return None;
            }
        };
        let collision = self.world.collision;
        let inward_dir = opposite(wall.angle_dir);
        let outward_dir = wall.angle_dir;
        let (Some(inward_to), Some(outward_to)) = (
            straight_door_landing(gate.at, wall.angle_dir, inward_dir, collision),
            straight_door_landing(gate.at, wall.angle_dir, outward_dir, collision),
        ) else {
            bump(skipped, SKIP_LEVER_GATE_LANDING, 1);
            return None;
        };
        let open_collision = gate_collision_delta(
            collision,
            self.world.loc_defs,
            Some((wall.wall_id, gate.at, wall.shape, wall.angle)),
            Some((wall.leaf_id, leaf_tile(gate), wall.shape, gate.leaf_angle)),
        );
        let Some(open_collision) = open_collision else {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            return None;
        };
        if !crossing_blocked(collision, gate.at, wall.angle_dir)
            || !crossing_free(collision, Some(&open_collision), gate.at, wall.angle_dir)
        {
            bump(skipped, SKIP_LEVER_GATE_NO_OPEN, 1);
            return None;
        }
        Some(GateGeometry {
            lever_id: wall.lever_id,
            wall_id: wall.wall_id,
            leaf_id: wall.leaf_id,
            inward_dir,
            outward_dir,
            inward_to,
            outward_to,
            outside_takeoff: crossing_start(gate.at, inward_dir),
        })
    }

    /// The lever placement on the gate's level with the shortest walk to a
    /// proven operate stand, inside the zone of the crossing.
    fn lever_pick(
        &self,
        gate: &LeverGate,
        geo: &GateGeometry,
        skipped: &mut HashMap<&'static str, usize>,
    ) -> Option<LeverPick> {
        let Some(lever_def) = self.world.loc_defs.loc(geo.lever_id) else {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            return None;
        };
        let placements = self
            .world
            .positions
            .get(&geo.lever_id)
            .into_iter()
            .flatten()
            .filter(|placement| placement.level == gate.at.level)
            .collect::<Vec<_>>();
        if placements.is_empty() {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            return None;
        }
        let Some((lever, stand, path)) = placements
            .into_iter()
            .filter_map(|placement| {
                let (stand, path) = choose_stand(
                    self.world.collision,
                    placement,
                    lever_def,
                    geo.outside_takeoff,
                )?;
                Some((placement, stand, path))
            })
            .min_by_key(|(lever, stand, path)| {
                (
                    path.len(),
                    lever.x,
                    lever.z,
                    lever.level,
                    stand.x,
                    stand.z,
                    stand.level,
                )
            })
        else {
            bump(skipped, SKIP_LEVER_GATE_STAND, 1);
            return None;
        };
        let at = WorldTile {
            x: lever.x,
            z: lever.z,
            level: lever.level,
        };
        if !zone_ok(gate, at, stand, geo.outside_takeoff) {
            bump(skipped, SKIP_LEVER_GATE_ZONE, 1);
            return None;
        }
        Some(LeverPick {
            at,
            shape: lever.shape,
            stand,
            path,
        })
    }

    /// Record the gate's state, its operate action and its crossing edges.
    fn emit(
        &mut self,
        gate: &LeverGate,
        geo: &GateGeometry,
        pick: LeverPick,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
    ) {
        let var_id = StateVarId(self.baked.vars.len() as u16);
        let spec = Arc::new(StateVar {
            values: Box::new([
                closed_state(gate.at, geo.wall_id),
                open_state(gate, geo.leaf_id),
            ]),
        });
        self.baked.vars.push(Arc::clone(&spec));
        let action_index = self.baked.actions.len() as u16;
        self.baked.actions.push(OperateAction {
            loc_id: geo.lever_id,
            option: 1,
            at: pick.at,
            layer: layer_for_shape(pick.shape),
            stand: pick.stand,
            ticks: gate.action_ticks,
            var: var_id,
            spec: Arc::clone(&spec),
            from: 0,
            to: 1,
            life: gate.life,
        });
        let mut inward = edge(
            gate.at,
            geo.inward_to,
            geo.wall_id,
            geo.leaf_id,
            geo.inward_dir,
            Some(Box::new(EdgeExtra {
                conditions: vec![condition(&spec, var_id, 1)],
                walk_through: true,
                sequence: None,
            })),
        );
        inward.takeoff = None;
        let mut outward = edge(
            gate.at,
            geo.outward_to,
            geo.wall_id,
            geo.leaf_id,
            geo.outward_dir,
            None,
        );
        if !inside_open_proof(self.blocks, &gate.wall, gate.at, gate) {
            outward.extra = Some(Box::new(EdgeExtra {
                conditions: vec![condition(&spec, var_id, 1)],
                walk_through: true,
                sequence: None,
            }));
        }
        let fits_life = gate
            .action_ticks
            .checked_add(pick.path.len().saturating_sub(1) as i32)
            .and_then(|ticks| ticks.checked_add(1))
            .is_some_and(|ticks| ticks < gate.life);
        graph.edges.push(inward);
        graph.edges.push(outward);
        if !fits_life {
            bump(skipped, SKIP_LEVER_GATE_LIFE, 1);
            return;
        }
        self.push_sequence(gate, geo, action_index, pick, graph);
    }

    /// The walk sequence from the lever's stand to the inward crossing, which
    /// the crossing index resolves after the canonical sort.
    fn push_sequence(
        &mut self,
        gate: &LeverGate,
        geo: &GateGeometry,
        action_index: u16,
        pick: LeverPick,
        graph: &mut TransportGraph,
    ) {
        let inward_key = CrossingKey {
            kind: TransportKind::Door,
            at: gate.at,
            to: geo.inward_to,
            loc_id: geo.wall_id,
            option: 1,
            dir: Some(geo.inward_dir),
            open_loc_id: Some(geo.leaf_id),
            takeoff: None,
        };
        let path_index = self.baked.paths.len() as u16;
        self.baked.paths.push(pick.path.into_boxed_slice());
        let sequence_index = self.baked.sequences.len() as u16;
        self.baked.sequences.push(Sequence {
            action: action_index,
            path: path_index,
            crossing: u32::MAX,
        });
        self.baked.pending.push((sequence_index, inward_key));
        let mut sequence = edge(
            gate.at,
            geo.inward_to,
            geo.wall_id,
            geo.leaf_id,
            geo.inward_dir,
            Some(Box::new(EdgeExtra {
                conditions: Vec::new(),
                walk_through: false,
                sequence: Some(sequence_index),
            })),
        );
        sequence.takeoff = Some(pick.stand);
        sequence.ticks = gate.action_ticks + 1;
        graph.edges.push(sequence);
    }
}
