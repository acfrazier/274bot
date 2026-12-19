//! Symbolic path execution, coverage, and entry-local limits.

use crate::profile::EngineProfile;
use crate::program::Program;
use crate::world::{LocObj, World, WorldOverlay, ZoneKey};
use crate::{OpCount, ScriptId, Site, Ticks, VarpId};

mod domains;
mod effects;
mod execute;
mod results;
mod rows;
mod transfers;
mod values;

pub use effects::*;
pub use results::*;
pub use values::*;

/// A program and world bound for offline execution.
pub struct Machine<'a> {
    program: &'a Program,
    index: crate::program::ProgramIndex,
    profile: EngineProfile,
    world: &'a dyn World,
}
impl<'a> Machine<'a> {
    /// Bind immutable inputs. Construction performs no world copies.
    pub fn new(program: &'a Program, profile: EngineProfile, world: &'a dyn World) -> Self {
        Self {
            index: crate::program::ProgramIndex::build(program),
            program,
            profile,
            world,
        }
    }
    /// Execute all supported paths, or fail the entire entry at a monotonic cap.
    pub fn run(&self, entry: Entry, view: View, limits: Limits) -> Result<Run, EntryFailure> {
        execute::run(self, entry, view, limits)
    }
}

/// Evidence that the actual dispatcher applied the contract transfers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferAudit {
    /// Input cancellation transitions applied.
    pub cancellations: u64,
    /// Automatic suspended-script close transitions applied.
    pub automatic_closes: u64,
    /// Certain or possible suspension transfers applied.
    pub suspensions: u64,
    /// Stable-population loop summaries installed.
    pub loop_summaries: u64,
    /// Summaries whose allowance preceded every exit continuation.
    pub loop_allowance_before_exit: u64,
    /// Unsupported prefixes retained as results.
    pub unsupported_prefixes: u64,
}
impl TransferAudit {
    fn merge(&mut self, other: Self) {
        self.cancellations += other.cancellations;
        self.automatic_closes += other.automatic_closes;
        self.suspensions += other.suspensions;
        self.loop_summaries += other.loop_summaries;
        self.loop_allowance_before_exit += other.loop_allowance_before_exit;
        self.unsupported_prefixes += other.unsupported_prefixes;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Frame {
    script: ScriptId,
    pc: i32,
    ints: Vec<Value>,
    strings: Vec<Text>,
    called: Option<Site>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IterAge {
    Fresh,
    MaybeStale,
    Stale,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct LocIter {
    zone: ZoneKey,
    stamp: u32,
    items: Vec<LocObj>,
    next: usize,
    age: IterAge,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct NpcIter {
    site: Site,
    age: IterAge,
    population_epoch: u32,
    serial: u32,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Layout {
    generation: u32,
    lines_per_page: Option<i32>,
    pages: Option<Value>,
    mesanim_may_exist: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    frames: Vec<Frame>,
    ints: Vec<Value>,
    strings: Vec<Text>,
    player: PlayerPos,
    protected: bool,
    active_loc: [Option<LocObj>; 2],
    active_npc: [Option<Value>; 2],
    loc_iter: Option<LocIter>,
    npc_iter: Option<NpcIter>,
    vars: Vec<(VarpId, Stored)>,
    world: WorldOverlay,
    modal: Modal,
    layout: Layout,
    ticks: Ticks,
    epoch: u32,
    suspended: Suspension,
    ops: OpCount,
    conds: Vec<Cond>,
    domains: domains::Domains,
    effects: Vec<EffectRecord>,
    trail: Vec<(u32, u16)>,
    reads: Vec<(Site, u32)>,
    forks: Vec<(Vec<Site>, u32)>,
    world_reads_after_suspend: u32,
    transfers: TransferAudit,
    population_epoch: u32,
    loops: Vec<LoopVisit>,
    at: Site,
    forced_end: Option<End>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct LoopVisit {
    site: Site,
    serial: u32,
    baseline: Box<State>,
    cost: OpCount,
    slot: usize,
}
struct Choice {
    arity: u16,
    depth: usize,
    conds: Vec<Cond>,
    domains: domains::Domains,
    trail: Vec<(u32, u16)>,
}
const ENGINE_OP_LIMIT: u32 = 500_000;
