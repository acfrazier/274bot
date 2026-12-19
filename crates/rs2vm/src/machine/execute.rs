use super::*;
pub(super) use crate::world::buffer_growth as growth;
pub(super) use compare::state_eq;
pub(super) use stack::{known, pop, pop_args, pop_array, pop_text};

mod accounting;
mod choice;
mod compare;
mod dispatch;
mod entry;
mod stack;

pub(super) enum Step {
    Next,
    Returned,
    End(End),
    Split(Vec<State>),
}
pub(super) enum Stop {
    Path(End),
    Entry(EntryFailure),
}
impl From<End> for Stop {
    fn from(end: End) -> Self {
        Self::Path(end)
    }
}
impl From<EntryFailure> for Stop {
    fn from(e: EntryFailure) -> Self {
        Self::Entry(e)
    }
}
pub(super) type ExecResult<T> = Result<T, Stop>;
pub(super) struct Exec<'a, 'b> {
    pub machine: &'a Machine<'b>,
    pub view: View,
    pub limits: Limits,
    pub entry: ScriptId,
    pub arena: Arena,
    atom_index: std::collections::HashMap<Atom, AtomId>,
    expr_index: std::collections::HashMap<Expr, ExprId>,
    pub stats: RunStats,
    pub audit: TransferAudit,
    choices: Vec<Option<Choice>>,
}
pub(super) fn unsupported(site: Site, reason: &'static str) -> End {
    End::Unsupported(Fault {
        reason: reason.into(),
        at: site,
    })
}
pub(super) fn engine(site: Site, reason: &'static str) -> End {
    End::EngineError(Fault {
        reason: reason.into(),
        at: site,
    })
}
fn result(st: State, end: End) -> PathResult {
    PathResult {
        end,
        at: st.at,
        chain: st.frames.iter().filter_map(|f| f.called).collect(),
        conds: st.conds,
        effects: st.effects,
        player: st.player,
        ticks: st.ticks,
        ops: st.ops,
        world_reads_after_suspend: st.world_reads_after_suspend,
        modal: st.modal,
        ints: st.ints,
        strings: st.strings,
        transfers: st.transfers,
        trail: st.trail,
    }
}
pub(super) fn run(
    machine: &Machine<'_>,
    entry: Entry,
    view: View,
    limits: Limits,
) -> Result<Run, EntryFailure> {
    let site = Site {
        script: entry.script,
        pc: 0,
    };
    let mut e = Exec {
        machine,
        view,
        limits,
        entry: entry.script,
        arena: Arena::default(),
        atom_index: std::collections::HashMap::new(),
        expr_index: std::collections::HashMap::new(),
        stats: RunStats {
            paths: 1,
            ..RunStats::default()
        },
        audit: TransferAudit::default(),
        choices: Vec::new(),
    };
    if limits.paths < 1 {
        return Err(e.failure("paths", limits.paths, 1, site));
    }
    let player = entry.stand.map_or(
        PlayerPos::Rel {
            dx: 0,
            dlevel: 0,
            dz: 0,
        },
        PlayerPos::Tile,
    );
    let state = match e.initial(entry, site) {
        Ok(state) => state,
        Err(Stop::Entry(failure)) => return Err(failure),
        Err(Stop::Path(end)) => return end_run(e, end, site, player),
    };
    e.charge(std::mem::size_of::<State>(), site)?;
    let mut pending = vec![state];
    let mut ended = Vec::new();
    while !pending.is_empty() {
        let mut parked = Vec::new();
        drain(&mut e, &mut pending, &mut parked, &mut ended)?;
        e.erase(&mut parked, &mut ended);
        pending = parked;
    }
    e.erase(&mut Vec::new(), &mut ended);
    Ok(Run {
        paths: ended,
        arena: e.arena,
        stats: e.stats,
        transfers: e.audit,
    })
}
fn end_run(
    mut e: Exec<'_, '_>,
    end: End,
    site: Site,
    player: PlayerPos,
) -> Result<Run, EntryFailure> {
    if matches!(end, End::Unsupported(_)) {
        e.audit.unsupported_prefixes += 1;
    }
    e.charge(std::mem::size_of::<PathResult>(), site)?;
    Ok(Run {
        paths: vec![PathResult {
            end,
            at: site,
            chain: Vec::new(),
            conds: Vec::new(),
            effects: Vec::new(),
            player,
            ticks: Ticks::default(),
            ops: OpCount::default(),
            world_reads_after_suspend: 0,
            modal: Modal::default(),
            ints: Vec::new(),
            strings: Vec::new(),
            transfers: e.audit,
            trail: Vec::new(),
        }],
        arena: e.arena,
        stats: e.stats,
        transfers: e.audit,
    })
}
fn drain(
    e: &mut Exec<'_, '_>,
    pending: &mut Vec<State>,
    parked: &mut Vec<State>,
    ended: &mut Vec<PathResult>,
) -> Result<(), EntryFailure> {
    while let Some(mut st) = pending.pop() {
        loop {
            match e.dispatch(&mut st) {
                Ok(Step::Next) => {}
                Ok(Step::Returned) => {
                    e.reserve(parked, 1, st.at)?;
                    parked.push(st);
                    break;
                }
                Ok(Step::End(end)) | Err(Stop::Path(end)) => {
                    retire(e, st, end, ended)?;
                    break;
                }
                Ok(Step::Split(mut states)) => {
                    e.reserve(pending, states.len(), st.at)?;
                    pending.append(&mut states);
                    break;
                }
                Err(Stop::Entry(failure)) => return Err(failure),
            }
        }
    }
    Ok(())
}
fn retire(
    e: &mut Exec<'_, '_>,
    mut st: State,
    end: End,
    ended: &mut Vec<PathResult>,
) -> Result<(), EntryFailure> {
    if matches!(end, End::Unsupported(_)) {
        e.audit.unsupported_prefixes += 1;
        st.transfers.unsupported_prefixes += 1;
    }
    e.reserve(ended, 1, st.at)?;
    let frames = st.frames.iter().filter(|f| f.called.is_some()).count();
    e.charge(frames * std::mem::size_of::<Site>(), st.at)?;
    ended.push(result(st, end));
    Ok(())
}
impl Exec<'_, '_> {
    pub fn failure(&self, bound: &'static str, limit: u64, count: u64, at: Site) -> EntryFailure {
        EntryFailure {
            entry: self.entry,
            bound,
            limit,
            count,
            at,
        }
    }
    pub fn charge(&mut self, bytes: usize, site: Site) -> Result<(), EntryFailure> {
        let count = self.stats.bytes.saturating_add(bytes as u64);
        if count > self.limits.bytes {
            return Err(self.failure("bytes", self.limits.bytes, count, site));
        }
        self.stats.bytes = count;
        Ok(())
    }
    pub(super) fn reserve<T>(
        &mut self,
        values: &mut Vec<T>,
        additional: usize,
        at: Site,
    ) -> Result<(), EntryFailure> {
        if let Some((additional, bytes)) = growth(values, additional) {
            self.charge(bytes, at)?;
            values.reserve_exact(additional);
        }
        Ok(())
    }
    pub(super) fn overlay<T>(
        &mut self,
        st: &mut State,
        operation: impl FnOnce(
            &mut WorldOverlay,
            &dyn World,
            &mut crate::world::ByteBudget,
        ) -> Result<T, crate::world::WorldError>,
    ) -> ExecResult<T> {
        let mut budget = crate::world::ByteBudget {
            limit: self.limits.bytes,
            used: self.stats.bytes,
        };
        let value = operation(&mut st.world, self.machine.world, &mut budget);
        self.stats.bytes = budget.used;
        match value {
            Ok(value) => Ok(value),
            Err(crate::world::WorldError::ByteLimit { limit, count }) => {
                Err(self.failure("bytes", limit, count, st.at).into())
            }
            Err(error) => Err(super::transfers::world_end(st.at, error).into()),
        }
    }
    pub fn copy(&mut self, st: &State) -> Result<State, EntryFailure> {
        let upper = self.stats.bytes.saturating_add(st.owned_bytes() as u64);
        if upper > self.limits.bytes {
            return Err(self.failure("bytes", self.limits.bytes, upper, st.at));
        }
        let copied = st.clone();
        self.stats.bytes = self.stats.bytes.saturating_add(copied.owned_bytes() as u64);
        Ok(copied)
    }
    pub(super) fn copy_without_loops(&mut self, st: &mut State) -> Result<State, EntryFailure> {
        let loops = std::mem::take(&mut st.loops);
        let copied = self.copy(st);
        st.loops = loops;
        copied
    }
    fn copy_with_domains(
        &mut self,
        st: &mut State,
        domains: domains::Domains,
    ) -> Result<State, EntryFailure> {
        let old = std::mem::take(&mut st.domains);
        let copied = self.copy(st);
        st.domains = old;
        copied.map(|mut child| {
            child.domains = domains;
            child
        })
    }
    pub fn expr(&mut self, expr: Expr, site: Site) -> Result<Value, EntryFailure> {
        if let Some(&id) = self.expr_index.get(&expr) {
            return Ok(Value::Sym(id));
        }
        if let Some((additional, bytes)) = growth(&self.arena.exprs, 1) {
            self.charge(bytes, site)?;
            self.arena.exprs.reserve_exact(additional);
        }
        let id = ExprId(self.arena.exprs.len() as u32);
        let old_cap = self.expr_index.capacity();
        if self.expr_index.len() == old_cap {
            let next_cap = old_cap.saturating_mul(2).max(4);
            let delta = next_cap.saturating_sub(old_cap);
            self.charge(delta * (std::mem::size_of::<(Expr, ExprId)>() + 1), site)?;
            self.expr_index.reserve(1);
        }
        self.expr_index.insert(expr.clone(), id);
        self.arena.exprs.push(expr);
        Ok(Value::Sym(id))
    }
    pub fn atom(&mut self, atom: Atom) -> Result<Value, EntryFailure> {
        let site = atom.site;
        let id = if let Some(&id) = self.atom_index.get(&atom) {
            id
        } else {
            if let Some((additional, bytes)) = growth(&self.arena.atoms, 1) {
                self.charge(bytes, site)?;
                self.arena.atoms.reserve_exact(additional);
            }
            let id = AtomId(self.arena.atoms.len() as u32);
            let old_cap = self.atom_index.capacity();
            if self.atom_index.len() == old_cap {
                let next_cap = old_cap.saturating_mul(2).max(4);
                let delta = next_cap.saturating_sub(old_cap);
                self.charge(delta * (std::mem::size_of::<(Atom, AtomId)>() + 1), site)?;
                self.atom_index.reserve(1);
            }
            self.atom_index.insert(atom.clone(), id);
            self.arena.atoms.push(atom);
            id
        };
        self.expr(Expr::Atom(id), site)
    }
    pub fn observe(
        &mut self,
        st: &mut State,
        kind: AtomKind,
        class: CondClass,
        bounds: (i32, i32),
        fresh: bool,
    ) -> Result<Value, EntryFailure> {
        let nth = if fresh {
            if let Some((_, n)) = st.reads.iter_mut().find(|(s, _)| *s == st.at) {
                *n += 1;
                *n
            } else {
                self.reserve(&mut st.reads, 1, st.at)?;
                st.reads.push((st.at, 0));
                0
            }
        } else {
            0
        };
        let site = if fresh { st.at } else { Site::default() };
        let stable = matches!(kind, AtomKind::Members | AtomKind::Uid)
            || matches!(kind,AtomKind::Varp(id) if self.machine.program.packs.varps.get(&id).is_some_and(|v|v.protect));
        self.atom(Atom {
            kind,
            epoch: if stable { 0 } else { st.epoch },
            nth,
            site,
            class,
            bounds,
        })
    }
    pub fn push(&mut self, st: &mut State, value: Value) -> ExecResult<()> {
        self.reserve(&mut st.ints, 1, st.at)?;
        st.ints.push(value);
        Ok(())
    }
    pub fn push_text(&mut self, st: &mut State, value: Text) -> ExecResult<()> {
        self.reserve(&mut st.strings, 1, st.at)?;
        st.strings.push(value);
        Ok(())
    }
    pub fn effect(&mut self, st: &mut State, effect: Effect) -> ExecResult<()> {
        self.reserve(&mut st.effects, 1, st.at)?;
        st.effects.push(EffectRecord {
            effect,
            site: st.at,
            ticks: st.ticks,
        });
        Ok(())
    }
    pub(super) fn clone_text(&mut self, text: &Text, at: Site) -> Result<Text, EntryFailure> {
        self.charge(text.bytes(), at)?;
        Ok(text.clone())
    }
    fn narrow(
        &mut self,
        st: &State,
        pred: &Pred,
        truth: bool,
    ) -> ExecResult<Option<domains::Domains>> {
        self.charge(st.domains.clone_bytes(), st.at)?;
        let mut narrowed = st.domains.clone();
        let mut budget = crate::world::ByteBudget {
            limit: self.limits.bytes,
            used: self.stats.bytes,
        };
        let outcome = domains::assume_bounded(&self.arena, &mut narrowed, pred, truth, &mut budget);
        self.stats.bytes = budget.used;
        match outcome {
            Ok(true) => Ok(Some(narrowed)),
            Ok(false) => Ok(None),
            Err(crate::world::WorldError::ByteLimit { limit, count }) => {
                Err(self.failure("bytes", limit, count, st.at).into())
            }
            Err(error) => Err(super::transfers::world_end(st.at, error).into()),
        }
    }
    pub fn split(&mut self, st: &mut State, pred: Pred) -> ExecResult<Vec<State>> {
        let mut arms = [None, None];
        let mut len = 0;
        for truth in [false, true] {
            if domains::recorded(&st.conds, &pred).is_some_and(|known| known != truth) {
                continue;
            }
            if let Some(narrowed) = self.narrow(st, &pred, truth)? {
                arms[len] = Some((truth, narrowed));
                len += 1;
            }
        }
        let choice = if len > 1 {
            Some(self.new_choice(st, len)?)
        } else {
            None
        };
        self.charge(len * std::mem::size_of::<State>(), st.at)?;
        let mut states = Vec::with_capacity(len);
        for (n, (truth, narrowed)) in arms.into_iter().flatten().enumerate() {
            let mut child = self.copy_with_domains(st, narrowed)?;
            if let Some((id, chain)) = &choice {
                self.charge(pred.bytes(), st.at)?;
                self.mark_choice(&mut child, pred.clone(), truth, (*id, n as u16), chain)?;
            }
            self.push(&mut child, Value::Known(i32::from(truth)))?;
            states.push(child);
        }
        Ok(states)
    }
}
