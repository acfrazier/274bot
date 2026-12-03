//! Compact shared transport graph storage (V21 slice 2b).
//!
//! Bodies hold the row-invariant facts, rows are `(body, requirement set)`
//! pairs, and the takeoff index stores runs of row indexes. The owned
//! `TransportEdge` remains the baker's construction form and the route-leg
//! payload; [`TransportGraphBuilder`] converts it into this representation.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use api::query::loc_approach::LocApproach;
use api::selected::QuestGate;
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::quest_gates::QuestGates;
use crate::zones::ZoneTable;

use super::{Condition, EdgeExtra, OperateAction, StateTables, StateTerm, StateVar};
use super::{
    DoorDir, EdgeFacts, EdgeFactsRef, NameList, TransportEdge, TransportKind, WildernessRules,
};

pub(crate) const NO_OPEN_LOC: i32 = -1;
pub(crate) const TAKEOFF_PRESENT: u8 = 1;
pub(crate) const PLAYER_RELATIVE: u8 = 2;

/// Row-invariant transport facts. Exact size is a layout contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct EdgeBody {
    pub(crate) at: WorldTile,
    pub(crate) to: WorldTile,
    pub(crate) takeoff: WorldTile,
    pub(crate) player_delta: WorldTile,
    pub(crate) loc_id: i32,
    pub(crate) option: i32,
    pub(crate) ticks: i32,
    pub(crate) open_loc_id: i32,
    pub(crate) approach: u32,
    pub(crate) kind: TransportKind,
    pub(crate) dir: DoorDir,
    pub(crate) flags: u8,
    pub(crate) _pad: u8,
}

const _: () = assert!(std::mem::size_of::<EdgeBody>() <= 72);

impl EdgeBody {
    fn from_edge(edge: &TransportEdge, approach: Option<LocApproach>) -> Self {
        let mut flags = 0;
        if edge.takeoff.is_some() {
            flags |= TAKEOFF_PRESENT;
        }
        if edge.player_delta.is_some() {
            flags |= PLAYER_RELATIVE;
        }
        Self {
            at: edge.at,
            to: edge.to,
            takeoff: edge.takeoff.unwrap_or(edge.at),
            player_delta: edge.player_delta.unwrap_or(WorldTile {
                x: 0,
                z: 0,
                level: 0,
            }),
            loc_id: edge.loc_id,
            option: edge.option,
            ticks: edge.ticks,
            open_loc_id: edge.open_loc_id.unwrap_or(NO_OPEN_LOC),
            approach: pack_approach(approach),
            kind: edge.kind,
            dir: edge.dir.unwrap_or(DoorDir::N),
            flags: flags | u8::from(edge.dir.is_some()) << 2,
            _pad: 0,
        }
    }

    fn takeoff(self) -> Option<WorldTile> {
        (self.flags & TAKEOFF_PRESENT != 0).then_some(self.takeoff)
    }

    fn player_delta(self) -> Option<WorldTile> {
        (self.flags & PLAYER_RELATIVE != 0).then_some(self.player_delta)
    }

    fn open_loc_id(self) -> Option<i32> {
        (self.open_loc_id != NO_OPEN_LOC).then_some(self.open_loc_id)
    }

    fn approach(self) -> Option<LocApproach> {
        unpack_approach(self.approach)
    }

    fn dir(self) -> Option<DoorDir> {
        (self.flags & (1 << 2) != 0).then_some(self.dir)
    }
}

impl Hash for EdgeBody {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.at.hash(state);
        self.to.hash(state);
        self.takeoff.hash(state);
        self.player_delta.hash(state);
        self.loc_id.hash(state);
        self.option.hash(state);
        self.ticks.hash(state);
        self.open_loc_id.hash(state);
        self.approach.hash(state);
        self.kind.hash(state);
        self.dir.hash(state);
        self.flags.hash(state);
    }
}

pub(crate) fn pack_approach(approach: Option<LocApproach>) -> u32 {
    match approach {
        None => 0,
        Some(approach) => {
            u32::from(approach.width)
                | (u32::from(approach.length) << 8)
                | (u32::from(approach.blocked_sides) << 16)
        }
    }
}

pub(crate) fn unpack_approach(packed: u32) -> Option<LocApproach> {
    (packed != 0).then_some(LocApproach {
        width: packed as u8,
        length: (packed >> 8) as u8,
        blocked_sides: (packed >> 16) as u8,
    })
}

/// One row: the shared body and requirement set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct EdgeRow {
    pub body: u32,
    pub set: u32,
}

const _: () = assert!(std::mem::size_of::<EdgeRow>() == 8);

/// Consecutive row indexes of one tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct RowRun {
    pub first: u32,
    pub len: u32,
}

const _: () = assert!(std::mem::size_of::<RowRun>() == 8);

/// Flat tile index: sorted tiles, `len + 1` offsets, and row runs.
#[derive(Debug, Default)]
pub struct TakeoffIndex {
    tiles: Box<[WorldTile]>,
    offsets: Box<[u32]>,
    runs: Box<[RowRun]>,
}

impl TakeoffIndex {
    pub(crate) fn from_entries(entries: Vec<(WorldTile, u32)>) -> Self {
        Self::build(entries)
    }

    pub fn tiles(&self) -> impl Iterator<Item = WorldTile> + '_ {
        self.tiles.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub fn indexed_row_count(&self) -> usize {
        self.runs.iter().map(|run| run.len as usize).sum()
    }

