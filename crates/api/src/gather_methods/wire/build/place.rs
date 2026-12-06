//! The placements phase: parsed placement rows become per-method spots and
//! contiguous buckets, ordered by level then tile then source position.

use super::super::decoder::Decoder;
use super::super::entities::resource_keys;
use super::super::invalid;
use super::super::types::{GapWire, Know};
use super::super::types2::{MovementWire, Placed, PlacementFile, Table};
use super::Built;
use crate::gather_methods::catalog::{
    Bucket, EntityKey, GatherMethod, GatherSpot, MethodExtra, SpotId,
};
use crate::gather_methods::catalog::{KIND_LOC, KIND_NPC};
use crate::gather_methods::SceneRegionInput;
use crate::selected::{EntityId, FactError, Gap, Knowledge, SourceSpan};
use crate::WorldTile;
use std::collections::HashMap;
use std::sync::Arc;

/// The shared state of the placements phase: parsed rows, their per-entity
/// index, movement rows, file names and the running spot-id counter.
pub(super) struct PlacementContext<'a> {
    pub placed: &'a [Placed],
    pub rows_by_entity: &'a HashMap<EntityKey, Vec<u32>>,
    pub movements: &'a HashMap<i32, Knowledge<Option<SceneRegionInput>>>,
    pub files: &'a [Arc<str>],
    pub table: &'a Table,
    pub next_spot: u32,
}

impl Decoder {
    pub(super) fn attach_placements(
        &mut self,
        built: &mut Built,
        placement_files: Vec<PlacementFile<'_>>,
        movement_wires: Vec<MovementWire>,
        table: &Table,
    ) -> Result<(), FactError> {
        let (files, placed) = self.parse_placements(&placement_files, table)?;
        let rows_by_entity = rows_by_entity(&placed);
        let movements = self.movements(movement_wires)?;
        let mut ctx = PlacementContext {
            placed: &placed,
            rows_by_entity: &rows_by_entity,
            movements: &movements,
            files: &files,
            table,
            next_spot: 0,
        };
        let Built {
            methods,
            extras,
            span_states,
            ..
        } = built;
        for ((method, extra), state) in methods
            .iter_mut()
            .zip(extras.iter_mut())
            .zip(span_states.drain(..))
        {
            self.method_spots(method, extra, state, &mut ctx)?;
        }
        Ok(())
    }

    fn method_spots(
        &mut self,
        method: &mut GatherMethod,
        extra: &mut MethodExtra,
        state: Know<()>,
        ctx: &mut PlacementContext<'_>,
    ) -> Result<(), FactError> {
        let keys = resource_keys(method);
        if matches!(state, Know::Unknown { .. }) {
            method.spots = self.know(state, |_, ()| Ok(Arc::<[GatherSpot]>::from(Vec::new())))?;
            extra.first_spot = ctx.next_spot;
            return Ok(());
        }
        if matches!(method.targets, Knowledge::Unknown(_)) {
            return Err(invalid(format!(
                "method {} has placements without targets",
                method.id.0
            )));
        }
        let mut order: Vec<u32> = keys
            .iter()
            .flat_map(|key| ctx.rows_by_entity.get(key).into_iter().flatten().copied())
            .collect();
        order.sort_unstable_by_key(|at| spot_sort_key(&ctx.placed[*at as usize]));
        let (spots, buckets) = build_spot_rows(&order, ctx)?;
        extra.first_spot = ctx.next_spot;
        ctx.next_spot = ctx
            .next_spot
            .checked_add(spots.len() as u32)
            .ok_or_else(|| invalid("placement ids overflow"))?;
        extra.buckets = buckets.into_boxed_slice();
        let rows: Arc<[GatherSpot]> = spots.into();
        method.spots = self.spot_state(state, rows)?;
        Ok(())
    }

