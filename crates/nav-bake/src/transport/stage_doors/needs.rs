//! The requirements an evaluated path reads, the three-valued condition
//! result, and the helpers that pick the cheaper proof of two.
use super::super::rs2_syntax::{CmpOp, Expr};
use super::*;

/// Requirements an evaluated path reads (see the module comment).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::transport) struct Needs {
    pub(in crate::transport) varps: Vec<(i32, i32)>,
    pub(in crate::transport) skills: Vec<(i32, i32)>,
    pub(in crate::transport) items: Vec<(i32, i32)>,
    pub(in crate::transport) worn: Vec<(i32, i32)>,
    pub(in crate::transport) quests: Vec<api_read::selected::QuestGate>,
    pub(in crate::transport) forbidden_held: Vec<i32>,
    pub(in crate::transport) forbidden_worn: Vec<i32>,
    pub(in crate::transport) members: bool,
}

impl Needs {
    pub(in crate::transport) fn merge(&mut self, other: Needs) {
        self.varps.extend(other.varps);
        self.skills.extend(other.skills);
        self.items.extend(other.items);
        self.worn.extend(other.worn);
        self.quests.extend(other.quests);
        self.forbidden_held.extend(other.forbidden_held);
        self.forbidden_worn.extend(other.forbidden_worn);
        self.members |= other.members;
    }
}

/// Each key's largest minimum, sorted.
pub(in crate::transport) fn max_per_key(pairs: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut by: HashMap<i32, i32> = HashMap::new();
    for &(k, v) in pairs {
        let e = by.entry(k).or_insert(v);
        *e = (*e).max(v);
    }
    let mut out: Vec<_> = by.into_iter().collect();
    out.sort_unstable();
    out
}

/// A three-valued condition result with the requirements behind it.
pub(in crate::transport) struct Cond {
    pub(in crate::transport) value: Option<bool>,
    pub(in crate::transport) needs: Needs,
}

impl Cond {
    pub(in crate::transport) fn known(value: bool) -> Self {
        Cond {
            value: Some(value),
            needs: Needs::default(),
        }
    }

    pub(in crate::transport) fn unknown() -> Self {
        Cond {
            value: None,
            needs: Needs::default(),
        }
    }
}

/// Of two conditions with the same outcome, the one whose requirements
/// are cheaper for the bot to hold: none, then quest progress, then levels
/// and world membership, then items it must carry or wear.
pub(in crate::transport) fn cheaper(a: Cond, b: Cond) -> Cond {
    let cost = |n: &Needs| {
        n.varps.len()
            + n.quests.len()
            + 2 * n.skills.len()
            + usize::from(n.members) * 2
            + 4 * (n.items.len() + n.worn.len() + n.forbidden_held.len() + n.forbidden_worn.len())
    };
    if cost(&b.needs) < cost(&a.needs) {
        b
    } else {
        a
    }
}

pub(in crate::transport) fn both(value: bool, a: Cond, b: Cond) -> Cond {
    let mut needs = a.needs;
    needs.merge(b.needs);
    Cond {
        value: Some(value),
        needs,
    }
}

/// `x <op> c` for an `x` past every threshold, and the smallest `x` with
/// the same outcome.
pub(in crate::transport) fn past_threshold(op: CmpOp, c: i32) -> (bool, i32) {
    match op {
        CmpOp::Ge => (true, c),
        CmpOp::Lt => (false, c),
        CmpOp::Gt | CmpOp::Ne => (true, c.saturating_add(1)),
        CmpOp::Le | CmpOp::Eq => (false, c.saturating_add(1)),
    }
}

pub(in crate::transport) fn stat_id(args: &[Expr]) -> Option<i32> {
    let [Expr::Word(name)] = args else {
        return None;
    };
    STATS.iter().position(|s| s == name).map(|i| i as i32)
}