    fn build(mut entries: Vec<(WorldTile, u32)>) -> Self {
        entries.sort_by_key(|(tile, index)| (tile.x, tile.z, tile.level, *index));
        let mut tiles = Vec::new();
        let mut offsets = Vec::new();
        let mut runs: Vec<RowRun> = Vec::new();
        let mut at = 0;
        while at < entries.len() {
            let tile = entries[at].0;
            tiles.push(tile);
            offsets.push(runs.len() as u32);
            let mut end = at + 1;
            while end < entries.len() && entries[end].0 == tile {
                end += 1;
            }
            let mut run_start = entries[at].1;
            let mut run_len = 1;
            for &(_, index) in &entries[at + 1..end] {
                if index == run_start + run_len {
                    run_len += 1;
                } else {
                    runs.push(RowRun {
                        first: run_start,
                        len: run_len,
                    });
                    run_start = index;
                    run_len = 1;
                }
            }
            runs.push(RowRun {
                first: run_start,
                len: run_len,
            });
            at = end;
        }
        offsets.push(runs.len() as u32);
        Self {
            tiles: tiles.into_boxed_slice(),
            offsets: offsets.into_boxed_slice(),
            runs: runs.into_boxed_slice(),
        }
    }

    pub(crate) fn runs_at(&self, tile: WorldTile) -> &[RowRun] {
        let key = (tile.x, tile.z, tile.level);
        let Ok(index) = self
            .tiles
            .binary_search_by(|probe| (probe.x, probe.z, probe.level).cmp(&key))
        else {
            return &[];
        };
        let start = self.offsets[index] as usize;
        let end = self.offsets[index + 1] as usize;
        &self.runs[start..end]
    }

    /// Every row index of `tile`, in ascending order.
    pub fn rows_at(&self, tile: WorldTile) -> impl Iterator<Item = u32> + '_ {
        self.runs_at(tile)
            .iter()
            .flat_map(|run| run.first..run.first + run.len)
    }
}

pub(crate) const RUN_START_BITS: u32 = 16;
pub(crate) const RUN_START_MASK: u32 = (1 << RUN_START_BITS) - 1;
pub(crate) const MAX_RUN_START: usize = RUN_START_MASK as usize;
pub(crate) const MAX_RUN_LEN: usize = u16::MAX as usize;

#[inline]
pub(crate) fn pack_run(start: usize, len: usize) -> u32 {
    assert!(
        start <= MAX_RUN_START && len <= MAX_RUN_LEN,
        "requirement run exceeds packed bounds"
    );
    ((start as u32) << 16) | len as u32
}

#[inline]
pub(crate) fn unpack_run(packed: u32) -> (usize, usize) {
    ((packed >> 16) as usize, (packed & 0xffff) as usize)
}

/// Start/length runs of each requirement array, the wilderness cap and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct ReqSet {
    pub(crate) runs: [u32; REQ_RUN_COUNT],
    pub(crate) wildy_cap: Option<i32>,
    pub(crate) flags: u8,
    pub(crate) _pad: [u8; 3],
}

const _: () = assert!(std::mem::size_of::<ReqSet>() <= 64);

pub(crate) const REQ_RUN_COUNT: usize = 12;
pub(crate) const RUN_SKILL: usize = 0;
pub(crate) const RUN_ITEM: usize = 1;
pub(crate) const RUN_CONSUMED: usize = 2;
pub(crate) const RUN_RETURNS: usize = 3;
pub(crate) const RUN_VARP: usize = 4;
pub(crate) const RUN_QUEST: usize = 5;
pub(crate) const RUN_WORN: usize = 6;
pub(crate) const RUN_WORN_ALL: usize = 7;
pub(crate) const RUN_FORBIDDEN_HELD: usize = 8;
pub(crate) const RUN_FORBIDDEN_WORN: usize = 9;
pub(crate) const RUN_CONDITIONS: usize = 10;
pub(crate) const RUN_STATE_CONDITIONS: usize = 11;
pub(crate) const MEMBERS_FLAG: u8 = 1;

impl ReqSet {
    fn run(self, index: usize) -> (usize, usize) {
        unpack_run(self.runs[index])
    }

    fn pairs(self, table: &ReqTable, index: usize) -> &[(i32, i32)] {
        let (start, len) = self.run(index);
        &table.pairs[start..start + len]
    }

    fn ids(self, table: &ReqTable, index: usize) -> &[i32] {
        let (start, len) = self.run(index);
        &table.ids[start..start + len]
    }

    fn names(self, table: &ReqTable) -> &[Box<str>] {
        let (start, len) = self.run(RUN_QUEST);
        &table.names[start..start + len]
    }

    fn conditions(self, table: &ReqTable) -> &[QuestGate] {
        let (start, len) = self.run(RUN_CONDITIONS);
        &table.conditions[start..start + len]
    }

    pub(crate) fn state_conditions(self, table: &ReqTable) -> &[StateTerm] {
        let (start, len) = self.run(RUN_STATE_CONDITIONS);
        &table.state_conditions[start..start + len]
    }

    fn members(self) -> bool {
        self.flags & MEMBERS_FLAG != 0
    }
}

/// Interned requirement arrays shared by all rows.
#[derive(Debug, Default)]
pub struct ReqTable {
    pub(crate) pairs: Box<[(i32, i32)]>,
    pub(crate) ids: Box<[i32]>,
    pub(crate) names: Box<[Box<str>]>,
    pub(crate) conditions: Box<[QuestGate]>,
    pub(crate) state_conditions: Box<[StateTerm]>,
    pub(crate) sets: Box<[ReqSet]>,
}

