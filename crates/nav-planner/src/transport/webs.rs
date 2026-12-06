use super::EdgeFacts;

/// `oplocu` option used to use a held knife on slashable webs.
pub const WEB_USE_OPTION: i32 = 0;

/// Select the action a live web should use from its matching packed action
/// edges. A qualifying worn Slash takes precedence; the held knife is the
/// fallback. `qualifies` is shared with the planner's strict edge gate and
/// the follower's current snapshot gate.
pub(crate) fn select_web_action<'a, 'b, E, F>(
    candidates: impl Iterator<Item = E>,
    edge: F,
    mut qualifies: impl FnMut(E) -> bool,
) -> Option<E>
where
    E: EdgeFacts<'a>,
    F: EdgeFacts<'b>,
{
    if !edge.is_slashable_web() {
        return None;
    }

    let mut knife = None;
    let mut slash = None;
    for candidate in candidates {
        if !same_web_crossing(edge, candidate) {
            continue;
        }
        match candidate.option() {
            WEB_USE_OPTION if !candidate.item_req().is_empty() => knife = Some(candidate),
            1 if candidate.item_req().is_empty() && !candidate.worn_req().is_empty() => {
                slash = Some(candidate);
            }
            _ => {}
        }
    }

    if let Some(candidate) = slash {
        if qualifies(candidate) {
            return Some(candidate);
        }
    }
    if let Some(candidate) = knife {
        if qualifies(candidate) {
            return Some(candidate);
        }
    }
    None
}

fn same_web_crossing<'a, 'b>(a: impl EdgeFacts<'a>, b: impl EdgeFacts<'b>) -> bool {
    a.is_slashable_web()
        && b.is_slashable_web()
        && a.at() == b.at()
        && a.to() == b.to()
        && a.dir() == b.dir()
        && a.ticks() == b.ticks()
        && a.open_loc_id() == b.open_loc_id()
}
