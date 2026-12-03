//! V21 `STAT` and `ACTS` sections: loc-slot state variables and the one
//! operate/walk/cross sequences they parameterise.

use std::sync::Arc;

use api::snapshot::{LocLayer, WorldTile};

use crate::transport::{
    OperateAction, Probe, Sequence, SlotContent, StateTables, StateValue, StateVar, StateVarId,
};

use super::{read_i32, read_u16, read_u32, read_u8, PackError, PackRead};

/// Every structural failure the `ACTS` sequence decoder can prove without the
/// collision grid. Cross-row and collision checks are completed after `EDGE`
/// is available and use the same error type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceFault {
    ActionCount,
    PathCount,
    SequenceCount,
    SequenceIndex,
    ActionIndex,
    PathIndex,
    CrossingIndex,
    StateVariable,
    StateValue,
    ActionLayer,
    ActionTicks,
    ActionLife,
    ActionRequirement,
    PathLength,
    PathStart,
    SequenceTakeoff,
    SequenceShape,
    SequenceWalkThrough,
    CrossingRow,
    CrossingState,
    CrossingRequirement,
    PathLevel,
    PathStep,
    PathStand,
    PathTakeoff,
}

impl std::fmt::Display for SequenceFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

fn fault(fault: SequenceFault) -> PackError {
    PackError::SequenceInvalid { fault }
}

fn layer(value: u8) -> Option<LocLayer> {
    match value {
        0 => Some(LocLayer::Wall),
        1 => Some(LocLayer::WallDecoration),
        2 => Some(LocLayer::Ground),
        3 => Some(LocLayer::GroundDecoration),
        _ => None,
    }
}

fn tile<R: PackRead>(reader: &mut R) -> Result<WorldTile, PackError> {
    Ok(WorldTile {
        x: read_i32(reader)?,
        z: read_i32(reader)?,
        level: read_i32(reader)?,
    })
}

/// Decode `STAT` into its variables. A variable's kind name must be the one
/// V21 knows; a future name is refused rather than guessed.
pub(super) fn read_stat<R: PackRead>(reader: &mut R) -> Result<Vec<Arc<StateVar>>, PackError> {
    let kind_count = read_u16(reader)? as usize;
    if kind_count == 0 {
        if read_u16(reader)? != 0 {
            return Err(PackError::BadLength(
                "STAT has variables but no state kind".into(),
            ));
        }
        return Ok(Vec::new());
    }
    let mut kinds = Vec::with_capacity(kind_count.min(reader.remaining()));
    for _ in 0..kind_count {
        let len = read_u8(reader)? as usize;
        let mut name = vec![0; len];
        reader.read_bytes_exact(&mut name)?;
        let name = String::from_utf8(name)
            .map_err(|_| PackError::BadLength("STAT kind name is not UTF-8".into()))?;
        if name != "loc_slots" {
            return Err(PackError::UnknownStateKind {
                name: name.into_boxed_str(),
            });
        }
        if kinds.contains(&name) {
            return Err(PackError::BadLength("STAT repeats state kind".into()));
        }
        kinds.push(name);
    }
    let var_count = read_u16(reader)? as usize;
    if var_count > 256 {
        return Err(PackError::BadLength(
            "STAT variable count exceeds 256".into(),
        ));
    }
    let mut vars = Vec::with_capacity(var_count);
    for _ in 0..var_count {
        let kind = read_u8(reader)? as usize;
        if kind >= kinds.len() {
            return Err(PackError::BadLength("STAT variable kind is missing".into()));
        }
        let value_count = read_u8(reader)? as usize;
        if !(2..=8).contains(&value_count) {
            return Err(PackError::BadLength(
                "STAT variable must have 2..=8 values".into(),
            ));
        }
        let mut values = Vec::with_capacity(value_count);
        for _ in 0..value_count {
            let probe_count = read_u8(reader)? as usize;
            if !(1..=4).contains(&probe_count) {
                return Err(PackError::BadLength(
                    "STAT value must have 1..=4 probes".into(),
                ));
            }
            let mut probes = Vec::with_capacity(probe_count);
            for _ in 0..probe_count {
                let at = tile(reader)?;
                let layer = layer(read_u8(reader)?).ok_or_else(|| {
                    PackError::BadLength("STAT probe layer is not in 0..=3".into())
                })?;
                let loc = read_i32(reader)?;
                let content = match loc {
                    -1 => SlotContent::Empty,
                    id if id >= 0 => SlotContent::Loc(id),
                    _ => return Err(PackError::BadLength("STAT probe loc is below -1".into())),
                };
                probes.push(Probe {
                    tile: at,
                    layer,
                    content,
                });
            }
            values.push(StateValue {
                probes: probes.into_boxed_slice(),
            });
        }
        vars.push(Arc::new(StateVar {
            values: values.into_boxed_slice(),
        }));
    }
    Ok(vars)
}

