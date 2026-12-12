//! The bounded scenery update certified after scripted gate motion: the
//! loc_findallzone/loc_findnext search loop, the loc_change/loc_add pair
//! it performs, and the paired-teleport handler tails that justify it.
use super::*;

/// Prove the complete bounded scenery update used after scripted gate motion
/// and return the extra delay ticks it adds (`1` for a fence-gate tail ending
/// in `p_delay`, `0` for the delay-free barbarian outpost gate loop).
/// This accepts only the two observed zone-search origins and the full
/// loc-change/loc-add loop; it does not certify arbitrary loc lookups or loops.
pub(in super::super) fn scenery_tail(stmts: &[Stmt], src: &Sources) -> Option<i32> {
    let [Stmt::Call(search, origin), Stmt::While(test, loop_body), finalizers @ ..] = stmts else {
        return None;
    };
    if search != "loc_findallzone" || !zone_search_origin(origin) || !findnext_test(test) {
        return None;
    }
    if finalizers.is_empty() {
        return certified_loop_body(loop_body, src, certified_outpost_category_body).then_some(0);
    }
    (certified_loop_body(loop_body, src, certified_category_body) && scenery_finalizers(finalizers))
        .then_some(1)
}

fn zone_search_origin(origin: &[Expr]) -> bool {
    matches!(origin, [Expr::Word(coord)] if coord == "coord")
        || matches!(
            origin,
            [Expr::Call(name, args)]
                if name == "movecoord"
                    && matches!(args.as_slice(), [Expr::Word(coord), Expr::Num(1), Expr::Num(0), Expr::Num(0)] if coord == "coord")
        )
}

fn findnext_test(test: &Expr) -> bool {
    matches!(test, Expr::Cmp(CmpOp::Eq, lhs, rhs)
        if matches!(lhs.as_ref(), Expr::Word(name) if name == "loc_findnext")
            && matches!(rhs.as_ref(), Expr::Word(value) if value == "true"))
}

fn certified_loop_body(
    loop_body: &[Stmt],
    src: &Sources,
    certified_category_body: fn(&[Stmt], &Sources) -> bool,
) -> bool {
    let [Stmt::If(arms, None)] = loop_body else {
        return false;
    };
    let [(category_test, category_body)] = arms.as_slice() else {
        return false;
    };
    if !matches!(category_test, Expr::Cmp(CmpOp::Eq, lhs, rhs)
        if matches!(lhs.as_ref(), Expr::Word(name) if name == "loc_category")
            && matches!(rhs.as_ref(), Expr::Word(name) if !name.is_empty()))
    {
        return false;
    }
    certified_category_body(category_body, src)
}

fn certified_category_body(category_body: &[Stmt], src: &Sources) -> bool {
    let [Stmt::Def(central, Some(loc_coord)), Stmt::Def(angle, Some(loc_angle)), Stmt::Def(kind, Some(Expr::Word(loc_type))), Stmt::Call(change, change_args), Stmt::If(type_arms, None)] =
        category_body
    else {
        return false;
    };
    if central != "$central_coord"
        || !scenery_query(loc_coord, "loc_coord")
        || angle != "$orig_angle"
        || !scenery_query(loc_angle, "loc_angle")
        || kind != "$type"
        || loc_type != "loc_type"
        || change != "loc_change"
        || !matches!(
            change_args.as_slice(),
            [Expr::Word(name), Expr::Num(3)] if name == "inviswall" && src.ids.contains_key(name)
        )
    {
        return false;
    }
    certified_type_arms(type_arms, src)
}

/// The outpost gate's loop body: remember the leaf's tile and angle, delete
/// it, re-place the open leaves when it is the right-hand leaf, and put the
/// invisible wall back at the original tile and angle.
fn certified_outpost_category_body(category_body: &[Stmt], src: &Sources) -> bool {
    let [Stmt::Def(central, Some(loc_coord)), Stmt::Def(angle, Some(loc_angle)), Stmt::Call(delete, delete_args), Stmt::If(type_arms, None), Stmt::Call(restore, restore_args)] =
        category_body
    else {
        return false;
    };
    central == "$central_coord"
        && scenery_query(loc_coord, "loc_coord")
        && angle == "$orig_angle"
        && scenery_query(loc_angle, "loc_angle")
        && delete == "loc_del"
        && delete_args.as_slice() == [Expr::Num(3)]
        && certified_open_leaves(type_arms, src)
        && restore == "loc_add"
        && matches!(
            restore_args.as_slice(),
            [Expr::Word(coord), Expr::Word(wall), Expr::Word(restored), Expr::Word(shape), Expr::Num(3)]
                if coord == "$central_coord"
                    && wall == "inviswall"
                    && src.ids.contains_key(wall)
                    && restored == "$orig_angle"
                    && shape == "loc_shape"
        )
}

fn certified_open_leaves(type_arms: &[(Expr, Vec<Stmt>)], src: &Sources) -> bool {
    let [(type_test, additions)] = type_arms else {
        return false;
    };
    if !matches!(type_test, Expr::Cmp(CmpOp::Eq, lhs, rhs)
        if matches!(lhs.as_ref(), Expr::Word(name) if name == "loc_type")
            && matches!(rhs.as_ref(), Expr::Word(name) if src.ids.contains_key(name)))
    {
        return false;
    }
    let [Stmt::Call(lower_add, lower_args), Stmt::Call(upper_add, upper_args)] =
        additions.as_slice()
    else {
        return false;
    };
    lower_add == "loc_add"
        && upper_add == "loc_add"
        && open_leaf_add(lower_args, 0, src)
        && open_leaf_add(upper_args, 1, src)
}