struct RowState {
    conditions: Box<[Condition]>,
    walk_through: bool,
    sequence: Option<u16>,
}

impl std::fmt::Debug for RowState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeExtra")
            .field("conditions", &self.conditions)
            .field("walk_through", &self.walk_through)
            .field("sequence", &self.sequence)
            .finish()
    }
}

/// Sparse state attributes, separate from both compact row arrays.
#[derive(Debug)]
pub(crate) struct GraphState {
    rows: Box<[(u32, RowState)]>,
    tables: StateTables,
    result_extra: usize,
}

/// The decoded transport graph. Every row keeps its packed index.
#[derive(Debug, Default)]
pub struct TransportGraph {
    pub(crate) bodies: Box<[EdgeBody]>,
    pub(crate) rows: Box<[EdgeRow]>,
    pub(crate) teleport_rows: Box<[EdgeRow]>,
    pub(crate) reqs: ReqTable,
    pub(crate) at: TakeoffIndex,
    pub wilderness: WildernessRules,
    pub zones: Option<ZoneTable>,
    pub multiway: Box<[u32]>,
    pub(crate) state: Option<Box<GraphState>>,
}

impl TransportGraph {
    pub(crate) fn state_vars(&self) -> &[std::sync::Arc<StateVar>] {
        self.state.as_ref().map_or(&[], |state| &state.tables.vars)
    }

    pub(crate) fn state_tables(&self) -> Option<&StateTables> {
        self.state.as_ref().map(|state| &state.tables)
    }

    /// Whether this graph carries any loc-state variables. Route entry points
    /// use this to avoid manufacturing a state box for ordinary worlds.
    pub fn has_state_vars(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| !state.tables.vars.is_empty())
    }

    /// Install decoded state rows in ascending row order. The caller has
    /// already validated every sequence reference and the requirement's
    /// state terms are already resolved against `tables`.
    pub(crate) fn install_state(
        &mut self,
        tables: StateTables,
        rows: Vec<(u32, Vec<Condition>, bool, Option<u16>)>,
    ) {
        let mut sequences = 0usize;
        let mut max_expansion = 0usize;
        let mut state_rows = Vec::with_capacity(rows.len());
        for (row, conditions, walk_through, sequence) in rows {
            if let Some(index) = sequence {
                sequences += 1;
                if let Some(sequence) = tables.sequences.get(usize::from(index)) {
                    if let Some(path) = tables.paths.get(usize::from(sequence.path)) {
                        max_expansion = max_expansion.max(path.len());
                    }
                }
            }
            state_rows.push((
                row,
                RowState {
                    conditions: conditions.into_boxed_slice(),
                    walk_through,
                    sequence,
                },
            ));
        }
        self.state = Some(Box::new(GraphState {
            rows: state_rows.into_boxed_slice(),
            tables,
            result_extra: sequences.saturating_mul(max_expansion),
        }));
    }

    /// One longest expansion per distinct sequence row is the extra allowance.
    /// Construction checks its capacity against the actual uses in the route.
    pub(crate) fn route_transition_budget(&self, settles: usize) -> Option<usize> {
        settles.checked_add(self.state.as_ref().map_or(0, |state| state.result_extra))
    }

    pub(crate) fn sequence_parts<'a>(
        &'a self,
        edge: EdgeRef<'a>,
    ) -> Option<(&'a OperateAction, &'a [WorldTile], EdgeRef<'a>)> {
        let sequence = usize::from(edge.sequence()?);
        let tables = &self
            .state
            .as_deref()
            .expect("sequence row belongs to a state graph")
            .tables;
        let sequence = tables.sequences[sequence];
        let action = &tables.actions[usize::from(sequence.action)];
        let path = &tables.paths[usize::from(sequence.path)];
        let crossing = self
            .edge(sequence.crossing as usize)
            .expect("validated crossing row");
        Some((action, path, crossing))
    }

    pub fn indexed_row_count(&self) -> usize {
        self.at.indexed_row_count()
    }

    pub fn indexed_tiles(&self) -> impl Iterator<Item = WorldTile> + '_ {
        self.at.tiles()
    }

    /// Number of ordinary transport rows.
    pub fn edge_count(&self) -> usize {
        self.rows.len()
    }

    /// Number of any-tile teleport rows.
    pub fn teleport_count(&self) -> usize {
        self.teleport_rows.len()
    }

    /// Borrow one ordinary row.
    pub fn edge(&self, index: usize) -> Option<EdgeRef<'_>> {
        let row = *self.rows.get(index)?;
        let index = u32::try_from(index).ok()?;
        let state = self.state.as_deref().and_then(|state| {
            let i = state
                .rows
                .binary_search_by_key(&index, |(row, _)| *row)
                .ok()?;
            Some(&state.rows[i].1)
        });
        Some(EdgeRef {
            body: self.bodies.get(row.body as usize)?,
            reqs: &self.reqs,
            set: self.reqs.sets.get(row.set as usize)?,
            row: index,
            state,
        })
    }

    /// Borrow one teleport row.
    pub fn teleport(&self, index: usize) -> Option<EdgeRef<'_>> {
        let row = *self.teleport_rows.get(index)?;
        Some(EdgeRef {
            body: self.bodies.get(row.body as usize)?,
            reqs: &self.reqs,
            set: self.reqs.sets.get(row.set as usize)?,
            row: u32::try_from(index).ok()?,
            state: None,
        })
    }

    /// Every ordinary row in packed order.
    pub fn edges(&self) -> impl Iterator<Item = EdgeRef<'_>> {
        (0..self.edge_count()).filter_map(|index| self.edge(index))
    }

    /// Every teleport row in packed order.
    pub fn teleports(&self) -> impl Iterator<Item = EdgeRef<'_>> {
        (0..self.teleport_count()).filter_map(|index| self.teleport(index))
    }

    /// Row indexes indexed at `tile`, in ascending order.
    pub fn rows_at(&self, tile: WorldTile) -> impl Iterator<Item = u32> + '_ {
        self.at.rows_at(tile)
    }

    /// Footprint geometry of one ordinary row.
    pub fn approach(&self, index: usize) -> Option<LocApproach> {
        self.edge(index).and_then(|edge| edge.approach())
    }

    /// Replace the takeoff index from the current rows.
    pub(crate) fn rebuild_index(&mut self, collision: &WorldCollision) {
        let mut entries = Vec::new();
        for index in 0..self.edge_count() {
            let edge = self.edge(index).expect("row index in range");
            if let Some(takeoff) = edge.takeoff() {
                if self.admissible_from(collision, index, takeoff) {
                    entries.push((takeoff, index as u32));
                }
                continue;
            }
            if edge.approach().is_none() {
                entries.push((edge.at(), index as u32));
                continue;
            }
            let (min, max) = self.takeoff_bounds(index);
            for x in min.x..=max.x {
                for z in min.z..=max.z {
                    let from = WorldTile {
                        x,
                        z,
                        level: min.level,
                    };
                    if self.admissible_from(collision, index, from) {
                        entries.push((from, index as u32));
                    }
                }
            }
        }
        self.at = TakeoffIndex::build(entries);
    }
}