struct RawAction {
    loc_id: i32,
    option: u8,
    at: WorldTile,
    layer: LocLayer,
    stand: WorldTile,
    ticks: i32,
    var: u16,
    from: u8,
    to: u8,
    life: i32,
}

/// Decode `ACTS`. State-variable references are resolved after `STAT`, since
/// the table order alone does not make that dependency.
pub(super) struct RawActs {
    actions: Vec<RawAction>,
    paths: Vec<Box<[WorldTile]>>,
    sequences: Vec<Sequence>,
}

pub(super) fn read_acts<R: PackRead>(reader: &mut R) -> Result<RawActs, PackError> {
    let action_count = read_u16(reader)? as usize;
    if action_count > 256 {
        return Err(fault(SequenceFault::ActionCount));
    }
    let mut actions = Vec::with_capacity(action_count);
    for _ in 0..action_count {
        let loc_id = read_i32(reader)?;
        let option = read_u8(reader)?;
        let at = tile(reader)?;
        let layer = layer(read_u8(reader)?).ok_or_else(|| fault(SequenceFault::ActionLayer))?;
        let stand = tile(reader)?;
        let ticks = read_i32(reader)?;
        if ticks < 0 {
            return Err(fault(SequenceFault::ActionTicks));
        }
        let var = read_u16(reader)?;
        let from = read_u8(reader)?;
        let to = read_u8(reader)?;
        let life = read_i32(reader)?;
        if life <= 0 {
            return Err(fault(SequenceFault::ActionLife));
        }
        let requirement_set = read_u32(reader)?;
        if requirement_set != 0 {
            return Err(fault(SequenceFault::ActionRequirement));
        }
        actions.push(RawAction {
            loc_id,
            option,
            at,
            layer,
            stand,
            ticks,
            var,
            from,
            to,
            life,
        });
    }
    let path_count = read_u16(reader)? as usize;
    if path_count > 256 {
        return Err(fault(SequenceFault::PathCount));
    }
    let mut paths = Vec::with_capacity(path_count);
    for _ in 0..path_count {
        let tile_count = read_u16(reader)? as usize;
        if !(2..=64).contains(&tile_count) {
            return Err(fault(SequenceFault::PathLength));
        }
        let mut path = Vec::with_capacity(tile_count);
        for _ in 0..tile_count {
            path.push(tile(reader)?);
        }
        paths.push(path.into_boxed_slice());
    }
    let sequence_count = read_u16(reader)? as usize;
    if sequence_count > 256 {
        return Err(fault(SequenceFault::SequenceCount));
    }
    let mut sequences = Vec::with_capacity(sequence_count);
    for _ in 0..sequence_count {
        let action = read_u16(reader)?;
        let path = read_u16(reader)?;
        let crossing = read_u32(reader)?;
        sequences.push(Sequence {
            action,
            path,
            crossing,
        });
    }
    Ok(RawActs {
        actions,
        paths,
        sequences,
    })
}

pub(super) fn finish_state(
    vars: Option<Vec<Arc<StateVar>>>,
    acts: Option<RawActs>,
) -> Result<Option<StateTables>, PackError> {
    if vars.is_none() && acts.is_none() {
        return Ok(None);
    }
    let vars = vars.unwrap_or_default();
    let raw = acts.unwrap_or(RawActs {
        actions: Vec::new(),
        paths: Vec::new(),
        sequences: Vec::new(),
    });
    let mut actions = Vec::with_capacity(raw.actions.len());
    for action in raw.actions {
        let spec = vars
            .get(action.var as usize)
            .ok_or_else(|| fault(SequenceFault::StateVariable))?;
        let values = spec.values.len();
        if usize::from(action.from) >= values || usize::from(action.to) >= values {
            return Err(fault(SequenceFault::StateValue));
        }
        if action.from == action.to {
            return Err(fault(SequenceFault::StateValue));
        }
        actions.push(OperateAction {
            loc_id: action.loc_id,
            option: action.option,
            at: action.at,
            layer: action.layer,
            stand: action.stand,
            ticks: action.ticks,
            var: StateVarId(action.var),
            spec: Arc::clone(spec),
            from: action.from,
            to: action.to,
            life: action.life,
        });
    }
    for sequence in &raw.sequences {
        if usize::from(sequence.action) >= actions.len() {
            return Err(fault(SequenceFault::ActionIndex));
        }
        if usize::from(sequence.path) >= raw.paths.len() {
            return Err(fault(SequenceFault::PathIndex));
        }
    }
    Ok(Some(StateTables {
        vars: vars.into_boxed_slice(),
        actions: actions.into_boxed_slice(),
        paths: raw.paths.into_boxed_slice(),
        sequences: raw.sequences.into_boxed_slice(),
    }))
}
