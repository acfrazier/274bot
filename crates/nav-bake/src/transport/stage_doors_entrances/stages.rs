//! Quest-stage windows: bounded stage partitions, the gate windows they
//! prove, and the unions that merge trajectories across adjacent stages.
use super::reads::Reads;
use super::trajectory::Trajectory;
use super::*;

#[derive(Clone)]
pub(super) struct StagePartition {
    pub(super) varp: String,
    pub(super) values: api::selected::InclusiveRange,
}

pub(super) struct StageDimension {
    varp: String,
    pub(super) ranges: Vec<api::selected::InclusiveRange>,
}

pub(super) fn stage_scalar(expr: &Expr, src: &Sources) -> Option<i32> {
    match expr {
        Expr::Num(value) => Some(*value),
        Expr::Word(name) => name
            .strip_prefix('^')
            .and_then(|name| src.constants.get(name))
            .copied(),
        _ => None,
    }
}

// Exact stage partitions are sound only when every read has a bounded
// authoritative domain and every quest use is a static comparison.
pub(super) fn stage_dimensions(
    reads: &Reads,
    src: &Sources,
) -> Result<Option<Vec<StageDimension>>, ()> {
    if reads.quests.is_empty() || !reads.stage_partitionable {
        return Ok(None);
    }
    let mut varps: Vec<_> = reads.quests.iter().collect();
    varps.sort_unstable();
    let mut dimensions = Vec::with_capacity(varps.len());
    for varp in varps {
        let Some(dimension) = stage_dimension(varp, reads, src)? else {
            return Ok(None);
        };
        dimensions.push(dimension);
    }
    Ok(Some(dimensions))
}

fn stage_dimension(varp: &str, reads: &Reads, src: &Sources) -> Result<Option<StageDimension>, ()> {
    let Some(varp_name) = varp.strip_prefix('%') else {
        return Ok(None);
    };
    let Some((quest, complete)) = src.quest_complete.get(varp_name) else {
        return Ok(None);
    };
    if src.quest_signals.get(varp_name) != Some(quest) {
        return Ok(None);
    }
    let Some(facts) = src.quest_stage.get(varp_name).copied() else {
        return Ok(None);
    };
    let Some((min, max)) = authoritative_stage_domain(facts, *complete) else {
        return Ok(None);
    };
    let ranges = stage_ranges(varp, reads, min, max, *complete)?;
    Ok(Some(StageDimension {
        varp: varp.to_string(),
        ranges,
    }))
}

fn stage_ranges(
    varp: &str,
    reads: &Reads,
    min: i32,
    max: i32,
    complete: i32,
) -> Result<Vec<api::selected::InclusiveRange>, ()> {
    let mut boundaries = vec![min];
    let thresholds = reads
        .stage_thresholds
        .get(varp)
        .into_iter()
        .flat_map(|values| values.iter().copied())
        .chain([complete]);
    for threshold in thresholds {
        for boundary in [Some(threshold), threshold.checked_add(1)] {
            if let Some(boundary) = boundary.filter(|value| *value > min && *value <= max) {
                boundaries.push(boundary);
            }
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut ranges = Vec::with_capacity(boundaries.len());
    for (index, &range_min) in boundaries.iter().enumerate() {
        let range_max = boundaries.get(index + 1).map_or(max, |next| next - 1);
        ranges.push(api::selected::InclusiveRange {
            min: Some(range_min),
            max: Some(range_max),
        });
    }
    if ranges.len() > MAX_ALTERNATIVES {
        return Err(());
    }
    Ok(ranges)
}

pub(super) fn stage_variants(dimensions: &[StageDimension]) -> Vec<Vec<StagePartition>> {
    let mut variants = vec![Vec::new()];
    for dimension in dimensions {
        let mut next = Vec::with_capacity(variants.len() * dimension.ranges.len());
        for variant in &variants {
            for &values in &dimension.ranges {
                let mut next_variant = variant.clone();
                next_variant.push(StagePartition {
                    varp: dimension.varp.clone(),
                    values,
                });
                next.push(next_variant);
            }
        }
        variants = next;
    }
    variants
}

pub(super) fn stage_partition<'a>(
    ranges: &'a [StagePartition],
    varp: &str,
) -> Option<&'a StagePartition> {
    ranges.iter().find(|range| range.varp == varp)
}

