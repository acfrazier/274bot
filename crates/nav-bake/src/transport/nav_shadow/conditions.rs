//! Candidate landings and the state conditions a run needs.

use crate::transport::stage_doors::Needs;
use rs2vm::machine::{
    Cond, CondClass, DeferKind, Effect, End, Expr, PathResult, PlayerPos, Pred, Run, Value,
};
use rs2vm::{Coord, Site};

use super::*;

pub(super) fn candidate_landing(
    path: &PathResult,
    role: &str,
    at: WorldTile,
    stand: Option<WorldTile>,
) -> Option<(WorldTile, Option<WorldTile>)> {
    // Engine faults terminate without rolling back an earlier move. Unsupported or
    // bounded execution cannot prove that the remaining script leaves it in place.
    if !matches!(
        path.end,
        End::Finished | End::AwaitingInput | End::EngineError(_)
    ) {
        return None;
    }
    let movement = path.effects.iter().rev().find_map(|record| {
        if let Effect::Move { to, .. } = &record.effect {
            Some(*to)
        } else {
            None
        }
    })?;
    candidate_landing_from_position(role, movement, at, stand)
}

pub(super) fn candidate_landing_from_position(
    role: &str,
    movement: PlayerPos,
    at: WorldTile,
    stand: Option<WorldTile>,
) -> Option<(WorldTile, Option<WorldTile>)> {
    match (role, movement) {
        ("wall", PlayerPos::Tile(coord)) => Some((tile_of(coord), None)),
        ("wall", PlayerPos::Rel { dx, dlevel, dz }) => {
            let stand = stand?;
            let coord = Coord::new(stand.x, stand.level, stand.z).offset(dx, dlevel, dz);
            Some((tile_of(coord), None))
        }
        ("ladder", PlayerPos::Tile(coord)) => Some((tile_of(coord), None)),
        (
            "ladder",
            PlayerPos::Rel {
                dx: 0,
                dlevel,
                dz: 0,
            },
        ) => {
            let delta = WorldTile {
                x: 0,
                z: 0,
                level: dlevel,
            };
            Some((offset_tile(at, delta), Some(delta)))
        }
        (
            "ladder",
            PlayerPos::Rel {
                dx: 0,
                dlevel: 0,
                dz,
            },
        ) if dz == nav_planner::transport::CELLAR_SHIFT
            || dz == -nav_planner::transport::CELLAR_SHIFT =>
        {
            let delta = WorldTile {
                x: 0,
                z: dz,
                level: 0,
            };
            Some((offset_tile(at, delta), Some(delta)))
        }
        _ => None,
    }
}

pub(super) fn tile_of(coord: Coord) -> WorldTile {
    WorldTile {
        x: coord.x(),
        z: coord.z(),
        level: coord.level(),
    }
}

pub(super) fn offset_tile(tile: WorldTile, delta: WorldTile) -> WorldTile {
    let coord = Coord::new(tile.x, tile.level, tile.z).offset(delta.x, delta.level, delta.z);
    tile_of(coord)
}

pub(super) fn path_effects_admitted(path: &PathResult) -> bool {
    let Some(last_move) = path
        .effects
        .iter()
        .rposition(|record| matches!(record.effect, Effect::Move { .. }))
    else {
        return false;
    };
    path.effects.iter().enumerate().all(|(index, record)| {
        let after = index > last_move;
        match &record.effect {
            Effect::Move { .. }
            | Effect::NoMove { .. }
            | Effect::Delay { .. }
            | Effect::Loc { .. }
            | Effect::Message { .. }
            | Effect::Cosmetic { .. }
            | Effect::Npc { .. }
            | Effect::Obj { .. }
            | Effect::Modal { .. }
            | Effect::WeakQueueCleared => true,
            Effect::VarWrite { .. } => after,
            Effect::Defer { kind, .. } => after && *kind == DeferKind::Cancel,
            Effect::Inv { .. } => false,
        }
    })
}

pub(super) fn relative_effects_safe(path: &PathResult) -> bool {
    path.effects.iter().all(|record| {
        matches!(
            record.effect,
            Effect::Move { .. }
                | Effect::Delay { .. }
                | Effect::Message { .. }
                | Effect::Cosmetic { .. }
        )
    })
}

pub(super) fn condition_order(
    run: &Run,
    condition: &Cond,
    program: &Program,
    worn_slots: &HashMap<i32, i32>,
    observable: &super::super::ObservableGates,
) -> u32 {
    if condition_needs(run, condition, program, worn_slots, observable).is_none() {
        return 0;
    }
    let Some((value, _, _)) = comparison(condition) else {
        return 0;
    };
    let Some(atom) = direct_atom(run, value) else {
        return 0;
    };
    match atom.kind {
        rs2vm::machine::AtomKind::InvTotal { .. } | rs2vm::machine::AtomKind::InvSlot { .. } => 1,
        rs2vm::machine::AtomKind::Stat { .. } | rs2vm::machine::AtomKind::Members => 2,
        rs2vm::machine::AtomKind::Varp(_) => 3,
        _ => 0,
    }
}

