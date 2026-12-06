//! The proof that a lever gate's own open runs from its inside stand.

use super::super::rs2_syntax::{parse_body, CmpOp, Expr, Stmt};
use super::*;

/// Whether every run of the gate's own Open from its inside stand removes the
/// gate and adds the same open leaf (§5.9 item 2). Each link of that path is
/// proved to run, not only found somewhere in the script:
///
/// 1. The gate's one `[oploc1]` body reaches a `switch_coord(loc_coord)`.
/// 2. Exactly one arm of it names the gate's coordinate, and that arm
///    reaches an argument-free jump to a label (`jail_doors.rs2:15-19`).
/// 3. The label's one body reaches an `if` whose first arm holds whenever a
///    reached `~check_axis(coord, loc_coord, loc_angle)` definition is true
///    ([`implied_by_inside`]).
/// 4. That arm reaches `loc_del(<life>)` and then the `loc_add` of the open
///    leaf at its offset, angle and life
///    (`quest_cog_gates_and_levers.rs2:10-17`).
///
/// A statement is reached when every statement before it falls through
/// ([`falls_through`]). Without the whole proof the outward row keeps its
/// `state_is` term.
pub(super) fn inside_open_proof(
    blocks: &HashMap<(String, String), Vec<String>>,
    gate_name: &str,
    gate_at: WorldTile,
    gate: &LeverGate,
) -> bool {
    inside_open_label(blocks, gate_name, gate_at)
        .and_then(|label| single_body(blocks, "label", &label))
        .and_then(parse_body)
        .is_some_and(|stmts| label_opens_from_inside(&stmts, gate))
}

/// The one body of a `[op,name]` block; a missing or repeated block is no
/// proof.
fn single_body<'a>(
    blocks: &'a HashMap<(String, String), Vec<String>>,
    op: &str,
    name: &str,
) -> Option<&'a str> {
    match blocks.get(&(op.to_string(), name.to_string()))?.as_slice() {
        [body] => Some(body),
        _ => None,
    }
}

/// The label of the gate's own `switch_coord` arm for its coordinate (proof
/// links 1 and 2).
fn inside_open_label(
    blocks: &HashMap<(String, String), Vec<String>>,
    gate_name: &str,
    gate_at: WorldTile,
) -> Option<String> {
    let stmts = parse_body(single_body(blocks, "oploc1", gate_name)?)?;
    let (Stmt::Switch(on, arms), _) = next_reached(&stmts)? else {
        return None;
    };
    if plain_word(on) != Some("loc_coord") {
        return None;
    }
    let mut gate_arms = arms.iter().filter(|(keys, _)| names_tile(keys, gate_at));
    let (_, arm) = gate_arms.next()?;
    if gate_arms.next().is_some() {
        return None;
    }
    match next_reached(arm)? {
        (Stmt::Jump(label, args), _) if args.is_empty() => Some(label.clone()),
        _ => None,
    }
}

/// Whether one of a switch arm's keys is the loc coordinate `tile`.
fn names_tile(keys: &[Expr], tile: WorldTile) -> bool {
    keys.iter().any(|key| key_tile(key) == Some(tile))
}

fn key_tile(key: &Expr) -> Option<WorldTile> {
    let (level, x, z) = coord_literal(plain_word(key)?)?;
    Some(WorldTile { x, z, level })
}

/// Proof links 3 and 4 over the label body.
fn label_opens_from_inside(stmts: &[Stmt], gate: &LeverGate) -> bool {
    let Some(at) = stmts.iter().position(|stmt| !falls_through(stmt)) else {
        return false;
    };
    let mut inside: Vec<&str> = Vec::new();
    for stmt in &stmts[..at] {
        if let Stmt::Def(name, value) = stmt {
            inside.retain(|var| var != name);
            if value.as_ref().is_some_and(is_inside_test) {
                inside.push(name);
            }
        }
    }
    let Stmt::If(arms, _) = &stmts[at] else {
        return false;
    };
    let Some((cond, then)) = arms.first() else {
        return false;
    };
    inert_expr(cond) && implied_by_inside(cond, &inside) && arm_removes_same_wall(then, gate)
}

/// `~check_axis(coord, loc_coord, loc_angle)`: true when the player stands
/// on the gate's own tile axis, the inside (`door_procs.rs2:77-88`).
fn is_inside_test(value: &Expr) -> bool {
    matches!(value, Expr::Call(call, args)
        if call.trim_start_matches('~') == "check_axis"
            && matches!(args.as_slice(), [player, loc, angle]
                if plain_word(player) == Some("coord")
                    && plain_word(loc) == Some("loc_coord")
                    && plain_word(angle) == Some("loc_angle")))
}

/// Whether the inside position alone makes `cond` true: an inside test
/// (`$v` or `$v = true` for a `check_axis` variable), a disjunction with such
/// a side, or a conjunction whose every conjunct is one. A conjunct of any
/// other kind (a varp, a stat, an item) can be false inside, so one inside
/// conjunct is never enough.
fn implied_by_inside(cond: &Expr, inside: &[&str]) -> bool {
    let is_inside =
        |expr: &Expr| matches!(expr, Expr::Word(word) if inside.contains(&word.as_str()));
    let is_true = |expr: &Expr| matches!(expr, Expr::Word(word) if word == "true");
    match cond {
        Expr::Word(_) => is_inside(cond),
        Expr::Cmp(CmpOp::Eq, left, right) => {
            (is_inside(left) && is_true(right)) || (is_true(left) && is_inside(right))
        }
        Expr::Or(left, right) => {
            implied_by_inside(left, inside) || implied_by_inside(right, inside)
        }
        Expr::And(left, right) => {
            implied_by_inside(left, inside) && implied_by_inside(right, inside)
        }
        _ => false,
    }
}

/// Whether the inside arm reaches the gate's removal and then the open leaf.
fn arm_removes_same_wall(stmts: &[Stmt], gate: &LeverGate) -> bool {
    let Some((del, rest)) = next_reached(stmts) else {
        return false;
    };
    if loc_del_ticks(del) != Some(gate.life) {
        return false;
    }
    let Some((Stmt::Call(add, args), _)) = next_reached(rest) else {
        return false;
    };
    let [coord, leaf, angle, shape, duration] = args.as_slice() else {
        return false;
    };
    add == "loc_add"
        && plain_word(leaf) == Some(gate.leaf.as_str())
        && plain_word(shape) == Some("loc_shape")
        && num(duration) == Some(gate.life)
        && num(angle) == Some(gate.leaf_angle)
        && wall_offset(coord) == Some(gate.leaf_delta)
}

/// A statement that cannot end, divert or redirect the path it is on: a call
/// of an inert op with data-only arguments, or a definition whose value is
/// data or the inside test. A `return`, a jump, a branch, a loop, a switch,
/// an assignment, any other call (it may change the active loc) or an
/// unparsed statement does not fall through.
pub(super) fn falls_through(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Call(name, args) => {
            LEVER_INERT_CALLS.contains(&name.as_str()) && args.iter().all(inert_expr)
        }
        Stmt::Def(_, value) => value
            .as_ref()
            .is_none_or(|value| inert_expr(value) || is_inside_test(value)),
        _ => false,
    }
}

/// The first statement of `stmts` that does not fall through, with the
/// statements after it: where every run of `stmts` goes next.
fn next_reached(stmts: &[Stmt]) -> Option<(&Stmt, &[Stmt])> {
    let at = stmts.iter().position(|stmt| !falls_through(stmt))?;
    Some((&stmts[at], &stmts[at + 1..]))
}