pub(super) fn quest_gate(
    quest: &api::selected::FactKey,
    signal: &str,
    values: api::selected::InclusiveRange,
    complete: i32,
    domain_max: i32,
    colour_authoritative: bool,
) -> api::selected::QuestGate {
    if colour_authoritative
        && domain_max == complete
        && values.min == Some(complete)
        && values.max == Some(complete)
    {
        api::selected::QuestGate::Complete(quest.clone())
    } else {
        api::selected::QuestGate::Window(api::selected::StageWindow {
            quest: quest.clone(),
            signal: api::selected::FactKey::new(signal),
            values,
        })
    }
}

fn stage_proves_gate(
    src: &Sources,
    stages: &[StagePartition],
    gate: &api::selected::QuestGate,
) -> bool {
    stages
        .iter()
        .any(|stage| stage_proves_stage_gate(src, stage, gate))
}

fn stage_proves_stage_gate(
    src: &Sources,
    stage: &StagePartition,
    gate: &api::selected::QuestGate,
) -> bool {
    let Some(signal) = stage.varp.strip_prefix('%') else {
        return false;
    };
    let Some((quest, complete)) = src.quest_complete.get(signal) else {
        return false;
    };
    match gate {
        api::selected::QuestGate::Window(window)
        | api::selected::QuestGate::WindowOrComplete(window) => {
            window.quest == *quest
                && window.signal.0.as_ref() == signal
                && window.values.test(&stage.values) == api::selected::Truth::True
        }
        api::selected::QuestGate::Complete(required) => {
            required == quest
                && stage.values.min == Some(*complete)
                && stage.values.max == Some(*complete)
                && src
                    .quest_stage
                    .get(signal)
                    .is_some_and(|facts| colour_proves_complete(facts, *complete))
        }
    }
}

fn colour_proves_complete(facts: &QuestStageFacts, complete: i32) -> bool {
    facts.colour_authoritative
        && authoritative_stage_domain(*facts, complete).is_some_and(|(_, max)| max == complete)
}

fn stage_proves_axis_gate(
    src: &Sources,
    stages: &[StagePartition],
    axis: usize,
    gate: &api::selected::QuestGate,
) -> bool {
    stages
        .get(axis)
        .is_some_and(|stage| stage_proves_gate(src, std::slice::from_ref(stage), gate))
}

fn adjacent_stages_match(
    left_stages: &[StagePartition],
    right_stages: &[StagePartition],
    axis: usize,
) -> bool {
    left_stages.len() == right_stages.len()
        && left_stages
            .iter()
            .zip(right_stages)
            .enumerate()
            .all(|(index, (left, right))| {
                left.varp == right.varp && (index == axis || left.values == right.values)
            })
}

fn adjacent_stage_trajectory(
    src: &Sources,
    left_stages: &[StagePartition],
    left: &Trajectory,
    right_stages: &[StagePartition],
    right: &Trajectory,
    axis: usize,
) -> Option<Trajectory> {
    if !adjacent_stages_match(left_stages, right_stages, axis)
        || left_stages[axis].values.max?.checked_add(1) != right_stages[axis].values.min
        || left.to != right.to
        || left.needs.varps != right.needs.varps
        || left.needs.skills != right.needs.skills
        || left.needs.items != right.needs.items
        || left.needs.worn != right.needs.worn
        || left.needs.members != right.needs.members
        || !left
            .needs
            .quests
            .iter()
            .any(|gate| stage_proves_axis_gate(src, left_stages, axis, gate))
        || !right
            .needs
            .quests
            .iter()
            .any(|gate| stage_proves_axis_gate(src, right_stages, axis, gate))
        || !left
            .needs
            .quests
            .iter()
            .filter(|gate| !stage_proves_axis_gate(src, left_stages, axis, gate))
            .eq(right
                .needs
                .quests
                .iter()
                .filter(|gate| !stage_proves_axis_gate(src, right_stages, axis, gate)))
    {
        return None;
    }
    Some(Trajectory {
        to: left.to,
        ticks: left.ticks.max(right.ticks),
        needs: adjacent_needs(src, left_stages, left, right_stages, right, axis)?,
    })
}