/// A borrowed transport row: body facts, requirement set and packed index.
#[derive(Clone, Copy)]
pub struct EdgeRef<'a> {
    body: &'a EdgeBody,
    reqs: &'a ReqTable,
    set: &'a ReqSet,
    row: u32,
    state: Option<&'a RowState>,
}

impl<'a> EdgeRef<'a> {
    pub(crate) fn extra_debug(self) -> Option<&'a dyn std::fmt::Debug> {
        self.state.map(|extra| extra as &dyn std::fmt::Debug)
    }

    /// Row index in its graph array (ordinary or teleport).
    pub const fn row(self) -> u32 {
        self.row
    }

    /// Clone the owned edge behind this borrowed row.
    pub fn to_owned(self) -> TransportEdge {
        TransportEdge {
            kind: self.body.kind,
            at: self.body.at,
            to: self.body.to,
            takeoff: self.body.takeoff(),
            player_delta: self.body.player_delta(),
            loc_id: self.body.loc_id,
            option: self.body.option,
            ticks: self.body.ticks,
            dir: self.body.dir(),
            open_loc_id: self.body.open_loc_id(),
            skill_req: self.set.pairs(self.reqs, RUN_SKILL).to_vec(),
            item_req: self.set.pairs(self.reqs, RUN_ITEM).to_vec(),
            consumed_req: self.set.pairs(self.reqs, RUN_CONSUMED).to_vec(),
            item_returns: self.set.pairs(self.reqs, RUN_RETURNS).to_vec(),
            quest_req: self
                .set
                .names(self.reqs)
                .iter()
                .map(|name| name.to_string())
                .collect(),
            varp_req: self.set.pairs(self.reqs, RUN_VARP).to_vec(),
            worn_req: self.set.ids(self.reqs, RUN_WORN).to_vec(),
            worn_all_req: self.set.ids(self.reqs, RUN_WORN_ALL).to_vec(),
            forbidden_held: self.set.ids(self.reqs, RUN_FORBIDDEN_HELD).to_vec(),
            forbidden_worn: self.set.ids(self.reqs, RUN_FORBIDDEN_WORN).to_vec(),
            members_req: self.set.members(),
            wildy_cap: self.set.wildy_cap,
            quest_gates: {
                let gates = self.set.conditions(self.reqs);
                (!gates.is_empty()).then(|| {
                    QuestGates::new(gates.iter().cloned())
                        .expect("compact graph stores canonical non-empty gates")
                })
            },
            extra: self.state.map(|extra| {
                Box::new(EdgeExtra {
                    conditions: extra.conditions.to_vec(),
                    walk_through: extra.walk_through,
                    sequence: extra.sequence,
                })
            }),
        }
    }
}

