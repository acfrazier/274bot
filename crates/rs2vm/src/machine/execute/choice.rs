use super::compare::{result_eq, state_eq};
use super::*;
use crate::world::buffer_growth as growth;

impl Exec<'_, '_> {
    pub(super) fn new_choice(&mut self, st: &State, arity: usize) -> ExecResult<(u32, Vec<Site>)> {
        let count = self.stats.paths.saturating_add(arity as u64 - 1);
        self.check_choice_limits(st, arity, count)?;
        let chain = called_sites(st).collect::<Vec<_>>();
        self.charge(chain.len() * std::mem::size_of::<Site>(), st.at)?;
        let growth = growth(&self.choices, 1);
        self.charge(fork_snapshot_bytes(&growth, st), st.at)?;
        self.stats.paths = count;
        let id = self.choices.len() as u32;
        if let Some((additional, _)) = growth {
            self.choices.reserve_exact(additional);
        }
        self.choices.push(Some(snapshot_choice(st, arity)));
        Ok((id, chain))
    }
    pub(super) fn mark_choice(
        &mut self,
        child: &mut State,
        pred: Pred,
        truth: bool,
        mark: (u32, u16),
        chain: &[Site],
    ) -> ExecResult<()> {
        self.reserve(&mut child.conds, 1, child.at)?;
        self.reserve(&mut child.trail, 1, child.at)?;
        child.conds.push(Cond {
            class: domains::pred_class(&self.arena, &pred),
            pred,
            truth,
            site: child.at,
            choice: mark.0,
        });
        child.trail.push(mark);
        if let Some((_, count)) = child.forks.iter_mut().find(|(c, _)| c.as_slice() == chain) {
            *count += 1;
        } else {
            self.reserve(&mut child.forks, 1, child.at)?;
            self.charge(std::mem::size_of_val(chain), child.at)?;
            child.forks.push((chain.to_vec(), 1));
        }
        Ok(())
    }
    /// Merge sibling paths that share a fully explored choice back into one path.
    pub(super) fn erase(&mut self, live: &mut Vec<State>, ended: &mut Vec<PathResult>) {
        for id in (0..self.choices.len()).rev() {
            if !self.erase_live(id as u32, live, ended) {
                self.erase_ended(id as u32, live, ended);
            }
        }
    }
    fn check_choice_limits(&self, st: &State, arity: usize, count: u64) -> ExecResult<()> {
        if count > self.limits.paths {
            return Err(self
                .failure("paths", self.limits.paths, count, st.at)
                .into());
        }
        if arity > usize::from(u16::MAX) {
            return Err(unsupported(st.at, "choice has too many successors").into());
        }
        if fork_count_at(st) >= self.limits.forks_per_site {
            return Err(End::BoundReached(Fault {
                reason: "fork-site limit".into(),
                at: st.at,
            })
            .into());
        }
        Ok(())
    }
    fn erase_live(&mut self, id: u32, live: &mut Vec<State>, ended: &[PathResult]) -> bool {
        let Some(choice) = self.choices[id as usize].as_ref() else {
            return false;
        };
        let members = live.iter().filter(|s| marks_choice(&s.trail, id));
        let results = ended.iter().filter(|s| marks_choice(&s.trail, id));
        if !live_ready(choice, id, members.clone(), results) {
            return false;
        }
        let mut first = None;
        if let Some(p) = live.iter().position(|s| marks_choice(&s.trail, id)) {
            if members
                .clone()
                .all(|s| state_eq(&live[p], s, self.view, None))
            {
                first = Some(p);
            }
        }
        let Some(first) = first else {
            return true;
        };
        let (ops, transfers) = merge_ops(members);
        let Some(choice) = self.choices[id as usize].take() else {
            return true;
        };
        let state = &mut live[first];
        state.conds = choice.conds;
        state.domains = choice.domains;
        state.trail = choice.trail;
        state.ops = ops;
        state.transfers = transfers;
        remove_marked(live, id, first);
        true
    }
    fn erase_ended(&mut self, id: u32, live: &[State], ended: &mut Vec<PathResult>) {
        let Some(choice) = self.choices[id as usize].as_ref() else {
            return;
        };
        let members = live.iter().filter(|s| marks_choice(&s.trail, id));
        let results = ended.iter().filter(|s| marks_choice(&s.trail, id));
        if !ended_ready(choice, id, members, results.clone()) {
            return;
        }
        let mut first = None;
        if let Some(p) = ended.iter().position(|s| marks_choice(&s.trail, id)) {
            if results.clone().all(|s| result_eq(&ended[p], s, self.view)) {
                first = Some(p);
            }
        }
        let Some(first) = first else {
            return;
        };
        let (ops, transfers) = merge_ops_ended(results);
        let Some(choice) = self.choices[id as usize].take() else {
            return;
        };
        let state = &mut ended[first];
        state.conds = choice.conds;
        state.trail = choice.trail;
        state.ops = ops;
        state.transfers = transfers;
        remove_marked_ended(ended, id, first);
    }
}
fn called_sites(st: &State) -> impl Iterator<Item = Site> + '_ {
    st.frames
        .iter()
        .filter_map(|f| f.called)
        .chain(std::iter::once(st.at))
}
fn fork_count_at(st: &State) -> u32 {
    st.forks
        .iter()
        .find(|(c, _)| c.iter().copied().eq(called_sites(st)))
        .map_or(0, |(_, n)| *n)
}
fn fork_snapshot_bytes(growth: &Option<(usize, usize)>, st: &State) -> usize {
    growth.map_or(0, |(_, bytes)| bytes)
        + st.conds.len() * std::mem::size_of::<Cond>()
        + st.conds.iter().map(|c| c.pred.bytes()).sum::<usize>()
        + st.domains.clone_bytes()
        + st.trail.len() * std::mem::size_of::<(u32, u16)>()
}
fn snapshot_choice(st: &State, arity: usize) -> Choice {
    Choice {
        arity: arity as u16,
        depth: st.frames.len(),
        conds: st.conds.clone(),
        domains: st.domains.clone(),
        trail: st.trail.clone(),
    }
}
fn marks_choice(trail: &[(u32, u16)], id: u32) -> bool {
    trail.iter().any(|(c, _)| *c == id)
}
fn unique_successors<'a>(
    trails: impl Iterator<Item = &'a Vec<(u32, u16)>> + Clone,
    id: u32,
    arity: u16,
) -> bool {
    (0..arity).all(|n| successor_count(trails.clone(), id, n) == 1)
}
fn successor_count<'a>(
    trails: impl Iterator<Item = &'a Vec<(u32, u16)>>,
    id: u32,
    n: u16,
) -> usize {
    trails.filter(|trail| marks_successor(trail, id, n)).count()
}
fn marks_successor(trail: &[(u32, u16)], id: u32, n: u16) -> bool {
    trail.iter().any(|(c, k)| *c == id && *k == n)
}
fn live_ready<'a>(
    choice: &Choice,
    id: u32,
    members: impl Iterator<Item = &'a State> + Clone,
    mut results: impl Iterator<Item = &'a PathResult>,
) -> bool {
    members.clone().count() == usize::from(choice.arity)
        && results.next().is_none()
        && members.clone().all(|s| s.frames.len() < choice.depth)
        && unique_successors(members.map(|s| &s.trail), id, choice.arity)
}
fn ended_ready<'a>(
    choice: &Choice,
    id: u32,
    mut members: impl Iterator<Item = &'a State>,
    results: impl Iterator<Item = &'a PathResult> + Clone,
) -> bool {
    members.next().is_none()
        && results.clone().count() == usize::from(choice.arity)
        && unique_successors(results.map(|s| &s.trail), id, choice.arity)
}
fn merge_ops<'a>(members: impl Iterator<Item = &'a State> + Clone) -> (OpCount, TransferAudit) {
    let min = members.clone().map(|s| s.ops.min).min().unwrap_or(0);
    let transfers = members
        .clone()
        .fold(TransferAudit::default(), |mut all, state| {
            all.merge(state.transfers);
            all
        });
    let max = members.map(|s| s.ops.max).max().unwrap_or(0);
    (OpCount { min, max }, transfers)
}
fn merge_ops_ended<'a>(
    results: impl Iterator<Item = &'a PathResult> + Clone,
) -> (OpCount, TransferAudit) {
    let min = results.clone().map(|s| s.ops.min).min().unwrap_or(0);
    let transfers = results
        .clone()
        .fold(TransferAudit::default(), |mut all, state| {
            all.merge(state.transfers);
            all
        });
    let max = results.map(|s| s.ops.max).max().unwrap_or(0);
    (OpCount { min, max }, transfers)
}
fn remove_marked(live: &mut Vec<State>, id: u32, first: usize) {
    for i in (first + 1..live.len()).rev() {
        if marks_choice(&live[i].trail, id) {
            live.remove(i);
        }
    }
}
fn remove_marked_ended(ended: &mut Vec<PathResult>, id: u32, first: usize) {
    for i in (first + 1..ended.len()).rev() {
        if marks_choice(&ended[i].trail, id) {
            ended.remove(i);
        }
    }
}
