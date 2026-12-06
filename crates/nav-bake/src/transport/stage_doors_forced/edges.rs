//! Forced-move edge emission: per-loc handler discovery, tool-selector
//! narrowing, placement and stand-tile scanning, and graph admission.
use super::dialogue::dialogue_close_procs;
use super::gates::has_requirement;
use super::motion::Motion;
use super::movement::{movement_proofs, proc_block};
use super::tools::tool_selector;
use super::*;
use api::obj_names::LocDefView;

const SKIP_FORCED_CONFLICT: &str =
    "forced-move loc handler or configuration is ambiguous or unparsed";
const SKIP_FORCED_UNPROVEN: &str =
    "forced-move loc has no deterministic observable requirement-gated or barrier-crossing trajectory";
const SKIP_FORCED_UNOBSERVABLE: &str = "forced-move trajectory reads an unobservable varp gate";

/// Parsed call-closure discovery is independent of evaluation and does not
/// admit anything. Ambiguity, unknown control flow and every gate are checked
/// again on the selected path before an edge can be emitted.
pub(in super::super) fn reachable_calls(block: &Block, src: &Sources) -> HashSet<String> {
    let mut calls = Vec::new();
    block.body.iter().for_each(|stmt| stmt.calls(&mut calls));
    let mut seen = HashSet::new();
    while let Some(call) = calls.pop() {
        if !seen.insert(call.clone()) {
            continue;
        }
        let body = if let Some(name) = call.strip_prefix('~') {
            proc_block(src, name)
        } else if let Some(name) = call.strip_prefix('@') {
            match Sources::one(&src.labels, name) {
                Lookup::Found(block) => Some(block),
                _ => None,
            }
        } else {
            None
        };
        if let Some(body) = body {
            body.body.iter().for_each(|stmt| stmt.calls(&mut calls));
        }
    }
    seen
}

pub(in super::super) struct EntranceArgs<'a> {
    pub(in super::super) src: &'a Sources,
    pub(in super::super) positions: &'a HashMap<i32, Vec<Placement>>,
    pub(in super::super) defs: &'a LocDefs,
    pub(in super::super) graph: &'a mut TransportGraph,
    pub(in super::super) collision: &'a WorldCollision,
    pub(in super::super) skipped: &'a mut HashMap<&'static str, usize>,
    pub(in super::super) observable: &'a ObservableGates,
    pub(in super::super) audit: &'a mut VarpGateAudit,
}

/// Whether a forced walk takes a step the router refuses: into a loc
/// footprint or across a wall face.
fn forced_walk_crosses_barrier(
    collision: &WorldCollision,
    steps: &[(WorldTile, (i32, i32))],
) -> bool {
    steps
        .iter()
        .any(|&(from, delta)| !nav_planner::movement::step_ok(collision, from, delta))
}

pub(in super::super) struct EntranceInputs<'a> {
    pub(in super::super) args: EntranceArgs<'a>,
    pub(in super::super) facts: &'a Facts,
    pub(in super::super) proofs: &'a HashSet<String>,
    pub(in super::super) supported: &'a HashSet<String>,
    pub(in super::super) selectors: &'a HashMap<String, Vec<Tool>>,
    pub(in super::super) dialogue_procs: &'a HashSet<String>,
}

pub(in super::super) struct MotionFacts {
    facts: Facts,
    proofs: HashSet<String>,
    supported: HashSet<String>,
    selectors: HashMap<String, Vec<Tool>>,
    dialogue_procs: HashSet<String>,
}

impl MotionFacts {
    pub(in super::super) fn entrances(&self, args: EntranceArgs<'_>) {
        entrances::edges(EntranceInputs {
            args,
            facts: &self.facts,
            proofs: &self.proofs,
            supported: &self.supported,
            selectors: &self.selectors,
            dialogue_procs: &self.dialogue_procs,
        });
    }
}

