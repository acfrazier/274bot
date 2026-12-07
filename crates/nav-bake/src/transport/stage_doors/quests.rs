//! Quest-stage facts: journal completion proofs, their content-authoritative
//! domains, and the comparison windows a quest gate records.
use super::super::rs2_syntax::{lex, CmpOp, Tok};
use super::*;

/// A green journal row proves `progress >= complete`. Equality additionally
/// needs an upper bound across every script, including queues and dialogue.
/// This deliberately over-approximates writes: comparisons also count, and
/// any dynamic or multi-target assignment removes the equality proof.
pub(in crate::transport) fn retain_quest_upper_bounds(
    text: &str,
    quests: &HashMap<String, (api_read::selected::FactKey, i32)>,
    constants: &HashMap<String, i32>,
    exact: &mut HashSet<String>,
) {
    let Some(tokens) = lex(text) else {
        exact.clear();
        return;
    };
    for (index, token) in tokens.iter().enumerate() {
        let Tok::Word(name) = token else {
            continue;
        };
        let Some(varp) = name.strip_prefix('%').filter(|varp| exact.contains(*varp)) else {
            continue;
        };
        let mut after = index + 1;
        while tokens.get(after) == Some(&Tok::Punct(","))
            && matches!(tokens.get(after + 1), Some(Tok::Word(name)) if name.starts_with('%') || name.starts_with('$'))
        {
            after += 2;
        }
        if tokens.get(after) != Some(&Tok::Punct("=")) {
            continue;
        }
        let scalar = match tokens.get(after + 1) {
            Some(Tok::Num(value)) => Some(*value),
            Some(Tok::Word(name)) => name
                .strip_prefix('^')
                .and_then(|name| constants.get(name))
                .copied(),
            _ => None,
        };
        let scalar_ends = matches!(
            tokens.get(after + 2),
            Some(Tok::Punct(";" | ")" | "&" | "|" | ","))
        );
        if after != index + 1
            || index.checked_sub(1).and_then(|index| tokens.get(index)) == Some(&Tok::Punct(","))
            || !scalar_ends
            || !scalar.is_some_and(|value| value <= quests[varp].1)
        {
            exact.remove(varp);
        }
    }
}

/// Content-proven bounds for a quest signal. Journal authority is separate:
/// a shared journal row cannot prove which underlying signal is complete.
#[derive(Debug, Clone, Copy)]
pub(in crate::transport) struct QuestStageFacts {
    pub(in crate::transport) colour_authoritative: bool,
    pub(in crate::transport) stage_domain: Option<api_read::selected::InclusiveRange>,
    pub(in crate::transport) transmission: api_read::game_data::Transmission,
}

pub(in crate::transport) fn authoritative_stage_domain(
    facts: QuestStageFacts,
    complete: i32,
) -> Option<(i32, i32)> {
    if facts.transmission != api_read::game_data::Transmission::NotTransmitted || complete <= 0 {
        return None;
    }
    let domain = facts.stage_domain?;
    let (Some(min), Some(max)) = (domain.min, domain.max) else {
        return None;
    };
    (min == 0 && max >= complete).then_some((min, max))
}

/// The exact interval on which a comparison has the selected branch value.
/// A disjoint complement (for an interior `=`/`!`) has no single safe window.
pub(in crate::transport) fn comparison_window(
    op: CmpOp,
    branch_value: bool,
    threshold: i32,
    domain_min: i32,
    domain_max: i32,
) -> Option<api_read::selected::InclusiveRange> {
    let interval = match (op, branch_value) {
        (CmpOp::Eq, true) | (CmpOp::Ne, false) => Some((threshold, threshold)),
        (CmpOp::Eq, false) | (CmpOp::Ne, true) => {
            except_threshold_window(threshold, domain_min, domain_max)
        }
        (CmpOp::Lt, true) | (CmpOp::Ge, false) => Some((domain_min, threshold.checked_sub(1)?)),
        (CmpOp::Lt, false) | (CmpOp::Ge, true) => Some((threshold, domain_max)),
        (CmpOp::Le, true) | (CmpOp::Gt, false) => Some((domain_min, threshold)),
        (CmpOp::Le, false) | (CmpOp::Gt, true) => Some((threshold.checked_add(1)?, domain_max)),
    }?;
    let (min, max) = (interval.0.max(domain_min), interval.1.min(domain_max));
    (min <= max).then_some(api_read::selected::InclusiveRange {
        min: Some(min),
        max: Some(max),
    })
}

/// The domain with the single threshold value excluded: the window an `=`/`!`
/// comparison keeps when the taken branch is its complement.
fn except_threshold_window(threshold: i32, domain_min: i32, domain_max: i32) -> Option<(i32, i32)> {
    if threshold < domain_min || threshold > domain_max {
        Some((domain_min, domain_max))
    } else if threshold == domain_min {
        Some((domain_min.checked_add(1)?, domain_max))
    } else if threshold == domain_max {
        Some((domain_min, domain_max.checked_sub(1)?))
    } else {
        None
    }
}

pub(in crate::transport) fn comparison_value(
    op: CmpOp,
    min: i32,
    max: i32,
    threshold: i32,
) -> Option<bool> {
    if op == CmpOp::Eq || op == CmpOp::Ne {
        return equality_value(op, min, max, threshold);
    }
    let (all_true, all_false) = match op {
        CmpOp::Lt => (max < threshold, min >= threshold),
        CmpOp::Le => (max <= threshold, min > threshold),
        CmpOp::Gt => (min > threshold, max <= threshold),
        CmpOp::Ge => (min >= threshold, max < threshold),
        CmpOp::Eq | CmpOp::Ne => (false, false),
    };
    if all_true {
        Some(true)
    } else if all_false {
        Some(false)
    } else {
        None
    }
}

fn equality_value(op: CmpOp, min: i32, max: i32, threshold: i32) -> Option<bool> {
    if min == max {
        Some(if op == CmpOp::Eq {
            min == threshold
        } else {
            min != threshold
        })
    } else if threshold < min || threshold > max {
        Some(op == CmpOp::Ne)
    } else {
        None
    }
}