pub(super) fn condition_needs(
    run: &Run,
    condition: &Cond,
    program: &Program,
    worn_slots: &HashMap<i32, i32>,
    observable: &super::super::ObservableGates,
) -> Option<Needs> {
    let (value, operator, constant) = comparison(condition)?;
    let atom = direct_atom(run, value)?;
    if selection_truth(run, condition, program, worn_slots, observable)? != condition.truth {
        return None;
    }
    let effective = if condition.truth {
        operator
    } else {
        operator.negate()
    };
    let mut needs = Needs::default();
    match atom.kind {
        rs2vm::machine::AtomKind::Varp(id) => {
            if let Some(window) = observable.signal_window(i32::from(id.0)) {
                let window = stage_window_requirement(window, effective, constant)?;
                needs.quests.push(api::selected::QuestGate::Window(window));
                return Some(needs);
            }
            program.packs.varps.get(&id)?;
            let minimum = lower_bound(effective, constant)?;
            if minimum > 0 {
                needs.varps.push((i32::from(id.0), minimum));
            }
            Some(needs)
        }
        rs2vm::machine::AtomKind::Stat { id, .. } => {
            let minimum = lower_bound(effective, constant)?;
            needs.skills.extend((minimum > 0).then_some((id, minimum)));
            Some(needs)
        }
        rs2vm::machine::AtomKind::Members => {
            needs.members = true;
            Some(needs)
        }
        rs2vm::machine::AtomKind::InvTotal { inv, obj } => {
            inv_total_needs(program, inv, obj, effective, constant)
        }
        rs2vm::machine::AtomKind::InvSlot { inv, slot } => inv_slot_needs(
            program,
            worn_slots,
            (inv, slot),
            operator,
            condition.truth,
            constant,
        ),
        _ => None,
    }
}

/// The requirement of a total-count inventory atom, worn or held.
fn inv_total_needs(
    program: &Program,
    inv: i32,
    obj: i32,
    effective: rs2vm::machine::CmpOp,
    constant: i32,
) -> Option<Needs> {
    let worn = inventory_is_worn(program, inv);
    let (minimum, forbidden) = inventory_requirement(effective, constant)?;
    let mut needs = Needs::default();
    if forbidden {
        if worn {
            needs.forbidden_worn.push(obj);
        } else {
            needs.forbidden_held.push(obj);
        }
    } else if minimum > 0 {
        if worn {
            needs.worn.push((obj, minimum));
        } else {
            needs.items.push((obj, minimum));
        }
    }
    Some(needs)
}

/// The requirement of one worn-slot atom: the object must sit in `slot`.
fn inv_slot_needs(
    program: &Program,
    worn_slots: &HashMap<i32, i32>,
    (inv, slot): (i32, i32),
    operator: rs2vm::machine::CmpOp,
    truth: bool,
    constant: i32,
) -> Option<Needs> {
    if !inventory_is_worn(program, inv) {
        return None;
    }
    let object = constant;
    if object <= 0 || worn_slots.get(&object) != Some(&slot) {
        return None;
    }
    let mut needs = Needs::default();
    match (operator, truth) {
        (rs2vm::machine::CmpOp::Eq, true) | (rs2vm::machine::CmpOp::Ne, false) => {
            needs.worn.push((object, 1))
        }
        (rs2vm::machine::CmpOp::Eq, false) | (rs2vm::machine::CmpOp::Ne, true) => {
            needs.forbidden_worn.push(object)
        }
        _ => return None,
    }
    Some(needs)
}

pub(super) fn comparison(condition: &Cond) -> Option<(Value, rs2vm::machine::CmpOp, i32)> {
    let Pred::Cmp { lhs, op, rhs } = &condition.pred else {
        return None;
    };
    match (*lhs, *rhs) {
        (Value::Sym(_), Value::Known(value)) => Some((*lhs, *op, value)),
        (Value::Known(value), Value::Sym(_)) => Some((*rhs, op.reverse(), value)),
        _ => None,
    }
}

pub(super) fn direct_atom(run: &Run, value: Value) -> Option<&rs2vm::machine::Atom> {
    let Value::Sym(expression) = value else {
        return None;
    };
    let Expr::Atom(atom) = run.arena.expr(expression)? else {
        return None;
    };
    run.arena.atom(*atom)
}

pub(super) fn command_at(program: &Program, site: Site) -> Option<&str> {
    let instruction = program.script(site.script)?.code.get(site.pc as usize)?;
    program.opcode(instruction.opcode)
}