impl<'a> EdgeFacts<'a> for EdgeRef<'a> {
    fn conditions(self) -> &'a [Condition] {
        self.state.map_or(&[], |extra| &extra.conditions)
    }
    fn walk_through(self) -> bool {
        self.state.is_some_and(|extra| extra.walk_through)
    }
    fn sequence(self) -> Option<u16> {
        self.state.and_then(|extra| extra.sequence)
    }
    fn kind(self) -> TransportKind {
        self.body.kind
    }
    fn at(self) -> WorldTile {
        self.body.at
    }
    fn to(self) -> WorldTile {
        self.body.to
    }
    fn takeoff(self) -> Option<WorldTile> {
        self.body.takeoff()
    }
    fn player_delta(self) -> Option<WorldTile> {
        self.body.player_delta()
    }
    fn loc_id(self) -> i32 {
        self.body.loc_id
    }
    fn option(self) -> i32 {
        self.body.option
    }
    fn ticks(self) -> i32 {
        self.body.ticks
    }
    fn dir(self) -> Option<DoorDir> {
        self.body.dir()
    }
    fn open_loc_id(self) -> Option<i32> {
        self.body.open_loc_id()
    }
    fn skill_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_SKILL)
    }
    fn item_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_ITEM)
    }
    fn consumed_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_CONSUMED)
    }
    fn item_returns(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_RETURNS)
    }
    fn quest_req(self) -> NameList<'a> {
        NameList::Boxes(self.set.names(self.reqs))
    }
    fn varp_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_VARP)
    }
    fn worn_req(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_WORN)
    }
    fn worn_all_req(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_WORN_ALL)
    }
    fn forbidden_held(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_FORBIDDEN_HELD)
    }
    fn forbidden_worn(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_FORBIDDEN_WORN)
    }
    fn members_req(self) -> bool {
        self.set.members()
    }
    fn wildy_cap(self) -> Option<i32> {
        self.set.wildy_cap
    }
    fn quest_gates(self) -> &'a [QuestGate] {
        self.set.conditions(self.reqs)
    }
    fn approach(self) -> Option<LocApproach> {
        self.body.approach()
    }
    fn row(self) -> u32 {
        self.row
    }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
        match self.player_delta() {
            Some(delta) => Some(WorldTile {
                x: from.x.checked_add(delta.x)?,
                z: from.z.checked_add(delta.z)?,
                level: from.level.checked_add(delta.level)?,
            }),
            None => Some(self.to()),
        }
    }
    fn crossing_id(self) -> Option<api::prereq_steps::CrossingId> {
        edge_crossing_id(self)
    }
    fn is_slashable_web(self) -> bool {
        self.kind() == TransportKind::Door
            && self.loc_id() == 733
            && self.open_loc_id() == Some(734)
            && self.dir().is_some()
            && matches!(self.option(), 0 | 1)
    }
    fn far_landing_arrival_radius(self) -> Option<i32> {
        if !matches!(self.kind(), TransportKind::Ladder | TransportKind::Stairs)
            || self.takeoff().is_some()
            || self.player_delta().is_some()
        {
            return None;
        }
        let at = self.at();
        let to = self.to();
        let apart = (to.x - at.x).abs().max((to.z - at.z).abs());
        (to.level != at.level || apart > 2 * super::SCATTER_ARRIVE_RADIUS + 1)
            .then_some(super::SCATTER_ARRIVE_RADIUS)
    }
}

fn edge_crossing_id<'a>(edge: impl EdgeFacts<'a>) -> Option<api::prereq_steps::CrossingId> {
    use api::prereq_steps::{CrossingId, CrossingKind};
    Some(CrossingId {
        loc_id: edge.loc_id(),
        option: u8::try_from(edge.option()).ok()?,
        at: edge.at(),
        takeoff: edge
            .takeoff()
            .or_else(|| super::wall_door_takeoff_geometry_facts(edge))
            .unwrap_or_else(|| edge.at()),
        to: edge.to(),
        kind: match edge.kind() {
            TransportKind::Door => CrossingKind::Door,
            TransportKind::Ladder => CrossingKind::Ladder,
            TransportKind::Stairs => CrossingKind::Stairs,
            TransportKind::Boat => CrossingKind::Boat,
            TransportKind::Teleport => CrossingKind::Teleport,
            TransportKind::AgilityShortcut => CrossingKind::AgilityShortcut,
            TransportKind::Glider => CrossingKind::Glider,
            TransportKind::SpiritTree => CrossingKind::SpiritTree,
            TransportKind::Npc => CrossingKind::Npc,
            TransportKind::EssenceExit => CrossingKind::EssenceExit,
        },
    })
}

#[derive(Clone, PartialEq, Eq)]
struct ReqKey {
    skill: Vec<(i32, i32)>,
    item: Vec<(i32, i32)>,
    consumed: Vec<(i32, i32)>,
    returns: Vec<(i32, i32)>,
    varp: Vec<(i32, i32)>,
    quest: Vec<Box<str>>,
    worn: Vec<i32>,
    worn_all: Vec<i32>,
    forbidden_held: Vec<i32>,
    forbidden_worn: Vec<i32>,
    members: bool,
    wildy_cap: Option<i32>,
    gates: Vec<QuestGate>,
}

impl Hash for ReqKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.skill.hash(state);
        self.item.hash(state);
        self.consumed.hash(state);
        self.returns.hash(state);
        self.varp.hash(state);
        self.quest.hash(state);
        self.worn.hash(state);
        self.worn_all.hash(state);
        self.forbidden_held.hash(state);
        self.forbidden_worn.hash(state);
        self.members.hash(state);
        self.wildy_cap.hash(state);
        for gate in &self.gates {
            hash_gate(gate, state);
        }
    }
}

fn hash_gate<H: Hasher>(gate: &QuestGate, state: &mut H) {
    match gate {
        QuestGate::Complete(quest) => {
            0u8.hash(state);
            quest.0.as_ref().hash(state);
        }
        QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => {
            u8::from(matches!(gate, QuestGate::WindowOrComplete(_))).hash(state);
            window.quest.0.as_ref().hash(state);
            window.signal.0.as_ref().hash(state);
            window.values.min.hash(state);
            window.values.max.hash(state);
        }
    }
}

#[derive(Default)]
struct ReqTableBuilder {
    pairs: Vec<(i32, i32)>,
    ids: Vec<i32>,
    names: Vec<Box<str>>,
    conditions: Vec<QuestGate>,
    sets: Vec<ReqSet>,
    indexes: HashMap<ReqKey, u32>,
}

