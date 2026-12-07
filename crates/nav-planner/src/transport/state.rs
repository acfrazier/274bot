//! Snapshot observations and state-dependent transport actions.

use std::sync::Arc;

use api_read::snapshot::{GameSnapshot, LocLayer, WorldTile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateVarId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotContent {
    Loc(i32),
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    pub tile: WorldTile,
    pub layer: LocLayer,
    pub content: SlotContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateValue {
    pub probes: Box<[Probe]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateVar {
    pub values: Box<[StateValue]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateTerm {
    pub var: StateVarId,
    pub want: u8,
    pub spec: Arc<StateVar>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    State(StateTerm),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeExtra {
    pub conditions: Vec<Condition>,
    pub walk_through: bool,
    pub sequence: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperateAction {
    pub loc_id: i32,
    pub option: u8,
    pub at: WorldTile,
    pub layer: LocLayer,
    pub stand: WorldTile,
    pub ticks: i32,
    pub var: StateVarId,
    pub spec: Arc<StateVar>,
    pub from: u8,
    pub to: u8,
    pub life: i32,
}

/// Operate, walk, then cross. All indexes are local to one pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sequence {
    pub action: u16,
    pub path: u16,
    pub crossing: u32,
}

/// Pack-owned state descriptions and sequences; absent in a pack without state rows.
#[derive(Debug, Clone)]
pub struct StateTables {
    pub vars: Box<[Arc<StateVar>]>,
    pub actions: Box<[OperateAction]>,
    pub paths: Box<[Box<[WorldTile]>]>,
    pub sequences: Box<[Sequence]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeSeen {
    Holds,
    Differs,
    Unknown(UnknownWhy),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    Value(u8),
    Unknown(UnknownWhy),
}
/// Read every variable's current value from the snapshot, indexed by its
/// position in the pack's state-variable table. Variables whose probes are
/// outside the active zones, ambiguous, or otherwise unobservable are
/// omitted; an omitted variable makes its `state_is` condition unknown.
pub(crate) fn observe_values(
    vars: &[Arc<StateVar>],
    snapshot: &GameSnapshot,
) -> Box<[(StateVarId, u8)]> {
    vars.iter()
        .enumerate()
        .filter_map(|(index, spec)| match spec.observe(snapshot) {
            Observed::Value(value) => Some((StateVarId(index as u16), value)),
            Observed::Unknown(_) => None,
        })
        .collect()
}

/// In completeness-check order across all probes in a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnknownWhy {
    SceneNotReady,
    OtherLevel,
    OutsideActiveZones,
    ReplayIncomplete,
    SlotUnsettled,
    NoValueMatches,
    TwoValuesMatch,
}

impl Probe {
    pub fn observe(&self, snapshot: &GameSnapshot) -> ProbeSeen {
        if !snapshot.ingame() || snapshot.scene_state() != 2 {
            return ProbeSeen::Unknown(UnknownWhy::SceneNotReady);
        }
        self.observe_ready(snapshot)
    }

    fn observe_ready(&self, snapshot: &GameSnapshot) -> ProbeSeen {
        if let Some(why) = self.unobserved_why(snapshot) {
            return ProbeSeen::Unknown(why);
        }
        if self.observed_slot_content(snapshot) == self.content {
            ProbeSeen::Holds
        } else {
            ProbeSeen::Differs
        }
    }

    /// First completeness failure of the probe's preconditions, in
    /// completeness-check order; `None` when every precondition holds.
    fn unobserved_why(&self, snapshot: &GameSnapshot) -> Option<UnknownWhy> {
        if self.tile.level != snapshot.scene().level {
            return Some(UnknownWhy::OtherLevel);
        }
        if !snapshot.tile_in_active_zones(self.tile) {
            return Some(UnknownWhy::OutsideActiveZones);
        }
        if !snapshot.zone_replay_complete(self.tile) {
            return Some(UnknownWhy::ReplayIncomplete);
        }
        if !snapshot.loc_slot_settled(self.tile, self.layer) {
            return Some(UnknownWhy::SlotUnsettled);
        }
        None
    }

    /// The slot content the snapshot currently shows for this probe.
    fn observed_slot_content(&self, snapshot: &GameSnapshot) -> SlotContent {
        snapshot
            .locs()
            .iter()
            .find(|loc| loc.tile == self.tile && loc.layer == self.layer)
            .map_or(SlotContent::Empty, |loc| SlotContent::Loc(loc.id))
    }
}

impl StateVar {
    pub fn observe(&self, snapshot: &GameSnapshot) -> Observed {
        if !snapshot.ingame() || snapshot.scene_state() != 2 {
            return Observed::Unknown(UnknownWhy::SceneNotReady);
        }
        let mut incomplete = None::<UnknownWhy>;
        let mut matched = None;
        let mut ambiguous = false;
        for (index, value) in self.values.iter().enumerate() {
            let mut holds = true;
            for probe in &value.probes {
                match probe.observe_ready(snapshot) {
                    ProbeSeen::Holds => {}
                    ProbeSeen::Differs => holds = false,
                    ProbeSeen::Unknown(why) => {
                        incomplete = Some(incomplete.map_or(why, |prior| prior.min(why)));
                        holds = false;
                    }
                }
            }
            if holds {
                ambiguous |= matched.replace(index as u8).is_some();
            }
        }
        if let Some(why) = incomplete {
            Observed::Unknown(why)
        } else if ambiguous {
            Observed::Unknown(UnknownWhy::TwoValuesMatch)
        } else {
            matched.map_or(
                Observed::Unknown(UnknownWhy::NoValueMatches),
                Observed::Value,
            )
        }
    }
}