pub(super) fn members_sources(run: &Run, conditions: &[Cond], program: &Program) -> Vec<String> {
    let mut sources = Vec::new();
    for condition in conditions {
        let Some((value, _, _)) = comparison(condition) else {
            continue;
        };
        let Some(atom) = direct_atom(run, value) else {
            continue;
        };
        if atom.kind != rs2vm::machine::AtomKind::Members {
            continue;
        }
        let allocation = atom.site == Site::default();
        let site = if allocation {
            condition.site
        } else {
            atom.site
        };
        let command = command_at(program, site).unwrap_or("unknown command");
        let source_kind = if allocation { "allocation" } else { "script" };
        sources.push(format!(
            "{source_kind}: {command} at {}",
            program.format_site(site)
        ));
    }
    sources.sort();
    sources.dedup();
    sources
}

pub(super) fn stage_window_requirement(
    window: &api::selected::StageWindow,
    operator: rs2vm::machine::CmpOp,
    value: i32,
) -> Option<api::selected::StageWindow> {
    let mut selected = window.clone();
    let minimum = selected.values.min?;
    let maximum = selected.values.max?;
    if operator == rs2vm::machine::CmpOp::Eq {
        if !(minimum..=maximum).contains(&value) {
            return None;
        }
        selected.values.min = Some(value);
        selected.values.max = Some(value);
        return Some(selected);
    }
    if operator == rs2vm::machine::CmpOp::Ne && (value < minimum || value > maximum) {
        return Some(selected);
    }
    let minimum = lower_bound(operator, value)?.max(minimum);
    if minimum > maximum {
        return None;
    }
    selected.values.min = Some(minimum);
    Some(selected)
}

pub(super) fn lower_bound(operator: rs2vm::machine::CmpOp, value: i32) -> Option<i32> {
    use rs2vm::machine::CmpOp::{Ge, Gt, Ne};
    match operator {
        Ge => Some(value),
        Gt => value.checked_add(1),
        Ne if value < 0 => Some(0),
        Ne if value == 0 => Some(1),
        Ne => value.checked_add(1),
        _ => None,
    }
}

pub(super) fn inventory_requirement(
    operator: rs2vm::machine::CmpOp,
    value: i32,
) -> Option<(i32, bool)> {
    use rs2vm::machine::CmpOp::{Eq, Ge, Gt, Le, Lt, Ne};
    match operator {
        Ge => Some((value.max(0), false)),
        Gt => value.checked_add(1).map(|minimum| (minimum.max(0), false)),
        Ne if value < 0 => Some((0, false)),
        Ne if value == 0 => Some((1, false)),
        Ne => value.checked_add(1).map(|minimum| (minimum, false)),
        Eq if value == 0 => Some((0, true)),
        Eq => None,
        Le if value == 0 => Some((0, true)),
        Lt if value == 1 => Some((0, true)),
        Lt | Le => None,
    }
}

pub(super) fn inventory_is_worn(program: &Program, id: i32) -> bool {
    program
        .packs
        .invs
        .get(&id)
        .is_some_and(|name| name.eq_ignore_ascii_case("worn"))
}

pub(super) fn selection_truth(
    run: &Run,
    condition: &Cond,
    program: &Program,
    worn_slots: &HashMap<i32, i32>,
    observable: &super::super::ObservableGates,
) -> Option<bool> {
    let (value, operator, constant) = comparison(condition)?;
    let atom = direct_atom(run, value)?;
    use rs2vm::machine::{AtomKind, CmpOp};
    match atom.kind {
        AtomKind::Varp(id)
            if observable.signal_window(i32::from(id.0)).is_some()
                && operator == CmpOp::Eq
                && constant != 0 =>
        {
            Some(true)
        }
        AtomKind::Varp(_) | AtomKind::Stat { .. } | AtomKind::InvTotal { .. } => match operator {
            CmpOp::Ge | CmpOp::Gt | CmpOp::Ne => Some(true),
            CmpOp::Le | CmpOp::Lt | CmpOp::Eq => Some(false),
        },
        AtomKind::Members if operator == CmpOp::Eq && constant == 1 => Some(true),
        AtomKind::Members if operator == CmpOp::Eq && constant == 0 => Some(false),
        AtomKind::InvSlot { inv, slot }
            if inventory_is_worn(program, inv)
                && matches!(operator, CmpOp::Eq | CmpOp::Ne)
                && constant > 0
                && worn_slots.get(&constant) == Some(&slot) =>
        {
            Some(operator == CmpOp::Eq)
        }
        _ => None,
    }
}

pub(super) fn is_selected(
    run: &Run,
    path: &PathResult,
    program: &Program,
    worn_slots: &HashMap<i32, i32>,
    observable: &super::super::ObservableGates,
) -> bool {
    path.conds
        .iter()
        .filter(|condition| matches!(condition.class, CondClass::Requirement | CondClass::Hidden))
        .all(
            |condition| match selection_truth(run, condition, program, worn_slots, observable) {
                Some(required_truth) => condition.truth == required_truth,
                None => true,
            },
        )
}
