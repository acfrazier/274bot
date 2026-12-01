use client::config::Cache;

use super::{GameSnapshot, VarpView};

/// Why a varbit cannot be read from the current cache and snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarbitUnavailable {
    /// The selected cache has no definition at this id.
    MissingDefinition { id: i32 },
    /// The cache definition has no usable base-varp index.
    InvalidDefinition { id: i32, base_varp: i32 },
    /// The inclusive bit bounds are outside `0..=31` or reversed.
    InvalidBounds {
        id: i32,
        start_bit: i32,
        end_bit: i32,
    },
    /// The definition references no base varp in the selected cache.
    MissingBaseVarp { id: i32, base_varp: i32 },
    /// The snapshot has no row for the definition's base varp.
    MissingSnapshotValue { id: i32, base_varp: i32 },
    /// The caller has no independent receipt for the snapshot's base value.
    UnobservedBaseVarp { id: i32, base_varp: i32 },
}

/// Whether the selected base-varp value is known to have been received.
///
/// A snapshot row is not a packet receipt: the current snapshot representation
/// cannot distinguish an unobserved zero from a transmitted zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarbitObservation {
    /// The snapshot has a candidate base-varp value but no per-index receipt.
    Unknown { base_varp: i32, base_value: i32 },
}

/// Extracted varbit value and the observation status of its base varp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VarbitValue {
    /// The value extracted using the selected cache definition's bit range.
    pub value: i32,
    /// Whether this base value is known to have been received.
    pub observation: VarbitObservation,
}

/// Read a varbit from its selected-cache definition and the snapshot's current
/// base-varp value. Bounds are the cache's inclusive bit range; the function
/// never guesses a range or synthesizes a missing base value.
///
/// A returned snapshot row is not proof that the server sent its value. In
/// particular, a zero may be a default for an unobserved varp. The returned
/// observation is therefore [`VarbitObservation::Unknown`]; callers must
/// supply a separate observed-varp witness before treating it as observed.
pub fn varbit_value(
    snapshot: &GameSnapshot,
    cache: &Cache,
    id: i32,
) -> Result<VarbitValue, VarbitUnavailable> {
    let id_index = usize::try_from(id).map_err(|_| VarbitUnavailable::MissingDefinition { id })?;
    let definition = cache
        .varbits
        .get(id_index)
        .ok_or(VarbitUnavailable::MissingDefinition { id })?;

    let base_varp = definition.basevar;
    if base_varp < 0 {
        return Err(VarbitUnavailable::InvalidDefinition { id, base_varp });
    }
    let start_bit = definition.startbit;
    let end_bit = definition.endbit;
    if !(0..=31).contains(&start_bit) || !(start_bit..=31).contains(&end_bit) {
        return Err(VarbitUnavailable::InvalidBounds {
            id,
            start_bit,
            end_bit,
        });
    }

    let base_index = base_varp as usize;
    if cache.varps.get(base_index).is_none() {
        return Err(VarbitUnavailable::MissingBaseVarp { id, base_varp });
    }

    let value = snapshot
        .varps()
        .iter()
        .find(|row| row.index == base_varp)
        .map(|row: &VarpView| row.value)
        .ok_or(VarbitUnavailable::MissingSnapshotValue { id, base_varp })?;
    let width = (end_bit - start_bit + 1) as u32;
    let mask = if width == 32 {
        u32::MAX
    } else {
        (1_u32 << width) - 1
    };
    Ok(VarbitValue {
        value: ((value as u32 >> start_bit as u32) & mask) as i32,
        observation: VarbitObservation::Unknown {
            base_varp,
            base_value: value,
        },
    })
}
