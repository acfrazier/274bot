//! Report summaries of machine runs, paths, sites and edges.

use rs2vm::machine::{Cond, Effect, End, Expr, PathResult, PlayerPos, Pred, Run, Value};
use rs2vm::{Coord, Site};

use super::*;

pub(super) fn empty_execution(status: &str) -> ExecutionReport {
    ExecutionReport {
        status: status.to_owned(),
        elapsed_ns: 0,
        paths: 0,
        instructions: 0,
        bytes: 0,
        transfer_audit: None,
        transfer_assertions: None,
        path_results: Vec::new(),
        candidates: Vec::new(),
    }
}

pub(super) fn entry_measurement(
    entry: &EntryReport,
    value: u64,
    bound_reached: bool,
) -> EntryMeasurement {
    EntryMeasurement {
        value,
        loc_type: entry.loc_type,
        placed_id: entry.placed_id,
        handler_script: entry.handler_script,
        handler_name: entry.handler_name.clone(),
        handler_source: entry.handler_source.clone(),
        role: entry.role.clone(),
        stand: entry.stand,
        bound_reached,
    }
}

pub(super) fn transfer_summary(audit: rs2vm::machine::TransferAudit) -> TransferSummary {
    TransferSummary {
        cancellations: audit.cancellations,
        automatic_closes: audit.automatic_closes,
        suspensions: audit.suspensions,
        loop_summaries: audit.loop_summaries,
        loop_allowance_before_exit: audit.loop_allowance_before_exit,
        unsupported_prefixes: audit.unsupported_prefixes,
    }
}

pub(super) fn transfer_assertions(run: &Run) -> TransferAssertions {
    let unsupported_prefix_count_matches = run.paths.iter().all(|path| {
        (path.transfers.unsupported_prefixes > 0) == matches!(path.end, End::Unsupported(_))
    });
    let each_input_pause_was_cancelled = run
        .paths
        .iter()
        .all(|path| (path.transfers.cancellations > 0) == matches!(path.end, End::AwaitingInput));
    let each_loop_summary_has_pre_exit_allowance = run
        .paths
        .iter()
        .all(|path| path.transfers.loop_allowance_before_exit >= path.transfers.loop_summaries);
    let automatic_closes_do_not_exceed_suspensions = run
        .paths
        .iter()
        .all(|path| path.transfers.automatic_closes <= path.transfers.suspensions);
    TransferAssertions {
        unsupported_prefix_count_matches,
        each_input_pause_was_cancelled,
        each_loop_summary_has_pre_exit_allowance,
        automatic_closes_do_not_exceed_suspensions,
        all_hold: unsupported_prefix_count_matches
            && each_input_pause_was_cancelled
            && each_loop_summary_has_pre_exit_allowance
            && automatic_closes_do_not_exceed_suspensions,
    }
}

pub(super) fn path_summary(
    index: usize,
    path: &PathResult,
    run: &Run,
    program: &Program,
) -> PathSummary {
    PathSummary {
        index,
        end: format!("{:?}", path.end),
        at: site_summary(path.at, program),
        chain: path
            .chain
            .iter()
            .copied()
            .map(|site| site_summary(site, program))
            .collect(),
        conditions: path
            .conds
            .iter()
            .map(|condition| condition_summary(condition, run, program))
            .collect(),
        effects: path
            .effects
            .iter()
            .map(|effect| EffectSummary {
                effect: format!("{:?}", effect.effect),
                site: site_summary(effect.site, program),
                ticks: [effect.ticks.min, effect.ticks.max],
            })
            .collect(),
        player: format!("{:?}", path.player),
        final_tile: match path.player {
            PlayerPos::Tile(tile) => Some(coord_summary(tile)),
            _ => None,
        },
        ticks: [path.ticks.min, path.ticks.max],
        ops: [path.ops.min, path.ops.max],
        world_reads_after_suspend: path.world_reads_after_suspend,
        modal: format!("{:?}", path.modal),
        transfer_audit: transfer_summary(path.transfers),
        ints: path.ints.iter().map(|value| format!("{value:?}")).collect(),
        strings: path
            .strings
            .iter()
            .map(|value| format!("{value:?}"))
            .collect(),
    }
}