impl ReqTableBuilder {
    fn intern(&mut self, edge: &TransportEdge) -> u32 {
        let gates: Vec<QuestGate> = edge
            .quest_gates
            .as_ref()
            .map_or(&[][..], QuestGates::gates)
            .to_vec();
        let key = ReqKey {
            skill: edge.skill_req.clone(),
            item: edge.item_req.clone(),
            consumed: edge.consumed_req.clone(),
            returns: edge.item_returns.clone(),
            varp: edge.varp_req.clone(),
            quest: edge
                .quest_req
                .iter()
                .map(|name| name.as_str().into())
                .collect(),
            worn: edge.worn_req.clone(),
            worn_all: edge.worn_all_req.clone(),
            forbidden_held: edge.forbidden_held.clone(),
            forbidden_worn: edge.forbidden_worn.clone(),
            members: edge.members_req,
            wildy_cap: edge.wildy_cap,
            gates,
        };
        if let Some(&index) = self.indexes.get(&key) {
            return index;
        }
        let mut runs = [0; REQ_RUN_COUNT];
        let mut append_pairs = |run: usize, values: &[(i32, i32)]| {
            runs[run] = pack_run(self.pairs.len(), values.len());
            self.pairs.extend_from_slice(values);
        };
        append_pairs(RUN_SKILL, &key.skill);
        append_pairs(RUN_ITEM, &key.item);
        append_pairs(RUN_CONSUMED, &key.consumed);
        append_pairs(RUN_RETURNS, &key.returns);
        append_pairs(RUN_VARP, &key.varp);
        runs[RUN_QUEST] = pack_run(self.names.len(), key.quest.len());
        self.names.extend(key.quest.iter().cloned());
        let mut append_ids = |run: usize, values: &[i32]| {
            runs[run] = pack_run(self.ids.len(), values.len());
            self.ids.extend_from_slice(values);
        };
        append_ids(RUN_WORN, &key.worn);
        append_ids(RUN_WORN_ALL, &key.worn_all);
        append_ids(RUN_FORBIDDEN_HELD, &key.forbidden_held);
        append_ids(RUN_FORBIDDEN_WORN, &key.forbidden_worn);
        runs[RUN_CONDITIONS] = pack_run(self.conditions.len(), key.gates.len());
        self.conditions.extend(key.gates.iter().cloned());
        let set = ReqSet {
            runs,
            wildy_cap: key.wildy_cap,
            flags: u8::from(key.members),
            _pad: [0; 3],
        };
        let index = self.sets.len() as u32;
        self.sets.push(set);
        self.indexes.insert(key, index);
        index
    }

    fn finish(self) -> ReqTable {
        ReqTable {
            pairs: self.pairs.into_boxed_slice(),
            ids: self.ids.into_boxed_slice(),
            names: self.names.into_boxed_slice(),
            conditions: self.conditions.into_boxed_slice(),
            state_conditions: Box::new([]),
            sets: self.sets.into_boxed_slice(),
        }
    }
}

/// The baker's mutable graph. Conversion to [`TransportGraph`] interns bodies
/// and requirement sets without moving any row.
#[derive(Debug, Clone, Default)]
pub struct TransportGraphBuilder {
    pub edges: Vec<TransportEdge>,
    pub at: HashMap<WorldTile, Vec<usize>>,
    pub approaches: Vec<Option<LocApproach>>,
    pub teleports: Vec<TransportEdge>,
    pub wilderness: WildernessRules,
    pub zones: Option<ZoneTable>,
    pub multiway: Box<[u32]>,
    pub state: Option<StateTables>,
}

fn owned_takeoff(edge: &TransportEdge) -> Option<WorldTile> {
    if let Some(takeoff) = edge.takeoff {
        return Some(takeoff);
    }
    if edge.kind != TransportKind::Door || edge.player_delta.is_some() {
        return None;
    }
    let (dx, dz) = match edge.dir? {
        DoorDir::N => (0, 1),
        DoorDir::E => (1, 0),
        DoorDir::S => (0, -1),
        DoorDir::W => (-1, 0),
    };
    let at = edge.at;
    if edge.to == at {
        Some(WorldTile {
            x: at.x - dx,
            z: at.z - dz,
            level: at.level,
        })
    } else if edge.to
        == (WorldTile {
            x: at.x + dx,
            z: at.z + dz,
            level: at.level,
        })
    {
        Some(at)
    } else {
        None
    }
}

fn state_rows(
    edges: &[TransportEdge],
    tables: &StateTables,
) -> Option<(Vec<(u32, RowState)>, usize)> {
    let mut rows = Vec::new();
    let mut sequences = 0usize;
    let mut max_expansion = 0usize;
    for (index, edge) in edges.iter().enumerate() {
        let Some(extra) = edge.extra.as_deref() else {
            continue;
        };
        if let Some(sequence) = extra.sequence {
            let sequence = tables.sequences.get(usize::from(sequence))?;
            let action = tables.actions.get(usize::from(sequence.action))?;
            let path = tables.paths.get(usize::from(sequence.path))?;
            let crossing = edges.get(sequence.crossing as usize)?;
            let crossing_takeoff = owned_takeoff(crossing)?;
            if !(2..=64).contains(&path.len())
                || path.first() != Some(&action.stand)
                || edge.takeoff != Some(action.stand)
                || Some(crossing_takeoff) != path.last().copied()
                || crossing.to != edge.to
            {
                return None;
            }
            sequences += 1;
            max_expansion = max_expansion.max(path.len());
        }
        rows.push((
            u32::try_from(index).ok()?,
            RowState {
                conditions: extra.conditions.clone().into_boxed_slice(),
                walk_through: extra.walk_through,
                sequence: extra.sequence,
            },
        ));
    }
    Some((rows, sequences.checked_mul(max_expansion)?))
}

