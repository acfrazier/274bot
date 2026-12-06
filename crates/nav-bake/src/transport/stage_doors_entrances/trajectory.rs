//! The bounded trajectory probe: every universally quantified NPC/scenery
//! presence alternative is walked, and the results must agree on one
//! landing before the trajectory is kept.
use super::motion::Inputs;
use super::stages::StagePartition;
use super::*;

pub(super) struct Trajectory {
    pub(super) to: WorldTile,
    pub(super) ticks: i32,
    pub(super) needs: Needs,
}

#[derive(Clone, Copy)]
pub(super) struct TrajectoryInputs<'a> {
    pub(super) src: &'a Sources,
    pub(super) facts: &'a Facts,
    pub(super) loc_facts: &'a LocFacts,
    pub(super) positions: &'a HashMap<i32, Vec<Placement>>,
    pub(super) proofs: &'a HashSet<String>,
    pub(super) supported: &'a HashSet<String>,
    pub(super) selectors: &'a HashMap<String, Vec<Tool>>,
    pub(super) dialogue_procs: &'a HashSet<String>,
    pub(super) handler: &'a Block,
    pub(super) id: i32,
    pub(super) placement: &'a Placement,
    pub(super) stand: WorldTile,
    pub(super) absent: &'a [i32],
    pub(super) npc: &'a [Expr],
    pub(super) scenery: &'a [Expr],
    pub(super) obstacle: Option<obstacles::Class>,
    pub(super) above: &'a [String],
    pub(super) complete: bool,
    pub(super) stage_ranges: Option<&'a [StagePartition]>,
    pub(super) above_mask: usize,
}

fn normalize(needs: &mut Needs) -> bool {
    needs.items = max_per_key(&needs.items);
    needs.worn = max_per_key(&needs.worn);
    for ids in [&mut needs.forbidden_held, &mut needs.forbidden_worn] {
        ids.sort_unstable();
        ids.dedup();
    }
    !needs
        .items
        .iter()
        .any(|(id, count)| *count > 0 && needs.forbidden_held.contains(id))
        && !needs
            .worn
            .iter()
            .any(|(id, count)| *count > 0 && needs.forbidden_worn.contains(id))
}

pub(super) fn weaker_than(weaker: &Needs, stronger: &Needs) -> bool {
    positive_pairs(&weaker.items, &stronger.items)
        && positive_pairs(&weaker.worn, &stronger.worn)
        && positive_pairs(&weaker.skills, &stronger.skills)
        && positive_pairs(&weaker.varps, &stronger.varps)
        && weaker
            .forbidden_held
            .iter()
            .all(|id| stronger.forbidden_held.contains(id))
        && weaker
            .forbidden_worn
            .iter()
            .all(|id| stronger.forbidden_worn.contains(id))
        && (!weaker.members || stronger.members)
}

fn positive_pairs(weaker: &[(i32, i32)], stronger: &[(i32, i32)]) -> bool {
    weaker
        .iter()
        .all(|&(id, count)| pair_covered(stronger, id, count))
}

fn pair_covered(stronger: &[(i32, i32)], id: i32, count: i32) -> bool {
    stronger.iter().any(|&(other, n)| other == id && n >= count)
}

pub(super) fn trajectory(input: TrajectoryInputs<'_>) -> Option<Trajectory> {
    let at = WorldTile {
        x: input.placement.x,
        z: input.placement.z,
        level: input.placement.level,
    };
    let above = if input.complete { input.above } else { &[] };
    // NPC and wall-scenery presence are universally quantified within one
    // typed progress alternative. Disjoint progress windows stay separate.
    let mut result: Option<Trajectory> = None;
    for presence_mask in 0..(1usize << (input.npc.len() + input.scenery.len())) {
        let npc_mask = presence_mask & ((1usize << input.npc.len()) - 1);
        let scenery_mask = presence_mask >> input.npc.len();
        let mut motion = entrance_motion(&input, at, npc_mask, scenery_mask, above);
        if motion.run(&input.handler.body, &mut Env::new()) == End::Refused
            || motion.dialogue_close_pending
            || !motion.moved
            || motion.here == input.stand
        {
            return None;
        }
        if let Some(result) = &mut result {
            if result.to != motion.here {
                return None;
            }
            result.ticks = result.ticks.max(motion.ticks);
            result.needs.merge(motion.base.needs);
        } else {
            result = Some(Trajectory {
                to: motion.here,
                ticks: motion.ticks,
                needs: motion.base.needs,
            });
        }
    }
    let mut result = result?;
    normalize(&mut result.needs).then_some(result)
}

fn entrance_motion<'a>(
    input: &TrajectoryInputs<'a>,
    at: WorldTile,
    npc_mask: usize,
    scenery_mask: usize,
    above: &'a [String],
) -> Motion<'a> {
    Motion {
        base: Eval {
            src: input.src,
            supported: input.supported,
            at,
            stand: Some(input.stand),
            angle: input.placement.angle,
            needs: Needs::default(),
            relative_landing_safe: false,
            jumps: 0,
        },
        facts: input.loc_facts,
        proofs: input.proofs,
        selectors: input.selectors,
        dialogue_procs: input.dialogue_procs,
        tool: None,
        here: input.stand,
        loc_id: input.id,
        loc_modified: false,
        shape: input.placement.shape,
        moved: false,
        ticks: 1,
        gate_read: false,
        entry_modal_closed: true,
        dialogue_close_pending: false,
        dialogue_close_allowed: false,
        entrance: Some(Inputs {
            facts: input.facts,
            positions: input.positions,
            absent: input.absent,
            npc_queries: input.npc,
            npc_mask,
            complete: input.complete,
            stage_ranges: input.stage_ranges,
            scenery_queries: input.scenery,
            scenery_mask,
            above_queries: above,
            above_mask: input.above_mask,
        }),
        returned: None,
        value_query: false,
        timer: None,
        obstacle: input.obstacle,
        steps: Vec::new(),
    }
}
