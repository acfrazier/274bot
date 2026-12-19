use super::domains;
use super::effects::{Cond, EffectRecord, Modal, PlayerPos};
use super::values::{Arena, Atom, CondClass, Text, Value};
use super::TransferAudit;
use crate::world::LocObj;
use crate::{Coord, OpCount, ScriptId, Site, Ticks};

/// A located engine fault, unsupported transfer, or path bound.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{reason} at script {script} instruction {pc}", script=.at.script.0,pc=.at.pc)]
pub struct Fault {
    /// Why execution stopped.
    pub reason: std::borrow::Cow<'static, str>,
    /// Instruction that could not continue.
    pub at: Site,
}
/// A path's terminal state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// The entry returned.
    Finished,
    /// The first input pause, after cancellation.
    AwaitingInput,
    /// The engine can throw at this instruction.
    EngineError(Fault),
    /// The machine cannot prove the transfer.
    Unsupported(Fault),
    /// A path-local analysis cap.
    BoundReached(Fault),
}
/// One complete or fail-closed path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathResult {
    /// Terminal outcome.
    pub end: End,
    /// Last dispatched instruction.
    pub at: Site,
    /// Call sites, outermost first.
    pub chain: Vec<Site>,
    /// Full recorded path conditions.
    pub conds: Vec<Cond>,
    /// Ordered engine effects.
    pub effects: Vec<EffectRecord>,
    /// Final position.
    pub player: PlayerPos,
    /// Elapsed tick range.
    pub ticks: Ticks,
    /// Dispatched instruction range.
    pub ops: OpCount,
    /// Loc reads that depend on entry assumption 5.
    pub world_reads_after_suspend: u32,
    /// Modal state after terminal transfers.
    pub modal: Modal,
    /// Integer stack at the end, useful for procedure oracles.
    pub ints: Vec<Value>,
    /// String stack at the end, useful for procedure oracles.
    pub strings: Vec<Text>,
    /// Transfers for the represented path cohort; joins add the successor counts.
    pub transfers: TransferAudit,
    pub(crate) trail: Vec<(u32, u16)>,
}
/// Entry execution inputs.
#[derive(Debug)]
pub struct Entry {
    /// First script.
    pub script: ScriptId,
    /// Known procedure arguments. Missing arguments become input atoms.
    pub ints: Vec<Value>,
    /// Known string arguments. Missing arguments become unknown strings.
    pub strings: Vec<Text>,
    /// Primary active loc for an operation trigger.
    pub active_loc: Option<LocObj>,
    /// Player's tile, or an unknown stand.
    pub stand: Option<Coord>,
    /// Protected player access at entry.
    pub protected: bool,
}
impl Entry {
    /// Start an operation or procedure with protected player access.
    pub fn new(script: ScriptId) -> Self {
        Self {
            script,
            ints: Vec::new(),
            strings: Vec::new(),
            active_loc: None,
            stand: None,
            protected: true,
        }
    }
}
/// Monotonic entry counters, unchanged by joins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunStats {
    /// Paths created, including paths later joined.
    pub paths: u64,
    /// Instructions dispatched over all paths.
    pub instructions: u64,
    /// Cumulative entry-owned allocation bytes, including freed snapshots.
    pub bytes: u64,
}
/// Bounds for one entry. A limit failure discards all entry results.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Maximum paths ever created.
    pub paths: u64,
    /// Maximum total dispatched instructions.
    pub instructions: u64,
    /// Maximum cumulative allocation bytes.
    pub bytes: u64,
    /// Maximum forks at one instruction and call chain on one path.
    pub forks_per_site: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            paths: 2_048,
            instructions: 65_536,
            bytes: 16 * 1024 * 1024,
            forks_per_site: 64,
        }
    }
}
/// Failure of an entire entry, with no partial results.
#[derive(Debug, thiserror::Error)]
#[error("entry {entry:?}: {bound} limit {limit}, count {count}, at {at:?}")]
pub struct EntryFailure {
    /// Entry script.
    pub entry: ScriptId,
    /// Analysis bound name.
    pub bound: &'static str,
    /// Configured limit.
    pub limit: u64,
    /// Required count that crossed the limit.
    pub count: u64,
    /// Crossing instruction.
    pub at: Site,
}
/// All outcomes of an entry and the symbols used by them.
#[derive(Debug)]
pub struct Run {
    /// Every terminal outcome, including unsupported prefixes.
    pub paths: Vec<PathResult>,
    /// Entry-local expressions and observations.
    pub arena: Arena,
    /// Monotonic work and allocation counters.
    pub stats: RunStats,
    /// Applied transfer evidence.
    pub transfers: TransferAudit,
}
impl Run {
    /// Resolve a plain observation.
    pub fn atom_of(&self, value: Value) -> Option<&Atom> {
        self.arena.atom_of(value)
    }
    /// Paths not proved disjoint from a proposed edge condition.
    pub fn rivals(&self, conds: &[Cond]) -> Vec<&PathResult> {
        let prepared = domains::PreparedConds::new(&self.arena, conds);
        self.paths
            .iter()
            .filter(|p| !prepared.disjoint_from(&self.arena, &p.conds))
            .collect()
    }
    /// Whether every possible rival has the caller's required outcome.
    pub fn covered(&self, index: usize, same: impl Fn(&PathResult) -> bool) -> bool {
        self.paths
            .get(index)
            .is_some_and(|p| self.rivals(&p.conds).into_iter().all(same))
    }
    /// Remove usable conditions only while every rival retains the required outcome.
    pub fn generalise(
        &self,
        index: usize,
        same: impl Fn(&PathResult) -> bool,
        order: impl Fn(&Cond) -> u32,
    ) -> Vec<Cond> {
        let Some(p) = self.paths.get(index) else {
            return Vec::new();
        };
        let mut conds: Vec<_> = p
            .conds
            .iter()
            .filter(|c| c.class <= CondClass::Input)
            .cloned()
            .collect();
        let mut priority: Vec<_> = conds.iter().cloned().enumerate().collect();
        priority.sort_by_key(|(i, c)| (order(c), std::cmp::Reverse(*i)));
        for (_, candidate) in priority {
            let Some(i) = conds.iter().position(|c| *c == candidate) else {
                continue;
            };
            let trial: Vec<_> = conds
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, c)| c.clone())
                .collect();
            if self.covers(&trial, &same) {
                conds.remove(i);
            }
        }
        conds
    }
    fn covers(&self, conds: &[Cond], same: &impl Fn(&PathResult) -> bool) -> bool {
        let prepared = domains::PreparedConds::new(&self.arena, conds);
        self.paths
            .iter()
            .filter(|q| !prepared.disjoint_from(&self.arena, &q.conds))
            .all(same)
    }
}