/// `loc_add(movecoord($central_coord, 1, 0, <dz>), <leaf>, <angle>, loc_shape, 3)`.
fn open_leaf_add(args: &[Expr], dz: i32, src: &Sources) -> bool {
    matches!(
        args,
        [Expr::Call(name, coord_args), Expr::Word(leaf), Expr::Num(angle), Expr::Word(shape), Expr::Num(3)]
            if name == "movecoord"
                && matches!(coord_args.as_slice(), [Expr::Word(base), Expr::Num(1), Expr::Num(0), Expr::Num(z)] if base == "$central_coord" && *z == dz)
                && src.ids.contains_key(leaf)
                && (0..=3).contains(angle)
                && shape == "loc_shape"
    )
}

fn certified_type_arms(type_arms: &[(Expr, Vec<Stmt>)], src: &Sources) -> bool {
    let [(type_test, additions)] = type_arms else {
        return false;
    };
    if !matches!(type_test, Expr::Cmp(CmpOp::Eq, lhs, rhs)
        if matches!(lhs.as_ref(), Expr::Word(name) if name == "$type")
            && matches!(rhs.as_ref(), Expr::Word(name) if src.ids.contains_key(name)))
    {
        return false;
    }
    let [Stmt::Call(left_add, left_args), Stmt::Call(right_add, right_args)] = additions.as_slice()
    else {
        return false;
    };
    left_add == "loc_add"
        && right_add == "loc_add"
        && scenery_loc_add(left_args, "$central_coord", -1, src)
        && scenery_loc_add(right_args, "$central_coord", -2, src)
}

fn scenery_finalizers(finalizers: &[Stmt]) -> bool {
    match finalizers {
        [Stmt::Call(delay, args)] => delay == "p_delay" && args.as_slice() == [Expr::Num(0)],
        [Stmt::Call(sound, sound_args), Stmt::Call(delay, delay_args)] => {
            sound == "sound_synth"
                && matches!(
                    sound_args.as_slice(),
                    [Expr::Word(_), Expr::Num(1), Expr::Num(0)]
                )
                && delay == "p_delay"
                && delay_args.as_slice() == [Expr::Num(0)]
        }
        _ => false,
    }
}

fn scenery_query(expr: &Expr, query: &str) -> bool {
    matches!(expr, Expr::Word(name) if name == query)
        || matches!(expr, Expr::Call(name, args) if name == query && args.is_empty())
}

fn scenery_loc_add(args: &[Expr], origin: &str, dx: i32, src: &Sources) -> bool {
    matches!(
        args,
        [Expr::Call(name, coord_args), Expr::Word(loc), Expr::Num(3), Expr::Word(shape), Expr::Num(3)]
            if name == "movecoord"
                && matches!(coord_args.as_slice(), [Expr::Word(base), Expr::Num(offset), Expr::Num(0), Expr::Num(0)] if base == origin && *offset == dx)
                && src.ids.contains_key(loc)
                && shape == "loc_shape"
    )
}

fn contains_scenery_tail(body: &[Stmt], src: &Sources) -> bool {
    (0..body.len()).any(|start| scenery_tail(&body[start..], src).is_some())
}

fn contains_teleport(body: &[Stmt]) -> bool {
    let mut calls = Vec::new();
    body.iter().for_each(|stmt| stmt.calls(&mut calls));
    calls.iter().any(|call| call == "p_teleport")
}

fn has_paired_teleport(stmt: &Stmt) -> bool {
    let Stmt::If(arms, Some(otherwise)) = stmt else {
        return false;
    };
    let [(_, entering)] = arms.as_slice() else {
        return false;
    };
    contains_teleport(entering) && contains_teleport(otherwise)
}

fn calls_scenery_tail(body: &[Stmt], src: &Sources) -> bool {
    let mut calls = Vec::new();
    body.iter().for_each(|stmt| stmt.calls(&mut calls));
    calls
        .iter()
        .filter_map(|call| call.strip_prefix('@'))
        .any(|name| {
            if let Lookup::Found(block) = Sources::one(&src.labels, name) {
                contains_scenery_tail(&block.body, src)
            } else {
                false
            }
        })
}

fn has_paired_gate_tail(block: &Block, src: &Sources) -> bool {
    block.body.iter().enumerate().any(|(index, stmt)| {
        if !has_paired_teleport(stmt) {
            return false;
        }
        let suffix = &block.body[index + 1..];
        contains_scenery_tail(suffix, src) || calls_scenery_tail(suffix, src)
    })
}

pub(super) fn has_certified_paired_gate(handler: &Block, src: &Sources) -> bool {
    let calls = reachable_calls(handler, src);
    let mut blocks = vec![handler];
    for call in &calls {
        let Some(name) = call.strip_prefix('@') else {
            continue;
        };
        if let Lookup::Found(block) = Sources::one(&src.labels, name) {
            blocks.push(block);
        }
    }
    blocks.iter().any(|block| has_paired_gate_tail(block, src))
}
