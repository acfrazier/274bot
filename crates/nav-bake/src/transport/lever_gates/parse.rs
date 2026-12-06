//! Recognises one lever block: the lever's wall swap and the open leaf it adds.
use std::slice::Iter;

use super::super::rs2_syntax::{parse_body, CmpOp, Expr, Stmt};
use super::*;

/// Expressions on an inert call are data only: no procedure call, string
/// interpolation callback, or unparsed expression may run as part of the
/// block. `movecoord` is a pure coordinate helper.
pub(super) fn inert_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Word(word) => !word.starts_with('~') && !word.starts_with('@'),
        Expr::Num(_) => true,
        Expr::Str(calls) => calls.is_empty(),
        Expr::Call(name, args) => {
            name == "movecoord" && args.len() == 4 && args.iter().all(inert_expr)
        }
        Expr::Cmp(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Arithmetic(_, left, right) => inert_expr(left) && inert_expr(right),
        Expr::Other(_) => false,
    }
}

pub(super) fn plain_word(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Word(word)
            if !word.starts_with('~')
                && !word.starts_with('@')
                && !word.starts_with('$')
                && !word.starts_with('%')
                && !word.starts_with('^') =>
        {
            Some(word)
        }
        _ => None,
    }
}

pub(super) fn num(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::Num(value) => Some(*value),
        _ => None,
    }
}

/// The ticks of a `loc_del(<ticks>)` statement.
pub(super) fn loc_del_ticks(stmt: &Stmt) -> Option<i32> {
    match stmt {
        Stmt::Call(name, args) if name == "loc_del" => match args.as_slice() {
            [ticks] => num(ticks),
            _ => None,
        },
        _ => None,
    }
}

/// `loc_add(loc_coord, <loc>, loc_angle, loc_shape, <ticks>)`.
pub(super) fn swap_add(stmt: &Stmt, ticks: i32) -> bool {
    let Stmt::Call(name, args) = stmt else {
        return false;
    };
    let [at, new, angle, shape, add_ticks] = args.as_slice() else {
        return false;
    };
    name == "loc_add"
        && plain_word(at) == Some("loc_coord")
        && plain_word(new).is_some()
        && plain_word(angle) == Some("loc_angle")
        && plain_word(shape) == Some("loc_shape")
        && num(add_ticks) == Some(ticks)
}

/// The wall coordinate and loc named by `loc_find(<coord>, <loc>) = true`.
pub(super) fn found_wall(cond: &Expr) -> Option<(WorldTile, &str)> {
    let Expr::Cmp(CmpOp::Eq, lhs, rhs) = cond else {
        return None;
    };
    if plain_word(rhs) != Some("true") {
        return None;
    }
    let Expr::Call(name, args) = lhs.as_ref() else {
        return None;
    };
    if name != "loc_find" {
        return None;
    }
    let [coord, wall] = args.as_slice() else {
        return None;
    };
    let (level, x, z) = coord_literal(plain_word(coord)?)?;
    Some((WorldTile { x, z, level }, plain_word(wall)?))
}

/// `movecoord(loc_coord, <dx>, 0, <dz>)`: the offset from the found wall.
pub(super) fn wall_offset(coord: &Expr) -> Option<(i32, i32)> {
    let Expr::Call(name, args) = coord else {
        return None;
    };
    if name != "movecoord" {
        return None;
    }
    let [origin, dx, dy, dz] = args.as_slice() else {
        return None;
    };
    (plain_word(origin) == Some("loc_coord") && num(dy) == Some(0)).then_some((num(dx)?, num(dz)?))
}

pub(super) const LEVER_INERT_CALLS: [&str; 5] =
    ["p_delay", "facesquare", "anim", "sound_synth", "mes"];

/// The lever block of `body` as one recognised gate, or `None`.
pub(super) fn lever_gate(lever: &str, body: &str) -> Option<LeverGate> {
    let stmts = parse_body(body)?;
    let mut scan = GateScan {
        lever,
        swapped: false,
        found: None,
        action_ticks: OP_BASE_TICKS,
    };
    let mut iter = stmts.iter();
    while let Some(stmt) = iter.next() {
        scan.statement(stmt, &mut iter)?;
    }
    // The action ticks include every delay parsed before the wall effect.
    // A zero-length delay is one tick, matching `delay_ticks`.
    scan.found
}

/// The scan state of one lever block.
struct GateScan<'a> {
    lever: &'a str,
    swapped: bool,
    found: Option<LeverGate>,
    action_ticks: i32,
}

impl GateScan<'_> {
    fn statement(&mut self, stmt: &Stmt, iter: &mut Iter<'_, Stmt>) -> Option<()> {
        match stmt {
            Stmt::Call(name, args) if LEVER_INERT_CALLS.contains(&name.as_str()) => {
                self.inert_call(name, args)
            }
            Stmt::Call(..)
                if loc_del_ticks(stmt).is_some() && self.found.is_none() && !self.swapped =>
            {
                self.swap(stmt, iter)
            }
            Stmt::If(arms, None) if self.found.is_none() => {
                let [(cond, then)] = arms.as_slice() else {
                    return None;
                };
                self.wall_effect(cond, then)
            }
            _ => None,
        }
    }

    /// A data-only call; a `p_delay` adds its ticks to the action.
    fn inert_call(&mut self, name: &str, args: &[Expr]) -> Option<()> {
        if !args.iter().all(inert_expr) {
            return None;
        }
        if name == "p_delay" {
            let [delay] = args else {
                return None;
            };
            self.action_ticks = self.action_ticks.checked_add(delay_ticks(num(delay)?)?)?;
        }
        Some(())
    }

    /// The `loc_del` of the old wall, followed by the swap-in `loc_add`.
    fn swap(&mut self, stmt: &Stmt, iter: &mut Iter<'_, Stmt>) -> Option<()> {
        let ticks = loc_del_ticks(stmt)?;
        let add = iter.next()?;
        if !swap_add(add, ticks) {
            return None;
        }
        self.swapped = true;
        Some(())
    }

    /// The `if (loc_find(...) = true) { loc_del; loc_add }` wall effect.
    fn wall_effect(&mut self, cond: &Expr, then: &[Stmt]) -> Option<()> {
        let (at, wall) = found_wall(cond)?;
        let [del, add] = then else {
            return None;
        };
        let life = loc_del_ticks(del)?;
        let Stmt::Call(add_name, args) = add else {
            return None;
        };
        let [coord, leaf, angle, shape, add_ticks] = args.as_slice() else {
            return None;
        };
        if add_name != "loc_add"
            || plain_word(shape) != Some("loc_shape")
            || num(add_ticks) != Some(life)
        {
            return None;
        }
        let leaf_angle = num(angle)?;
        door_dir(leaf_angle)?;
        self.found = Some(LeverGate {
            lever: self.lever.to_string(),
            wall: wall.to_string(),
            at,
            leaf: plain_word(leaf)?.to_string(),
            leaf_delta: wall_offset(coord)?,
            leaf_angle,
            life,
            action_ticks: self.action_ticks,
        });
        Some(())
    }
}