impl TransportGraphBuilder {
    /// Assemble an in-memory state graph. The on-disk pack path builds the
    /// same rows from requirement subjects and edge attributes.
    #[cfg(any(test, feature = "test-support"))]
    pub fn build_with_state(mut self, tables: StateTables) -> Option<TransportGraph> {
        state_rows(&self.edges, &tables)?;
        self.state = Some(tables);
        Some(self.build())
    }

    pub fn build(self) -> TransportGraph {
        let state_tables = self.state;
        let state = match state_tables {
            Some(tables) => {
                let (rows, result_extra) = state_rows(&self.edges, &tables)
                    .expect("validated state tables must build rows");
                Some(Box::new(GraphState {
                    rows: rows.into_boxed_slice(),
                    tables,
                    result_extra,
                }))
            }
            None => None,
        };
        let at_entries = self
            .at
            .iter()
            .flat_map(|(tile, rows)| {
                rows.iter()
                    .map(move |&index| (*tile, u32::try_from(index).unwrap_or(u32::MAX)))
            })
            .collect();
        let mut bodies = Vec::new();
        let mut body_indexes: HashMap<EdgeBody, u32> = HashMap::new();
        let mut reqs = ReqTableBuilder::default();
        let mut rows = Vec::with_capacity(self.edges.len());
        let mut teleport_rows = Vec::with_capacity(self.teleports.len());
        for (index, edge) in self.edges.iter().enumerate() {
            assert!(
                edge.extra.is_none() || state.is_some(),
                "state attributes require state tables"
            );
            let approach = self.approaches.get(index).copied().flatten();
            let body = EdgeBody::from_edge(edge, approach);
            let body_index = *body_indexes.entry(body).or_insert_with(|| {
                let index = bodies.len() as u32;
                bodies.push(body);
                index
            });
            let set = reqs.intern(edge);
            rows.push(EdgeRow {
                body: body_index,
                set,
            });
        }
        for edge in &self.teleports {
            assert!(
                edge.extra.is_none(),
                "teleports cannot carry state attributes"
            );
            let body = EdgeBody::from_edge(edge, None);
            let body_index = *body_indexes.entry(body).or_insert_with(|| {
                let index = bodies.len() as u32;
                bodies.push(body);
                index
            });
            let set = reqs.intern(edge);
            teleport_rows.push(EdgeRow {
                body: body_index,
                set,
            });
        }
        TransportGraph {
            bodies: bodies.into_boxed_slice(),
            rows: rows.into_boxed_slice(),
            teleport_rows: teleport_rows.into_boxed_slice(),
            reqs: reqs.finish(),
            at: TakeoffIndex::from_entries(at_entries),
            wilderness: self.wilderness,
            zones: self.zones,
            multiway: self.multiway,
            state,
        }
    }

    /// Compact and index against `collision`.
    pub fn build_indexed(self, collision: &WorldCollision) -> TransportGraph {
        let mut graph = self.build();
        graph.rebuild_index(collision);
        graph
    }

    /// The same footprint/face predicate used by live loc interactions.
    pub fn admissible_from(
        &self,
        collision: &WorldCollision,
        index: usize,
        from: WorldTile,
    ) -> bool {
        let Some(edge) = self.edges.get(index) else {
            return false;
        };
        if edge.takeoff.is_some_and(|takeoff| from != takeoff)
            || !collision.standable(from)
            || from.level != edge.at.level
        {
            return false;
        }
        match self.approaches.get(index).copied().flatten() {
            Some(approach) => approach.can_operate(
                edge.at,
                from,
                collision.walkable_word(from.x, from.z, from.level) as i32,
            ),
            None => match super::wall_door_takeoff(edge, collision) {
                Some(takeoff) => from == takeoff,
                None => (from.x - edge.at.x).abs().max((from.z - edge.at.z).abs()) <= 1,
            },
        }
    }

    pub fn takeoff_bounds(&self, index: usize) -> (WorldTile, WorldTile) {
        let edge = &self.edges[index];
        if let Some(takeoff) = edge.takeoff {
            return (takeoff, takeoff);
        }
        let at = edge.at;
        let approach = self.approaches.get(index).copied().flatten();
        (
            WorldTile {
                x: at.x - 1,
                z: at.z - 1,
                level: at.level,
            },
            WorldTile {
                x: at.x + approach.map_or(1, |shape| i32::from(shape.width)),
                z: at.z + approach.map_or(1, |shape| i32::from(shape.length)),
                level: at.level,
            },
        )
    }

