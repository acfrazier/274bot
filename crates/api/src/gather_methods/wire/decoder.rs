//! The string-interning decoder: span, gap, key and `Know` cell conversion,
//! movement rows, and placement-row parsing shared by the build phases.

use super::invalid;
use super::types::{GapWire, Know, RegionWire};
use super::types2::{MovementWire, Placed, PlacementFile, RespawnWire, Table};
use crate::gather_methods::catalog::{RespawnFact, RespawnScale, KIND_LOC, KIND_NPC};
use crate::gather_methods::SceneRegionInput;
use crate::selected::{FactError, FactKey, FactStrings, Gap, Knowledge, SourceSpan};
use std::sync::Arc;

pub type Cells<T> = Knowledge<Arc<[T]>>;

#[derive(Default)]
pub(super) struct Decoder {
    pub(super) strings: FactStrings,
}

impl Decoder {
    pub(super) fn span(&mut self, text: &str) -> Result<SourceSpan, FactError> {
        let bad = || invalid(format!("source ref {text:?} is not file:first-last"));
        let (file, range) = text.rsplit_once(':').ok_or_else(bad)?;
        let (first, last) = range.split_once('-').ok_or_else(bad)?;
        let (first, last): (u32, u32) = (
            first.parse().map_err(|_| bad())?,
            last.parse().map_err(|_| bad())?,
        );
        if file.is_empty() || first == 0 || last < first {
            return Err(bad());
        }
        Ok(SourceSpan {
            file: self.strings.intern(file),
            first,
            last,
        })
    }

    pub(super) fn spans(&mut self, refs: &[String]) -> Result<Arc<[SourceSpan]>, FactError> {
        refs.iter().map(|text| self.span(text)).collect()
    }

    pub(super) fn gap(&mut self, wire: GapWire) -> Result<Gap, FactError> {
        if wire.code.is_empty() {
            return Err(invalid("a gap must carry a code"));
        }
        Ok(Gap {
            code: self.strings.intern(&wire.code),
            sources: self.spans(&wire.sources)?,
        })
    }

    pub(super) fn key(&mut self, text: &str) -> FactKey {
        FactKey(self.strings.intern(text))
    }

    pub(super) fn know<T, U>(
        &mut self,
        wire: Know<T>,
        convert: impl FnOnce(&mut Self, T) -> Result<U, FactError>,
    ) -> Result<Knowledge<U>, FactError> {
        Ok(match wire {
            Know::Known { value } => Knowledge::Known(convert(self, value)?),
            Know::Partial { value, gaps } => {
                if gaps.is_empty() {
                    return Err(invalid("a partial fact must carry at least one gap"));
                }
                let known = convert(self, value)?;
                let gaps = gaps
                    .into_iter()
                    .map(|gap| self.gap(gap))
                    .collect::<Result<Arc<[Gap]>, _>>()?;
                Knowledge::Partial { known, gaps }
            }
            Know::Unknown { gap } => Knowledge::Unknown(self.gap(gap)?),
        })
    }