fn adjacent_needs(
    src: &Sources,
    left_stages: &[StagePartition],
    left: &Trajectory,
    right_stages: &[StagePartition],
    right: &Trajectory,
    axis: usize,
) -> Option<Needs> {
    let mut quests = Vec::with_capacity(left.needs.quests.len());
    quests.extend(
        left.needs
            .quests
            .iter()
            .filter(|gate| !stage_proves_axis_gate(src, left_stages, axis, gate))
            .cloned(),
    );
    let stage = &left_stages[axis];
    let signal = stage.varp.strip_prefix('%')?;
    let (quest, _) = src.quest_complete.get(signal)?;
    if src.quest_signals.get(signal) != Some(quest) {
        return None;
    }
    let mut values = stage.values;
    values.max = right_stages[axis].values.max;
    quests.push(api::selected::QuestGate::Window(
        api::selected::StageWindow {
            quest: quest.clone(),
            signal: api::selected::FactKey::new(signal),
            values,
        },
    ));
    let mut needs = Needs {
        varps: left.needs.varps.clone(),
        skills: left.needs.skills.clone(),
        items: left.needs.items.clone(),
        worn: left.needs.worn.clone(),
        quests,
        forbidden_held: left.needs.forbidden_held.clone(),
        forbidden_worn: left.needs.forbidden_worn.clone(),
        members: left.needs.members,
    };
    for (ids, other) in [
        (&mut needs.forbidden_held, &right.needs.forbidden_held),
        (&mut needs.forbidden_worn, &right.needs.forbidden_worn),
    ] {
        ids.extend_from_slice(other);
        ids.sort_unstable();
        ids.dedup();
    }
    Some(needs)
}

/// Add sufficient windows without replacing the exact stage paths. Each
/// union spans consecutive partitions on one signal and preserves every
/// non-stage requirement; work shares the existing bounded alternative cap.
pub(super) fn stage_unions(
    src: &Sources,
    variants: &[Vec<StagePartition>],
    paths: &[Option<Trajectory>],
) -> Vec<Trajectory> {
    let mut unions = Vec::new();
    let Some(first) = variants.first() else {
        return unions;
    };
    let mut order: Vec<_> = (0..variants.len()).collect();
    let mut attempts = 0;
    for axis in 0..first.len() {
        if variants
            .iter()
            .all(|stages| stages[axis].values == first[axis].values)
        {
            continue;
        }
        order.sort_unstable_by(|&left, &right| stage_order_key(variants, left, right, axis));
        for (offset, &start) in order.iter().enumerate() {
            let Some(first_path) = paths.get(start).and_then(Option::as_ref) else {
                continue;
            };
            let mut stages: Option<Vec<StagePartition>> = None;
            let mut previous = None;
            for &next in &order[offset + 1..] {
                if attempts == MAX_ALTERNATIVES {
                    return unions;
                }
                attempts += 1;
                let Some(next_path) = paths.get(next).and_then(Option::as_ref) else {
                    break;
                };
                let current = previous.map_or(first_path, |index| &unions[index]);
                let current_stages = stages.as_deref().unwrap_or(&variants[start]);
                let Some(union) = adjacent_stage_trajectory(
                    src,
                    current_stages,
                    current,
                    &variants[next],
                    next_path,
                    axis,
                ) else {
                    break;
                };
                stages.get_or_insert_with(|| variants[start].clone())[axis]
                    .values
                    .max = variants[next][axis].values.max;
                previous = Some(unions.len());
                unions.push(union);
            }
        }
    }
    unions
}

fn stage_order_key(
    variants: &[Vec<StagePartition>],
    left: usize,
    right: usize,
    axis: usize,
) -> std::cmp::Ordering {
    variants[left]
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != axis)
        .map(|(_, stage)| (&stage.varp, stage.values.min, stage.values.max))
        .cmp(
            variants[right]
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != axis)
                .map(|(_, stage)| (&stage.varp, stage.values.min, stage.values.max)),
        )
        .then_with(|| {
            let left = &variants[left][axis];
            let right = &variants[right][axis];
            (&left.varp, left.values.min, left.values.max).cmp(&(
                &right.varp,
                right.values.min,
                right.values.max,
            ))
        })
}