pub(super) fn condition_summary(
    condition: &Cond,
    run: &Run,
    program: &Program,
) -> ConditionSummary {
    ConditionSummary {
        predicate: predicate_summary(&condition.pred, run, program),
        truth: condition.truth,
        class: format!("{:?}", condition.class),
        site: site_summary(condition.site, program),
        choice: condition.choice,
    }
}

pub(super) fn predicate_summary(pred: &Pred, run: &Run, program: &Program) -> String {
    match pred {
        Pred::Cmp { lhs, op, rhs } => format!(
            "{} {:?} {}",
            value_summary(*lhs, run, program, 0),
            op,
            value_summary(*rhs, run, program, 0)
        ),
        Pred::In { of, set } => format!("{} in {:?}", value_summary(*of, run, program, 0), set),
    }
}

pub(super) fn value_summary(value: Value, run: &Run, program: &Program, depth: u8) -> String {
    match value {
        Value::Known(value) => format!("Known({value})"),
        Value::Sym(id) => expression_summary(id, run, program, depth),
        Value::Opaque(site) => format!("Opaque({})", program.format_site(site)),
    }
}

pub(super) fn expression_summary(
    id: rs2vm::machine::ExprId,
    run: &Run,
    program: &Program,
    depth: u8,
) -> String {
    if depth >= 16 {
        return format!("ExprId({})", id.0);
    }
    let Some(expr) = run.arena.expr(id) else {
        return format!("ExprId({})", id.0);
    };
    match expr {
        Expr::Atom(atom) => run
            .arena
            .atom(*atom)
            .map(|atom| format!("{:?}", atom.kind))
            .unwrap_or_else(|| format!("AtomId({})", atom.0)),
        Expr::AddConst { of, c } => format!(
            "AddConst({}, {c})",
            expression_summary(*of, run, program, depth + 1)
        ),
        Expr::Bits { of, lo, hi } => format!(
            "Bits({}, {lo}..={hi})",
            expression_summary(*of, run, program, depth + 1)
        ),
        Expr::WithBits { of, lo, hi, to } => format!(
            "WithBits({}, {lo}..={hi}, {})",
            expression_summary(*of, run, program, depth + 1),
            value_summary(*to, run, program, depth + 1)
        ),
        Expr::CoordPlus { of, dx, dlevel, dz } => format!(
            "CoordPlus({}, {dx}, {dlevel}, {dz})",
            expression_summary(*of, run, program, depth + 1)
        ),
        Expr::CoordPart { of, axis } => format!(
            "CoordPart({}, {axis:?})",
            expression_summary(*of, run, program, depth + 1)
        ),
    }
}

pub(super) fn site_summary(site: Site, program: &Program) -> SiteSummary {
    SiteSummary {
        script: site.script.0,
        script_name: program
            .script(site.script)
            .map(|script| script.name.to_string()),
        pc: site.pc,
        source: program.format_site(site),
    }
}

pub(super) fn last_move_source(path: &PathResult, program: &Program) -> Option<String> {
    path.effects
        .iter()
        .rev()
        .find(|record| matches!(record.effect, Effect::Move { .. }))
        .map(|record| program.format_site(record.site))
}

pub(super) fn landing_rejection(path: &PathResult) -> String {
    let movement = path
        .effects
        .iter()
        .rev()
        .find_map(|record| match record.effect {
            Effect::Move { to, .. } => Some(to),
            _ => None,
        });
    landing_rejection_reason(movement).to_owned()
}

pub(super) fn landing_rejection_reason(movement: Option<PlayerPos>) -> &'static str {
    match movement {
        Some(PlayerPos::Unknown(_)) => {
            "unknown typed coordinate is not a usable navigation landing"
        }
        Some(PlayerPos::Near(_)) => {
            "Near landing has no supported outcome in the navigation consumer"
        }
        Some(_) => "no known landing from the last Move effect",
        None => "path has no Move effect",
    }
}