    pub(super) fn cells<T, U>(
        &mut self,
        wire: Know<Vec<T>>,
        mut convert: impl FnMut(&mut Self, T) -> Result<U, FactError>,
    ) -> Result<Cells<U>, FactError> {
        self.know(wire, move |this, rows| {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                out.push(convert(this, row)?);
            }
            Ok(out.into())
        })
    }

    pub(super) fn respawn(&mut self, wire: RespawnWire) -> Result<RespawnFact, FactError> {
        let source = self.span(&wire.source)?;
        let scale = self.know(wire.scale, |this, scale| {
            if scale.min_ticks > scale.max_ticks {
                return Err(invalid("respawn scale bounds are inverted"));
            }
            Ok(RespawnScale {
                rule: this.key(&scale.rule),
                min_ticks: scale.min_ticks,
                max_ticks: scale.max_ticks,
                sources: this.spans(&scale.sources)?,
            })
        })?;
        Ok(RespawnFact {
            raw: wire.raw,
            scale,
            source,
        })
    }

    pub(super) fn movements(
        &mut self,
        wires: Vec<MovementWire>,
    ) -> Result<std::collections::HashMap<i32, Knowledge<Option<SceneRegionInput>>>, FactError>
    {
        let mut out = std::collections::HashMap::with_capacity(wires.len());
        for wire in wires {
            let region = self.know(wire.region, |_, region| Ok(region.map(region_input)))?;
            if out.insert(wire.npc, region).is_some() {
                return Err(invalid(format!("npc {} has two movement rows", wire.npc)));
            }
        }
        Ok(out)
    }

    pub(super) fn parse_placements(
        &mut self,
        files: &[PlacementFile],
        table: &Table,
    ) -> Result<(Vec<Arc<str>>, Vec<Placed>), FactError> {
        let mut names = Vec::with_capacity(files.len());
        let mut placed = Vec::with_capacity(files.iter().map(|file| file.rows.len()).sum());
        for (index, file) in files.iter().enumerate() {
            let (mx, mz) = map_file_coords(file.file)?;
            names.push(self.strings.intern(file.file));
            placed.extend(parse_placement_rows(file, index as u32, mx, mz, table)?);
        }
        Ok((names, placed))
    }
}

fn region_input(region: RegionWire) -> SceneRegionInput {
    SceneRegionInput {
        min_x: region.min_x,
        min_z: region.min_z,
        max_x: region.max_x,
        max_z: region.max_z,
        level: region.level,
    }
}

fn map_file_coords(file: &str) -> Result<(i32, i32), FactError> {
    file.strip_prefix("maps/m")
        .and_then(|rest| rest.strip_suffix(".jm2"))
        .and_then(|rest| rest.split_once('_'))
        .and_then(|(mx, mz)| Some((mx.parse::<i32>().ok()?, mz.parse::<i32>().ok()?)))
        .ok_or_else(|| invalid(format!("{file}: not a map file name")))
}

fn parse_placement_rows(
    file: &PlacementFile<'_>,
    index: u32,
    mx: i32,
    mz: i32,
    table: &Table,
) -> Result<Vec<Placed>, FactError> {
    let bad = |row: &str| invalid(format!("{}: malformed placement row {row:?}", file.file));
    let mut placed = Vec::with_capacity(file.rows.len());
    for row in &file.rows {
        placed.push(parse_placement_row(row, index, mx, mz, table, &bad)?);
    }
    Ok(placed)
}

fn parse_placement_row(
    row: &str,
    index: u32,
    mx: i32,
    mz: i32,
    table: &Table,
    bad: &dyn Fn(&str) -> FactError,
) -> Result<Placed, FactError> {
    let mut parts = row.split(' ');
    let (Some(line), Some(level), Some(lx), Some(lz), Some(entity), Some(angle), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(bad(row));
    };
    let (line, level, lx, lz, angle) = (
        parse_number(line, bad, row)?,
        parse_number(level, bad, row)?,
        parse_number(lx, bad, row)?,
        parse_number(lz, bad, row)?,
        parse_number(angle, bad, row)?,
    );
    if line < 1
        || !(0..4).contains(&level)
        || !(0..64).contains(&lx)
        || !(0..64).contains(&lz)
        || !(0..4).contains(&angle)
    {
        return Err(bad(row));
    }
    let key = entity_key_of(entity, bad)?;
    table.get(key, "placed")?;
    Ok(Placed {
        file: index,
        line: line as u32,
        level,
        x: mx * 64 + lx,
        z: mz * 64 + lz,
        key,
        angle: angle as u8,
    })
}

fn parse_number(text: &str, bad: &dyn Fn(&str) -> FactError, row: &str) -> Result<i32, FactError> {
    text.parse::<i32>().map_err(|_| bad(row))
}

fn entity_key_of(entity: &str, bad: &dyn Fn(&str) -> FactError) -> Result<(u8, i32), FactError> {
    let (kind, id) = entity.split_at(entity.len().min(1));
    Ok((
        match kind {
            "l" => KIND_LOC,
            "n" => KIND_NPC,
            _ => return Err(bad(entity)),
        },
        id.parse::<i32>().map_err(|_| bad(entity))?,
    ))
}