pub(in super::super) fn forced_move_edges(
    content: DoorContent<'_>,
    src: &Sources,
    gates: DoorGates<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    audit: &mut VarpGateAudit,
) -> MotionFacts {
    let facts = Facts::read(content.content_root, src);
    let proofs = movement_proofs(src);
    let supported = src.supported_procs();
    let dialogue_procs = dialogue_close_procs(content.content_root, src);
    let selectors: HashMap<_, _> = src
        .procs
        .iter()
        .filter_map(|(name, definitions)| {
            let [definition] = definitions.as_slice() else {
                return None;
            };
            Some((
                name.clone(),
                tool_selector(definition.block.as_ref()?, src, &facts)?,
            ))
        })
        .collect();
    let mut names: HashMap<i32, Vec<&str>> = HashMap::new();
    for (name, &id) in content.ids {
        names.entry(id).or_default().push(name);
    }
    let mut locs: Vec<_> = content.positions.keys().copied().collect();
    locs.sort_unstable();
    // Existing dedicated producers retain their explicitly supported classes.
    // Their edges are not duplicated by the newly inferred class producer.
    let covered = covered_shortcuts(graph);
    for id in locs {
        let Some(Some(loc_facts)) = facts.locs.get(&id) else {
            continue;
        };
        let Some(def) = content.loc_defs.loc(id) else {
            continue;
        };
        let mut scan = EdgeScan {
            src,
            graph,
            skipped,
            audit,
            observable: gates.observable,
            collision: gates.collision,
            names: &names,
            selectors: &selectors,
            supported: &supported,
            proofs: &proofs,
            dialogue_procs: &dialogue_procs,
        };
        for option in 1..=5 {
            if covered.contains(&(id, option)) {
                continue;
            }
            scan.loc_edges(id, option, loc_facts, content.positions, def);
        }
    }
    MotionFacts {
        facts,
        proofs,
        supported,
        selectors,
        dialogue_procs,
    }
}

struct EdgeScan<'a> {
    src: &'a Sources,
    graph: &'a mut TransportGraph,
    skipped: &'a mut HashMap<&'static str, usize>,
    audit: &'a mut VarpGateAudit,
    observable: &'a ObservableGates,
    collision: &'a WorldCollision,
    names: &'a HashMap<i32, Vec<&'a str>>,
    selectors: &'a HashMap<String, Vec<Tool>>,
    supported: &'a HashSet<String>,
    proofs: &'a HashSet<String>,
    dialogue_procs: &'a HashSet<String>,
}

impl<'a> EdgeScan<'a> {
    fn loc_edges(
        &mut self,
        id: i32,
        option: i32,
        loc_facts: &LocFacts,
        positions: &HashMap<i32, Vec<Placement>>,
        def: &LocDefView,
    ) {
        let Some(handler) = self.handler(id, option, loc_facts) else {
            return;
        };
        let calls = reachable_calls(handler, self.src);
        let member_path = self.src.has_member_reads(handler);
        if !calls.iter().any(|call| {
            matches!(
                call.as_str(),
                "~forcemove" | "~agility_exactmove" | "~agility_force_move" | "p_exactmove"
            )
        }) {
            return;
        }
        let selector_names: Vec<_> = self
            .selectors
            .keys()
            .filter(|name| calls.contains(&format!("~{name}")))
            .collect();
        if selector_names.len() > 1 {
            bump(self.skipped, SKIP_FORCED_UNPROVEN, 1);
            return;
        }
        let choices: Vec<_> = match selector_names.as_slice() {
            [name] => self.selectors[*name]
                .iter()
                .map(|&tool| Some((name.as_str(), tool)))
                .collect(),
            _ => vec![None],
        };
        let before = self.graph.edges.len();
        let mut proven = false;
        for placement in &positions[&id] {
            if !matches!(placement.shape, 10 | 11 | 22) {
                continue;
            }
            let at = WorldTile {
                x: placement.x,
                z: placement.z,
                level: placement.level,
            };
            let Some(approach) = LocApproach::from_loc_def(
                def.width,
                def.length,
                placement.angle,
                def.force_approach,
            ) else {
                continue;
            };
            for stand in self.stand_tiles(at, &approach) {
                for &tool in &choices {
                    let trial = Trial {
                        id,
                        at,
                        stand,
                        placement,
                        option,
                        tool,
                        handler,
                        loc_facts,
                        member_path,
                    };
                    if self.tool_trial(&trial) {
                        proven = true;
                    }
                }
            }
        }
        if !proven {
            bump(self.skipped, SKIP_FORCED_UNPROVEN, 1);
        } else if self.graph.edges.len() == before {
            bump(self.skipped, SKIP_FORCED_UNOBSERVABLE, 1);
        }
    }

