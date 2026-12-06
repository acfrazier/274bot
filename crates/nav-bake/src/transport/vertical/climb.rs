//! Direct climbs and opens: scripts whose body is one fixed landing (or one
//! fixed loc change) with certified delay costs.
use super::super::rs2_syntax::{parse_body, Expr, Stmt};
use super::super::*;
use super::model::*;
use super::script::landing_expr;

/// Read the climb helper's delay: the one top-level literal `p_delay` of
/// `[proc,climb_ladder]`, which is modelled by name as an animation-only
/// climb.
pub(super) fn climb_helper_ticks(text: &str) -> Option<i32> {
    let bodies = proc_bodies(text, "climb_ladder");
    let [body] = bodies.as_slice() else {
        return None;
    };
    let mut delays = parse_body(body)?
        .into_iter()
        .filter_map(|statement| match statement {
            Stmt::Call(name, args) if name == "p_delay" => match args.as_slice() {
                [Expr::Num(delay)] => Some(Some(*delay)),
                _ => Some(None),
            },
            _ => None,
        });
    let delay = delays.next()??;
    if delays.next().is_some() {
        return None;
    }
    delay_ticks(delay)
}

/// A direct climb's one landing and source delay cost. The AST parser rejects
/// control flow and unknown side effects rather than silently losing gates.
pub(super) fn direct_climb(body: &str, climb_ticks: Option<i32>) -> Option<(Landing, i32)> {
    let mut landing = None;
    // Source scripts share the named ladder rule's arrival-delay extra; the
    // edge's operation base is applied once after all extras are collected.
    let mut extra_ticks = ARRIVAL_DELAY_TICKS;
    for statement in parse_body(body)? {
        let Stmt::Call(name, args) = statement else {
            return None;
        };
        match (name.as_str(), args.as_slice()) {
            ("p_arrivedelay", []) => {} // Included once in the shared baseline above.
            ("p_delay", [Expr::Num(delay)]) if *delay >= 0 => {
                extra_ticks = extra_ticks.checked_add(delay_ticks(*delay)?)?;
            }
            ("anim", [Expr::Word(_), Expr::Num(_)]) => {}
            ("mes", [Expr::Str(calls)]) if calls.is_empty() => {}
            ("p_telejump" | "p_teleport", [dest]) | ("~climb_ladder", [dest, Expr::Word(_)]) => {
                if landing.is_some() {
                    return None;
                }
                let Outcome::Landing(to) = landing_expr(dest) else {
                    return None;
                };
                if name == "~climb_ladder" {
                    extra_ticks = extra_ticks.checked_add(climb_ticks?)?;
                }
                landing = Some(to);
            }
            _ => return None,
        }
    }
    landing.map(|landing| (landing, extra_ticks))
}

/// A closed leaf may contribute only presentation, delays and one fixed
/// loc change. Its target must separately certify the same Climb option.
pub(super) fn direct_open(body: &str) -> Option<(String, i32)> {
    let mut open_name = None;
    let mut ticks = OP_BASE_TICKS;
    for statement in parse_body(body)? {
        let Stmt::Call(name, args) = statement else {
            return None;
        };
        match (name.as_str(), args.as_slice()) {
            ("mes", [Expr::Str(calls)]) if calls.is_empty() => {}
            ("anim", [Expr::Word(_), Expr::Num(_)])
            | ("sound_synth", [Expr::Word(_), Expr::Num(_), Expr::Num(_)]) => {}
            ("p_arrivedelay", []) => ticks = ticks.checked_add(ARRIVAL_DELAY_TICKS)?,
            ("p_delay", [Expr::Num(delay)]) if *delay >= 0 => {
                ticks = ticks.checked_add(delay_ticks(*delay)?)?;
            }
            ("loc_change", [Expr::Word(target), Expr::Num(duration)])
                if *duration > 0 && open_name.is_none() =>
            {
                open_name = Some(target.clone());
            }
            _ => return None,
        }
    }
    open_name.map(|name| (name, ticks))
}
