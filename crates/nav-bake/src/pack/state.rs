//! Encoder for the optional V21 `STAT` and `ACTS` sections.

use api::snapshot::{LocLayer, WorldTile};
use nav_planner::pack::PackError;
use nav_planner::transport::{
    OperateAction, Sequence, SlotContent, StateTables, StateValue, StateVar,
};

type EncodedStateSections = (Vec<u8>, Vec<u8>);

fn byte(value: usize, what: &str) -> Result<u8, PackError> {
    u8::try_from(value).map_err(|_| PackError::BadLength(format!("{what} exceeds u8")))
}

fn short(value: usize, what: &str) -> Result<u16, PackError> {
    u16::try_from(value).map_err(|_| PackError::BadLength(format!("{what} exceeds u16")))
}

fn layer(layer: LocLayer) -> u8 {
    match layer {
        LocLayer::Wall => 0,
        LocLayer::WallDecoration => 1,
        LocLayer::Ground => 2,
        LocLayer::GroundDecoration => 3,
    }
}

fn put_tile(out: &mut Vec<u8>, tile: WorldTile) {
    for value in [tile.x, tile.z, tile.level] {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn encode_stat(tables: &StateTables) -> Result<Vec<u8>, PackError> {
    if tables.vars.len() > 256 {
        return Err(PackError::BadLength(
            "STAT variable count exceeds 256".into(),
        ));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_le_bytes());
    out.push(byte("loc_slots".len(), "STAT kind name")?);
    out.extend_from_slice(b"loc_slots");
    out.extend_from_slice(&short(tables.vars.len(), "STAT variable")?.to_le_bytes());
    for var in &tables.vars {
        write_stat_var(&mut out, var)?;
    }
    Ok(out)
}

fn write_stat_var(out: &mut Vec<u8>, var: &StateVar) -> Result<(), PackError> {
    if !(2..=8).contains(&var.values.len()) {
        return Err(PackError::BadLength(
            "STAT variable must have 2..=8 values".into(),
        ));
    }
    out.push(0); // loc_slots kind index
    out.push(byte(var.values.len(), "STAT value")?);
    for value in &var.values {
        write_stat_value(out, value)?;
    }
    Ok(())
}

fn write_stat_value(out: &mut Vec<u8>, value: &StateValue) -> Result<(), PackError> {
    if !(1..=4).contains(&value.probes.len()) {
        return Err(PackError::BadLength(
            "STAT value must have 1..=4 probes".into(),
        ));
    }
    out.push(byte(value.probes.len(), "STAT probe")?);
    for probe in &value.probes {
        put_tile(out, probe.tile);
        out.push(layer(probe.layer));
        let loc = match probe.content {
            SlotContent::Loc(id) => id,
            SlotContent::Empty => -1,
        };
        out.extend_from_slice(&loc.to_le_bytes());
    }
    Ok(())
}

fn encode_acts(tables: &StateTables) -> Result<Vec<u8>, PackError> {
    if tables.actions.len() > 256 || tables.paths.len() > 256 || tables.sequences.len() > 256 {
        return Err(PackError::BadLength("ACTS table count exceeds 256".into()));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&short(tables.actions.len(), "ACTS action")?.to_le_bytes());
    for action in &tables.actions {
        write_action(&mut out, action);
    }
    out.extend_from_slice(&short(tables.paths.len(), "ACTS path")?.to_le_bytes());
    for path in &tables.paths {
        write_path(&mut out, path)?;
    }
    out.extend_from_slice(&short(tables.sequences.len(), "ACTS sequence")?.to_le_bytes());
    for sequence in &tables.sequences {
        write_sequence(&mut out, sequence);
    }
    Ok(out)
}

fn write_action(out: &mut Vec<u8>, action: &OperateAction) {
    out.extend_from_slice(&action.loc_id.to_le_bytes());
    out.push(action.option);
    put_tile(out, action.at);
    out.push(layer(action.layer));
    put_tile(out, action.stand);
    out.extend_from_slice(&action.ticks.to_le_bytes());
    out.extend_from_slice(&action.var.0.to_le_bytes());
    out.push(action.from);
    out.push(action.to);
    out.extend_from_slice(&action.life.to_le_bytes());
    // V21 has no account requirement on an action.
    out.extend_from_slice(&0u32.to_le_bytes());
}

fn write_path(out: &mut Vec<u8>, path: &[WorldTile]) -> Result<(), PackError> {
    if !(2..=64).contains(&path.len()) {
        return Err(PackError::BadLength(
            "ACTS path must have 2..=64 tiles".into(),
        ));
    }
    out.extend_from_slice(&short(path.len(), "ACTS path tile")?.to_le_bytes());
    for tile in path {
        put_tile(out, *tile);
    }
    Ok(())
}

fn write_sequence(out: &mut Vec<u8>, sequence: &Sequence) {
    out.extend_from_slice(&sequence.action.to_le_bytes());
    out.extend_from_slice(&sequence.path.to_le_bytes());
    out.extend_from_slice(&sequence.crossing.to_le_bytes());
}

/// Encode the two state sections when the builder carries any state. Empty
/// state stays absent, preserving the Slice 1-3 pack shape byte for byte.
pub(super) fn encode_state(
    state: Option<&StateTables>,
) -> Result<Option<EncodedStateSections>, PackError> {
    let Some(tables) = state else {
        return Ok(None);
    };
    if tables.vars.is_empty()
        && tables.actions.is_empty()
        && tables.paths.is_empty()
        && tables.sequences.is_empty()
    {
        return Ok(None);
    }
    for action in &tables.actions {
        if action.var.0 as usize >= tables.vars.len() {
            return Err(PackError::BadLength(format!(
                "ACTS action references state variable {} of {}",
                action.var.0,
                tables.vars.len()
            )));
        }
    }
    Ok(Some((encode_stat(tables)?, encode_acts(tables)?)))
}