    fn handler(&mut self, id: i32, option: i32, loc_facts: &LocFacts) -> Option<&'a Block> {
        let handlers: Vec<_> = self
            .names
            .get(&id)
            .into_iter()
            .flatten()
            .map(|name| Sources::one(&self.src.oplocs[(option - 1) as usize], name))
            .filter(|handler| !matches!(handler, Lookup::Missing))
            .collect();
        match handlers.as_slice() {
            [Lookup::Found(block)] => Some(*block),
            [] => self.category_handler(option, loc_facts),
            _ => {
                bump(self.skipped, SKIP_FORCED_CONFLICT, 1);
                None
            }
        }
    }

    fn category_handler(&mut self, option: i32, loc_facts: &LocFacts) -> Option<&'a Block> {
        let lookup = loc_facts.category.as_ref().map(|category| {
            Sources::one(
                &self.src.oplocs[(option - 1) as usize],
                &format!("_{category}"),
            )
        });
        match lookup {
            Some(Lookup::Found(block)) => Some(block),
            Some(Lookup::Unusable) => {
                bump(self.skipped, SKIP_FORCED_CONFLICT, 1);
                None
            }
            _ => None,
        }
    }

    fn stand_tiles(&self, at: WorldTile, approach: &LocApproach) -> Vec<WorldTile> {
        let mut stands = Vec::new();
        for x in at.x - 1..=at.x + i32::from(approach.width) {
            for z in at.z - 1..=at.z + i32::from(approach.length) {
                let stand = WorldTile {
                    x,
                    z,
                    level: at.level,
                };
                if !self.collision.standable(stand)
                    || !approach.can_operate(
                        at,
                        stand,
                        self.collision.walkable_word(x, z, stand.level) as i32,
                    )
                {
                    continue;
                }
                stands.push(stand);
            }
        }
        stands
    }

    fn tool_trial(&mut self, trial: &Trial<'_>) -> bool {
        let Trial {
            id,
            at,
            stand,
            placement,
            option,
            tool,
            handler,
            loc_facts,
            member_path,
        } = trial;
        let mut motion = Motion {
            base: Eval {
                src: self.src,
                supported: self.supported,
                at: *at,
                stand: Some(*stand),
                angle: placement.angle,
                needs: Needs::default(),
                relative_landing_safe: false,
                jumps: 0,
            },
            facts: loc_facts,
            proofs: self.proofs,
            selectors: self.selectors,
            dialogue_procs: self.dialogue_procs,
            tool: *tool,
            here: *stand,
            loc_id: *id,
            loc_modified: false,
            shape: placement.shape,
            moved: false,
            ticks: 1,
            gate_read: false,
            entry_modal_closed: false,
            dialogue_close_pending: false,
            dialogue_close_allowed: false,
            entrance: None,
            returned: None,
            value_query: false,
            timer: None,
            obstacle: None,
            steps: Vec::new(),
        };
        let mut env = Env::new();
        if motion.run(&handler.body, &mut env) == End::Refused
            || !motion.moved
            || motion.here == *stand
            || !self.collision.standable(motion.here)
        {
            return false;
        }
        let gated = motion.gate_read && has_requirement(&motion.base.needs);
        // Ungated evidence is useful only when a supported,
        // straight-line forced walk crosses a barrier that
        // ordinary route expansion cannot cross.
        if !gated
            && (tool.is_some()
                || !motion.straight_line(&handler.body)
                || !forced_walk_crosses_barrier(self.collision, &motion.steps))
        {
            return false;
        }
        let needs = motion.base.needs;
        let mut edge = gated_edge(TransportKind::AgilityShortcut, *id, *at, motion.here, needs);
        edge.takeoff = Some(*stand);
        edge.option = *option;
        edge.ticks = motion.ticks;
        if self.observable.admit_edge(self.graph, edge, self.audit) && *member_path {
            self.audit
                .record_member_path(self.graph.edges.last().expect("admitted edge"));
        }
        true
    }
}

struct Trial<'t> {
    id: i32,
    at: WorldTile,
    stand: WorldTile,
    placement: &'t Placement,
    option: i32,
    tool: Option<(&'t str, Tool)>,
    handler: &'t Block,
    loc_facts: &'t LocFacts,
    member_path: bool,
}

fn covered_shortcuts(graph: &TransportGraph) -> HashSet<(i32, i32)> {
    graph
        .edges
        .iter()
        .filter(|edge| edge.kind == TransportKind::AgilityShortcut)
        .map(|edge| (edge.loc_id, edge.option))
        .collect()
}