pub(super) fn edge_identity_eq(left: &TransportEdge, right: &TransportEdge) -> bool {
    left.loc_id == right.loc_id && left.at == right.at && left.to == right.to
}

pub(super) fn edge_changed_fields(left: &EdgeSummary, right: &EdgeSummary) -> Vec<String> {
    let mut fields = Vec::new();
    macro_rules! changed {
        ($field:ident) => {
            if left.$field != right.$field {
                fields.push(stringify!($field).to_owned());
            }
        };
    }
    changed!(kind);
    changed!(at);
    changed!(to);
    changed!(takeoff);
    changed!(player_delta);
    changed!(loc_id);
    changed!(option);
    changed!(ticks);
    changed!(direction);
    changed!(open_loc_id);
    changed!(skill_req);
    changed!(item_req);
    changed!(consumed_req);
    changed!(item_returns);
    changed!(quest_req);
    changed!(varp_req);
    changed!(worn_req);
    changed!(worn_all_req);
    changed!(forbidden_held);
    changed!(forbidden_worn);
    changed!(members_req);
    changed!(wildy_cap);
    changed!(quest_gates);
    fields
}

pub(super) fn edge_summary(edge: &TransportEdge) -> EdgeSummary {
    EdgeSummary {
        kind: format!("{:?}", edge.kind),
        at: tile_summary(edge.at),
        to: tile_summary(edge.to),
        takeoff: edge.takeoff.map(tile_summary),
        player_delta: edge.player_delta.map(tile_summary),
        loc_id: edge.loc_id,
        option: edge.option,
        ticks: edge.ticks,
        direction: edge.dir.map(|direction| format!("{direction:?}")),
        open_loc_id: edge.open_loc_id,
        skill_req: edge.skill_req.clone(),
        item_req: edge.item_req.clone(),
        consumed_req: edge.consumed_req.clone(),
        item_returns: edge.item_returns.clone(),
        quest_req: edge.quest_req.clone(),
        varp_req: edge.varp_req.clone(),
        worn_req: edge.worn_req.clone(),
        worn_all_req: edge.worn_all_req.clone(),
        forbidden_held: edge.forbidden_held.clone(),
        forbidden_worn: edge.forbidden_worn.clone(),
        members_req: edge.members_req,
        wildy_cap: edge.wildy_cap,
        quest_gates: edge.quest_gates.as_ref().map(|gates| format!("{gates:?}")),
    }
}

pub(super) fn placement_summary(placement: &Placement) -> TileSummary {
    TileSummary {
        x: placement.x,
        z: placement.z,
        level: placement.level,
    }
}

pub(super) fn coord_summary(coord: Coord) -> TileSummary {
    TileSummary {
        x: coord.x(),
        z: coord.z(),
        level: coord.level(),
    }
}

pub(super) fn tile_summary(tile: WorldTile) -> TileSummary {
    TileSummary {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

/// A measured entry's stand as a sort key; a stand-less entry sorts first.
fn stand_key(stand: Option<TileSummary>) -> Option<(i32, i32, i32)> {
    stand.map(|stand| (stand.x, stand.z, stand.level))
}

pub(super) fn bound_summary(mut entries: Vec<EntryMeasurement>) -> BoundSummary {
    entries.sort_by_key(|entry| {
        (
            entry.value,
            entry.loc_type,
            entry.placed_id,
            stand_key(entry.stand),
        )
    });
    let maximum = entries.last().map_or(0, |entry| entry.value);
    let percentile_index = entries
        .len()
        .saturating_mul(99)
        .div_ceil(100)
        .saturating_sub(1);
    let percentile_99 = entries.get(percentile_index).map_or(0, |entry| entry.value);
    let ten_largest = entries.iter().rev().take(10).cloned().collect();
    let recommended_limit = maximum
        .saturating_mul(4)
        .checked_next_power_of_two()
        .unwrap_or(u64::MAX);
    BoundSummary {
        maximum,
        percentile_99,
        ten_largest,
        recommended_limit,
    }
}