    /// Index pinned transports only at their exact admissible takeoff;
    /// footprint edges use operable stands and the rest keep their anchor.
    pub fn rebuild_index(&mut self, collision: &WorldCollision) {
        self.at.clear();
        for index in 0..self.edges.len() {
            let edge = &self.edges[index];
            if let Some(takeoff) = edge.takeoff {
                if self.admissible_from(collision, index, takeoff) {
                    self.at.entry(takeoff).or_default().push(index);
                }
                continue;
            }
            if self.approaches.get(index).copied().flatten().is_none() {
                self.at.entry(edge.at).or_default().push(index);
                continue;
            }
            let (min, max) = self.takeoff_bounds(index);
            for x in min.x..=max.x {
                for z in min.z..=max.z {
                    let from = WorldTile {
                        x,
                        z,
                        level: min.level,
                    };
                    if self.admissible_from(collision, index, from) {
                        self.at.entry(from).or_default().push(index);
                    }
                }
            }
        }
        self.at.reserve(self.at.len());
    }
}
impl TransportGraph {
    /// The same footprint/face predicate used by live loc interactions.
    #[inline(always)]
    pub fn admissible_from(
        &self,
        collision: &WorldCollision,
        index: usize,
        from: WorldTile,
    ) -> bool {
        let Some(edge) = self.edge(index) else {
            return false;
        };
        if let Some((action, ..)) = self.sequence_parts(edge) {
            return from == action.stand && collision.standable(from);
        }
        if edge.takeoff().is_some_and(|takeoff| from != takeoff)
            || !collision.standable(from)
            || from.level != edge.at().level
        {
            return false;
        }
        match edge.approach() {
            Some(approach) => approach.can_operate(
                edge.at(),
                from,
                collision.walkable_word(from.x, from.z, from.level) as i32,
            ),
            None => match wall_door_takeoff_facts(edge, collision) {
                Some(takeoff) => from == takeoff,
                None => {
                    (from.x - edge.at().x)
                        .abs()
                        .max((from.z - edge.at().z).abs())
                        <= 1
                }
            },
        }
    }

    pub fn takeoff_bounds(&self, index: usize) -> (WorldTile, WorldTile) {
        let edge = self.edge(index).expect("edge index in range");
        if let Some(takeoff) = edge.takeoff() {
            return (takeoff, takeoff);
        }
        let at = edge.at();
        let approach = edge.approach();
        (
            WorldTile {
                x: at.x - 1,
                z: at.z - 1,
                level: at.level,
            },
            WorldTile {
                x: at.x + approach.map_or(1, |shape| i32::from(shape.width)),
                z: at.z + approach.map_or(1, |shape| i32::from(shape.length)),
                level: at.level,
            },
        )
    }
}

fn wall_door_takeoff_facts<'a>(
    edge: impl EdgeFacts<'a>,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    let takeoff = super::wall_door_takeoff_geometry_facts(edge)?;
    (takeoff != edge.at() || collision.standable(edge.at())).then_some(takeoff)
}

impl std::fmt::Debug for EdgeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&(*self).to_owned(), f)
    }
}

/// One graph row array borrowed for a traveller or dialog consumer.
#[derive(Clone, Copy)]
pub struct GraphView<'a> {
    source: GraphViewSource<'a>,
}

#[derive(Clone, Copy)]
enum GraphViewSource<'a> {
    Graph(&'a TransportGraph, bool),
    Owned(&'a [TransportEdge]),
}

impl<'a> GraphView<'a> {
    /// The ordinary transport rows.
    pub const fn edges(graph: &'a TransportGraph) -> Self {
        Self {
            source: GraphViewSource::Graph(graph, false),
        }
    }

    /// The any-tile teleport rows.
    pub const fn teleports(graph: &'a TransportGraph) -> Self {
        Self {
            source: GraphViewSource::Graph(graph, true),
        }
    }

    /// A synthetic row list, for tests and non-packed fixtures.
    pub const fn owned(edges: &'a [TransportEdge]) -> Self {
        Self {
            source: GraphViewSource::Owned(edges),
        }
    }

    pub fn len(self) -> usize {
        match self.source {
            GraphViewSource::Graph(graph, true) => graph.teleport_count(),
            GraphViewSource::Graph(graph, false) => graph.edge_count(),
            GraphViewSource::Owned(edges) => edges.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<EdgeFactsRef<'a>> {
        match self.source {
            GraphViewSource::Graph(graph, true) => graph.teleport(index).map(EdgeFactsRef::Compact),
            GraphViewSource::Graph(graph, false) => graph.edge(index).map(EdgeFactsRef::Compact),
            GraphViewSource::Owned(edges) => edges.get(index).map(EdgeFactsRef::Owned),
        }
    }

    pub fn iter(self) -> impl Iterator<Item = EdgeFactsRef<'a>> + 'a {
        (0..self.len()).filter_map(move |index| self.get(index))
    }
}

/// Row counts needed to validate a reachability atlas against either the
/// compact runtime graph or the baker's mutable graph.
pub trait GraphCounts {
    fn edge_count(&self) -> usize;
    fn teleport_count(&self) -> usize;
}

impl GraphCounts for TransportGraph {
    fn edge_count(&self) -> usize {
        self.rows.len()
    }

    fn teleport_count(&self) -> usize {
        self.teleport_rows.len()
    }
}

impl GraphCounts for TransportGraphBuilder {
    fn edge_count(&self) -> usize {
        self.edges.len()
    }

    fn teleport_count(&self) -> usize {
        self.teleports.len()
    }
}

// Tests build graphs through the mutable baker form and pass them straight to
// planner entry points. Deref coercion keeps those call sites focused on the
// behavior under test; the compact graph is rebuilt on demand.
#[cfg(test)]
impl std::ops::Deref for TransportGraphBuilder {
    type Target = TransportGraph;

    fn deref(&self) -> &Self::Target {
        let mut graph = self.clone().build();
        let entries = self
            .at
            .iter()
            .flat_map(|(tile, rows)| {
                rows.iter()
                    .map(move |&index| (*tile, u32::try_from(index).unwrap_or(u32::MAX)))
            })
            .collect();
        graph.at = TakeoffIndex::from_entries(entries);
        Box::leak(Box::new(graph))
    }
}