    fn spot_state(
        &mut self,
        state: Know<()>,
        rows: Arc<[GatherSpot]>,
    ) -> Result<Knowledge<Arc<[GatherSpot]>>, FactError> {
        match state {
            Know::Known { .. } => Ok(Knowledge::Known(rows)),
            Know::Partial { gaps, .. } => {
                if gaps.is_empty() {
                    return Err(invalid("a partial fact must carry at least one gap"));
                }
                Ok(Knowledge::Partial {
                    known: rows,
                    gaps: self.gaps_of(gaps)?,
                })
            }
            Know::Unknown { .. } => unreachable!("handled above"),
        }
    }

    fn gaps_of(&mut self, gaps: Vec<GapWire>) -> Result<Arc<[Gap]>, FactError> {
        let mut out = Vec::with_capacity(gaps.len());
        for gap in gaps {
            out.push(self.gap(gap)?);
        }
        Ok(out.into())
    }
}

fn rows_by_entity(placed: &[Placed]) -> HashMap<EntityKey, Vec<u32>> {
    let mut rows_by_entity: HashMap<EntityKey, Vec<u32>> = HashMap::new();
    for (index, row) in placed.iter().enumerate() {
        rows_by_entity
            .entry(row.key)
            .or_default()
            .push(index as u32);
    }
    rows_by_entity
}

fn spot_sort_key(row: &Placed) -> (i32, i32, i32, i32, i32, (u8, i32), u32, u32) {
    (
        row.level,
        row.x >> 6,
        row.z >> 6,
        row.x,
        row.z,
        row.key,
        row.file,
        row.line,
    )
}

fn build_spot_rows(
    order: &[u32],
    ctx: &mut PlacementContext<'_>,
) -> Result<(Vec<GatherSpot>, Vec<Bucket>), FactError> {
    let mut spots: Vec<GatherSpot> = Vec::with_capacity(order.len());
    let mut buckets: Vec<Bucket> = Vec::new();
    for (offset, at) in order.iter().enumerate() {
        let row = &ctx.placed[*at as usize];
        spots.push(spot_for_row(row, offset as u32, ctx)?);
        push_bucket(&mut buckets, row, offset as u32);
    }
    Ok((spots, buckets))
}

fn spot_for_row(
    row: &Placed,
    offset: u32,
    ctx: &PlacementContext<'_>,
) -> Result<GatherSpot, FactError> {
    let entity = ctx.table.get(row.key, "placed")?;
    let (width, length) = if row.angle & 1 == 1 {
        (entity.length, entity.width)
    } else {
        (entity.width, entity.length)
    };
    let movement = match row.key.0 {
        KIND_NPC => ctx
            .movements
            .get(&row.key.1)
            .cloned()
            .ok_or_else(|| invalid(format!("npc {} has no movement row", row.key.1)))?,
        _ => Knowledge::Known(None),
    };
    Ok(GatherSpot {
        id: SpotId(
            ctx.next_spot
                .checked_add(offset)
                .ok_or_else(|| invalid("placement ids overflow"))?,
        ),
        entity: match row.key.0 {
            KIND_LOC => EntityId::Loc(row.key.1),
            _ => EntityId::Npc(row.key.1),
        },
        origin: WorldTile {
            x: row.x,
            z: row.z,
            level: row.level,
        },
        width,
        length,
        movement,
        source: SourceSpan {
            file: Arc::clone(&ctx.files[row.file as usize]),
            first: row.line,
            last: row.line,
        },
    })
}

fn push_bucket(buckets: &mut Vec<Bucket>, row: &Placed, offset: u32) {
    let (mx, mz) = (row.x >> 6, row.z >> 6);
    match buckets.last_mut() {
        Some(last) if (last.level, last.mx, last.mz) == (row.level, mx, mz) => {
            last.end = offset + 1;
        }
        _ => buckets.push(Bucket {
            level: row.level,
            mx,
            mz,
            start: offset,
            end: offset + 1,
        }),
    }
}
