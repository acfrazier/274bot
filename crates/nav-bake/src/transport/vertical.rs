use super::rs2_syntax::{lex, parse_body, parse_expr, Expr, Stmt};
use super::*;

#[path = "vertical_377.rs"]
mod revision_377;
pub(super) use revision_377::supplemental_edges_377;

// ---------------------------------------------------------------------------
// Ladders and stairs (m8aq `resolvePlacements` port).
// ---------------------------------------------------------------------------

/// Per-placement outcome resolution, m8aq-style: a landing, or a skip reason.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Landing(Landing),
    Skipped(&'static str),
}

/// How the script moves the player (m8aq `Landing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Landing {
    Abs {
        level: i32,
        x: i32,
        z: i32,
    },
    LocDelta {
        dx: i32,
        d_level: i32,
        dz: i32,
    },
    FromLevel {
        d: i32,
    },
    FromZ {
        d: i32,
    },
    PlayerDelta {
        dx: i32,
        d_level: i32,
        dz: i32,
    },
    /// A `map_findsquare` ring around a literal centre.
    Scatter {
        level: i32,
        x: i32,
        z: i32,
        min_radius: i32,
        max_radius: i32,
    },
}

impl Landing {
    fn player_delta(&self) -> Option<WorldTile> {
        match *self {
            Self::PlayerDelta { dx, d_level, dz } => Some(WorldTile {
                x: dx,
                z: dz,
                level: d_level,
            }),
            Self::FromLevel { d } => Some(WorldTile {
                x: 0,
                z: 0,
                level: d,
            }),
            Self::FromZ { d } => Some(WorldTile {
                x: 0,
                z: d,
                level: 0,
            }),
            Self::Abs { .. } | Self::LocDelta { .. } | Self::Scatter { .. } => None,
        }
    }
}

/// A parsed `[oplocN,name]` script block: destinations keyed by the loc's
/// packed coord, the loc's angle, or a fallback (m8aq `ScriptRule`).
#[derive(Debug, Default)]
pub(super) struct ScriptRule {
    pub(super) by_loc_coord: HashMap<i32, Outcome>,
    by_angle: HashMap<i32, Outcome>,
    pub(super) fallback: Option<Outcome>,
    open_loc_id: Option<i32>,
}

pub(super) enum Guard {
    Coord(i32),
    Angle(i32),
    Default,
    Unknown,
}

pub(super) enum SwitchOn {
    Coord,
    Angle,
    Unknown,
}

/// Port of m8aq `parseScript`: walk a `ladders.rs2`/`stairs.rs2` text and
/// fill `out` with one rule per `[oplocN,name]` block, recording landing/
/// skip outcomes under the coord/angle/fallback guard in scope.
pub(super) fn parse_script(
    text: &str,
    kind: TransportKind,
    out: &mut HashMap<(String, i32), (TransportKind, ScriptRule)>,
) {
    let mut rule_key: Option<(String, i32)> = None;
    let mut aliases: HashSet<String> = HashSet::new();
    let mut guard: Option<Guard> = None;
    let mut guard_brace: i32 = -1;
    let mut switch_on: Option<SwitchOn> = None;
    let mut switch_brace: i32 = -1;
    let mut depth: i32 = 0;
    let mut last_if_was_coord = false;

    for raw in text.lines() {
        let line = match raw.find("//") {
            Some(i) => raw[..i].trim(),
            None => raw.trim(),
        };
        if line.is_empty() {
            continue;
        }

        if let Some((a, b)) = script_header(line) {
            rule_key = oploc_option(a).map(|option| (b.to_string(), option));
            if let Some(key) = &rule_key {
                out.insert(key.clone(), (kind, ScriptRule::default()));
            }
            aliases.clear();
            guard = None;
            guard_brace = -1;
            switch_on = None;
            switch_brace = -1;
            depth = 0;
            continue;
        }
        let Some(key) = rule_key.as_ref() else {
            continue;
        };

        if let Some(alias) = def_coord_alias(line) {
            aliases.insert(alias);
            continue;
        }

        let before = depth;
        let mut body: Option<&str> = Some(line);

        let sw = switch_kind(line);
        let case = case_parts(line);
        let else_if = line.starts_with("} else if (");
        let else_line = !else_if && line.starts_with("} else {");
        let if_line = if_coord_target(line);

        if let Some((kind, target)) = sw {
            switch_on = Some(match (kind, target.as_str()) {
                (SwitchKind::Int, "loc_angle") => SwitchOn::Angle,
                (SwitchKind::Coord, t) if t == "loc_coord" || aliases.contains(t) => {
                    SwitchOn::Coord
                }
                _ => SwitchOn::Unknown,
            });
            switch_brace = before;
            guard = None;
            guard_brace = -1;
            body = None;
        } else if let Some((key, rest)) = case {
            guard = Some(if key == "default" {
                Guard::Default
            } else {
                match switch_on {
                    Some(SwitchOn::Coord) => coord_literal(key)
                        .map(|(level, x, z)| Guard::Coord(pack_coord(level, x, z)))
                        .unwrap_or(Guard::Unknown),
                    Some(SwitchOn::Angle) => key
                        .parse::<i32>()
                        .map(Guard::Angle)
                        .unwrap_or(Guard::Unknown),
                    _ => Guard::Unknown,
                }
            });
            guard_brace = -1;
            body = Some(rest);
        } else if else_if {
            guard = Some(Guard::Unknown);
            body = None;
        } else if else_line {
            guard = Some(if last_if_was_coord {
                Guard::Default
            } else {
                Guard::Unknown
            });
            body = None;
        } else if line.starts_with("if") && line.contains('(') {
            last_if_was_coord = if_line
                .as_ref()
                .is_some_and(|(t, _)| t == "loc_coord" || aliases.contains(t));
            guard = Some(if last_if_was_coord {
                if_line
                    .as_ref()
                    .and_then(|(_, lit)| coord_literal(lit))
                    .map(|(level, x, z)| Guard::Coord(pack_coord(level, x, z)))
                    .unwrap_or(Guard::Unknown)
            } else {
                Guard::Unknown
            });
            guard_brace = before;
            body = None;
        }

        if let Some(b) = body {
            if !b.is_empty() {
                if let Some(outcome) = parse_statement(b) {
                    record(out, key, &guard, outcome);
                }
            }
        }

        depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;

        if switch_on.is_some() && depth <= switch_brace {
            switch_on = None;
            guard = None;
            guard_brace = -1;
        } else if guard.is_some() && guard_brace >= 0 && depth <= guard_brace {
            guard = None;
            guard_brace = -1;
        }
    }
}

/// First-wins record under the current guard (m8aq `record`).
pub(super) fn record(
    out: &mut HashMap<(String, i32), (TransportKind, ScriptRule)>,
    key: &(String, i32),
    guard: &Option<Guard>,
    outcome: Outcome,
) {
    let Some((_, rule)) = out.get_mut(key) else {
        return;
    };
    match guard {
        Some(Guard::Coord(packed)) => {
            rule.by_loc_coord.entry(*packed).or_insert(outcome);
        }
        Some(Guard::Angle(n)) => {
            rule.by_angle.entry(*n).or_insert(outcome);
        }
        // m8aq `record`: a `default` guard or a null guard (an unguarded
        // statement) both land in the fallback (`guard?.kind !== 'unknown'`);
        // only an `unknown` guard drops the outcome.
        Some(Guard::Default) | None => {
            if rule.fallback.is_none() {
                rule.fallback = Some(outcome);
            }
        }
        Some(Guard::Unknown) => {}
    }
}

/// A statement line's transport outcome (m8aq `parseStatement`).
pub(super) fn parse_statement(line: &str) -> Option<Outcome> {
    for fn_name in ["p_telejump", "p_teleport", "~climb_ladder"] {
        if let Some(args) = call_args(line, fn_name) {
            if !args.is_empty() {
                return Some(parse_landing(&args[0]));
            }
        }
    }
    if line.contains("p_choice2_header") {
        return Some(Outcome::Skipped(SKIP_DIALOG));
    }
    if let Some(name) = label_name(line) {
        return match name {
            "stair_options" | "ladder_options" => Some(Outcome::Skipped(SKIP_DIALOG)),
            "unhandled_stairs" | "unhandled_ladder" => None,
            _ => Some(Outcome::Skipped(SKIP_HANDOFF)),
        };
    }
    None
}

/// A landing expression: a coordinate literal or a `movecoord` call (m8aq
/// `parseLanding`).
pub(super) fn parse_landing(expr: &str) -> Outcome {
    let Some(expr) = lex(expr).and_then(|tokens| parse_expr(&tokens)) else {
        return Outcome::Skipped(SKIP_UNPARSED);
    };
    landing_expr(&expr)
}

fn landing_expr(expr: &Expr) -> Outcome {
    if let Expr::Word(coord) = expr {
        if let Some((level, x, z)) = coord_literal(coord) {
            return Outcome::Landing(Landing::Abs { level, x, z });
        }
    }
    let Expr::Call(name, args) = expr else {
        return Outcome::Skipped(SKIP_UNPARSED);
    };

    if name == "map_findsquare" {
        return scatter_landing(args);
    }
    if name != "movecoord" {
        return Outcome::Skipped(SKIP_UNPARSED);
    }
    let [base, dx, d_level, dz] = args.as_slice() else {
        return Outcome::Skipped(SKIP_UNPARSED);
    };
    let (Expr::Num(dx), Expr::Num(d_level), Expr::Num(dz)) = (dx, d_level, dz) else {
        return Outcome::Skipped(SKIP_RANDOM);
    };
    let (dx, d_level, dz) = (*dx, *d_level, *dz);
    let base = match base {
        Expr::Word(name) => name.as_str(),
        Expr::Call(name, args) if args.is_empty() => name.as_str(),
        _ => return Outcome::Skipped(SKIP_UNPARSED),
    };
    if base == "loc_coord" {
        return Outcome::Landing(Landing::LocDelta { dx, d_level, dz });
    }
    if base == "coord" {
        if dx == 0 && dz == 0 {
            return Outcome::Landing(Landing::FromLevel { d: d_level });
        }
        if dx == 0 && d_level == 0 && dz.abs() == CELLAR_SHIFT {
            return Outcome::Landing(Landing::FromZ { d: dz });
        }
        return Outcome::Landing(Landing::PlayerDelta { dx, d_level, dz });
    }
    if let Some((level, x, z)) = coord_literal(base) {
        return Outcome::Landing(Landing::Abs {
            level: level + d_level,
            x: x + dx,
            z: z + dz,
        });
    }
    Outcome::Skipped(SKIP_UNPARSED)
}

/// Parse `map_findsquare(<coord>, min, max, ^map_findsquare_<type>)`.
fn scatter_landing(args: &[Expr]) -> Outcome {
    let [Expr::Word(coord), Expr::Num(min_radius), Expr::Num(max_radius), Expr::Word(kind)] = args
    else {
        return Outcome::Skipped(SKIP_UNPARSED);
    };
    let Some((level, x, z)) = coord_literal(coord) else {
        return Outcome::Skipped(SKIP_UNPARSED);
    };
    if !matches!(
        kind.as_str(),
        "^map_findsquare_lineofwalk" | "^map_findsquare_lineofsight" | "^map_findsquare_none"
    ) {
        return Outcome::Skipped(SKIP_UNPARSED);
    }
    if *min_radius < 0
        || max_radius < min_radius
        || *max_radius > nav_planner::transport::SCATTER_MAX_RADIUS
    {
        return Outcome::Skipped(SKIP_RANDOM);
    }
    Outcome::Landing(Landing::Scatter {
        level,
        x,
        z,
        min_radius: *min_radius,
        max_radius: *max_radius,
    })
}

/// Ladder/stairs edges (m8aq `resolvePlacements` — one edge per placement,
/// `at` the loc tile, `to` the resolved landing).
pub(super) fn ladder_stair_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let scripts = content_root
        .join("scripts")
        .join("ladders+stairs")
        .join("scripts");
    let mut rules: HashMap<(String, i32), (TransportKind, ScriptRule)> = HashMap::new();
    for (file, kind) in [
        ("ladders.rs2", TransportKind::Ladder),
        ("stairs.rs2", TransportKind::Stairs),
    ] {
        if let Ok(text) = fs::read_to_string(scripts.join(file)) {
            parse_script(&text, kind, &mut rules);
        }
    }
    let world = ClimbWorld {
        ids,
        positions,
        loc_defs,
        collision,
    };
    resolve_ladder_stair_rules(&rules, &HashMap::new(), world, graph, skipped);
}

/// Complete the same vertical extractor with direct area/quest climbs after
/// specialized producers. Their already-derived edges and prices stay intact.
pub(super) fn scripted_climb_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let climb_ticks =
        fs::read_to_string(content_root.join("scripts/ladders+stairs/scripts/ladders.rs2"))
            .ok()
            .and_then(|text| climb_helper_ticks(&text));
    let mut handlers = HashMap::new();
    // A duplicate declaration, including another alias of the same loc id,
    // cannot certify either half of an unconditional opening/climb pair.
    visit_rs2(&content_root.join("scripts"), &mut |text| {
        for (op, name, body) in script_blocks(text) {
            let Some(option) = oploc_option(&op) else {
                continue;
            };
            let Some(&id) = ids.get(&name) else {
                continue;
            };
            if !loc_defs
                .op_at(id, option)
                .is_some_and(|op| op == "Open" || op.starts_with("Climb"))
            {
                continue;
            }
            handlers
                .entry((id, option))
                .and_modify(|handler| *handler = None)
                .or_insert(Some((name, body)));
        }
    });
    let covered: HashSet<_> = graph
        .edges
        .iter()
        .map(|edge| (edge.loc_id, edge.option))
        .collect();
    let mut rules = HashMap::new();
    let mut scripted_extras = HashMap::new();
    for (&(id, option), handler) in &handlers {
        let Some((name, body)) = handler else {
            continue;
        };
        if !loc_defs
            .op_at(id, option)
            .is_some_and(|op| op.starts_with("Climb"))
        {
            continue;
        }
        let Some((landing, extra_ticks)) = direct_climb(body, climb_ticks) else {
            continue;
        };
        let kind = if name.contains("stair") {
            TransportKind::Stairs
        } else {
            TransportKind::Ladder
        };
        let key = (name.clone(), option);
        rules.insert(
            key.clone(),
            (
                kind,
                ScriptRule {
                    fallback: Some(Outcome::Landing(landing)),
                    ..ScriptRule::default()
                },
            ),
        );
        scripted_extras.insert(key, extra_ticks);
    }
    for (&(id, option), handler) in &handlers {
        let Some((name, body)) = handler else {
            continue;
        };
        if loc_defs.op_at(id, option) != Some("Open") {
            continue;
        }
        let Some((open_name, opening_ticks)) = direct_open(body) else {
            continue;
        };
        let Some(&open_id) = ids.get(&open_name) else {
            continue;
        };
        let Some(Some((open_handler, _))) = handlers.get(&(open_id, option)) else {
            continue;
        };
        let open_key = (open_handler.clone(), option);
        let Some((kind, open_rule)) = rules.get(&open_key) else {
            continue;
        };
        let Some(Outcome::Landing(landing)) = open_rule.fallback.as_ref() else {
            continue;
        };
        let Some(extra_ticks) = scripted_extras[&open_key].checked_add(opening_ticks) else {
            continue;
        };
        let (kind, landing) = (*kind, *landing);
        let key = (name.clone(), option);
        rules.insert(
            key.clone(),
            (
                kind,
                ScriptRule {
                    fallback: Some(Outcome::Landing(landing)),
                    open_loc_id: Some(open_id),
                    ..ScriptRule::default()
                },
            ),
        );
        scripted_extras.insert(key, extra_ticks);
    }
    // Specialized coordinate/angle producers retain their existing edges and prices.
    rules.retain(|(name, option), _| !covered.contains(&(ids[name], *option)));
    let world = ClimbWorld {
        ids,
        positions,
        loc_defs,
        collision,
    };
    resolve_ladder_stair_rules(&rules, &scripted_extras, world, graph, skipped);
}

/// Shared read-only context for resolving script rules against concrete locs.
#[derive(Clone, Copy)]
pub(super) struct ClimbWorld<'a> {
    pub(super) ids: &'a HashMap<String, i32>,
    pub(super) positions: &'a HashMap<i32, Vec<Placement>>,
    pub(super) loc_defs: &'a LocDefs,
    pub(super) collision: &'a WorldCollision,
}
fn resolve_ladder_stair_rules(
    rules: &HashMap<(String, i32), (TransportKind, ScriptRule)>,
    scripted_extras: &HashMap<(String, i32), i32>,
    world: ClimbWorld<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let ClimbWorld {
        ids,
        positions,
        loc_defs,
        collision,
    } = world;
    let mut keys: Vec<_> = rules.keys().cloned().collect();
    keys.sort();
    for (loc_name, option) in keys {
        let Some(&id) = ids.get(&loc_name) else {
            continue;
        };
        let Some(_def) = loc_defs.loc(id) else {
            continue;
        };
        let extra = scripted_extras
            .get(&(loc_name.clone(), option))
            .copied()
            .or_else(|| extra_ticks(&loc_name));
        let Some(ticks) = extra.and_then(edge_ticks) else {
            bump(
                skipped,
                SKIP_UNPRICED,
                positions.get(&id).map_or(0, Vec::len),
            );
            continue;
        };
        let (kind, rule) = &rules[&(loc_name, option)];
        let Some(placements) = positions.get(&id) else {
            continue;
        };
        for loc in placements {
            let at = pack_coord(loc.level, loc.x, loc.z);
            let outcome = rule
                .by_loc_coord
                .get(&at)
                .or_else(|| rule.by_angle.get(&loc.angle))
                .or(rule.fallback.as_ref());
            let Some(outcome) = outcome else {
                bump(skipped, SKIP_NO_RULE, 1);
                continue;
            };
            match outcome {
                Outcome::Skipped(reason) => bump(skipped, reason, 1),
                Outcome::Landing(landing) => {
                    let at = WorldTile {
                        x: loc.x,
                        z: loc.z,
                        level: loc.level,
                    };
                    let Some(to) = landing_tile(landing, loc, &at, collision) else {
                        bump(skipped, SKIP_SCATTER_NO_TILE, 1);
                        continue;
                    };
                    if !in_world_box(&to) {
                        bump(skipped, SKIP_DEST_OUTSIDE, 1);
                        continue;
                    }
                    graph.edges.push(TransportEdge {
                        extra: None,
                        takeoff: None,
                        worn_all_req: Vec::new(),
                        forbidden_held: Vec::new(),
                        forbidden_worn: Vec::new(),
                        kind: *kind,
                        player_delta: landing.player_delta(),
                        at,
                        to,
                        loc_id: id,
                        option,
                        ticks,
                        dir: None,
                        open_loc_id: rule.open_loc_id,
                        skill_req: vec![],
                        item_req: vec![],
                        consumed_req: vec![],
                        item_returns: vec![],
                        quest_req: vec![],
                        varp_req: vec![],
                        worn_req: vec![],
                        members_req: false,
                        wildy_cap: None,
                        quest_gates: None,
                    });
                }
            }
        }
    }
}

/// Read the climb helper's delay: the one top-level literal `p_delay` of
/// `[proc,climb_ladder]`, which is modelled by name as an animation-only
/// climb.
fn climb_helper_ticks(text: &str) -> Option<i32> {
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
fn direct_climb(body: &str, climb_ticks: Option<i32>) -> Option<(Landing, i32)> {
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
fn direct_open(body: &str) -> Option<(String, i32)> {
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

/// Closed trapdoor placements (`trapdoors.rs2`) plus already-open leaves.
/// `oploc1,trapdoor` only `loc_change`s to the open loc; `oploc1,trapdoor_open`
/// `p_telejump`s `coord() ± 6400`. One edge per closed map placement, dest
/// baked from the loc tile (live landing is the player's tile).
pub(super) fn trapdoor_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let path = content_root
        .join("scripts")
        .join("general_use")
        .join("scripts")
        .join("trapdoors.rs2");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let mut rules: HashMap<(String, i32), (TransportKind, ScriptRule)> = HashMap::new();
    parse_script(&text, TransportKind::Ladder, &mut rules);
    for (closed_name, open_name) in [
        ("trapdoor", "trapdoor_open"),
        ("trapdoor_level1", "trapdoor_open_level1"),
    ] {
        let Some(&closed_id) = ids.get(closed_name) else {
            continue;
        };
        let open_id = ids.get(open_name).copied();
        let Some((_, open_rule)) = rules.get(&(open_name.to_string(), 1)) else {
            continue;
        };
        let Some(Outcome::Landing(landing)) = open_rule.fallback.as_ref() else {
            continue;
        };
        let Some(extra) = extra_ticks(closed_name).or_else(|| extra_ticks(open_name)) else {
            bump(
                skipped,
                SKIP_UNPRICED,
                positions.get(&closed_id).map_or(0, Vec::len),
            );
            continue;
        };
        let ticks = 1 + extra;
        let mut seen = HashSet::new();
        if let Some(placements) = positions.get(&closed_id) {
            for loc in placements {
                let at = WorldTile {
                    x: loc.x,
                    z: loc.z,
                    level: loc.level,
                };
                let Some(to) = landing_tile(landing, loc, &at, collision) else {
                    bump(skipped, SKIP_SCATTER_NO_TILE, 1);
                    continue;
                };
                if !in_world_box(&to) {
                    bump(skipped, SKIP_DEST_OUTSIDE, 1);
                    continue;
                }
                seen.insert(at);
                graph.edges.push(TransportEdge {
                    extra: None,
                    takeoff: None,
                    worn_all_req: Vec::new(),
                    forbidden_held: Vec::new(),
                    forbidden_worn: Vec::new(),
                    kind: TransportKind::Ladder,
                    player_delta: landing.player_delta(),
                    at,
                    to,
                    loc_id: closed_id,
                    option: 1,
                    ticks,
                    dir: None,
                    open_loc_id: open_id,
                    skill_req: vec![],
                    item_req: vec![],
                    consumed_req: vec![],
                    item_returns: vec![],
                    quest_req: vec![],
                    varp_req: vec![],
                    worn_req: vec![],
                    members_req: false,
                    wildy_cap: None,
                    quest_gates: None,
                });
            }
        }
        let Some(open_id) = open_id else {
            continue;
        };
        let Some(placements) = positions.get(&open_id) else {
            continue;
        };
        for loc in placements {
            let at = WorldTile {
                x: loc.x,
                z: loc.z,
                level: loc.level,
            };
            if !seen.insert(at) {
                continue;
            }
            let Some(to) = landing_tile(landing, loc, &at, collision) else {
                bump(skipped, SKIP_SCATTER_NO_TILE, 1);
                continue;
            };
            if !in_world_box(&to) {
                bump(skipped, SKIP_DEST_OUTSIDE, 1);
                continue;
            }
            graph.edges.push(TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held: Vec::new(),
                forbidden_worn: Vec::new(),
                kind: TransportKind::Ladder,
                player_delta: landing.player_delta(),
                at,
                to,
                loc_id: open_id,
                option: 1,
                ticks,
                dir: None,
                open_loc_id: None,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: vec![],
                item_returns: vec![],
                quest_req: vec![],
                varp_req: vec![],
                worn_req: vec![],
                members_req: false,
                wildy_cap: None,
                quest_gates: None,
            });
        }
    }
}

/// The landing tile per placement. `None` only when a scattered search has
/// no walkable tile in its requested ring.
pub(super) fn landing_tile(
    landing: &Landing,
    loc: &Placement,
    at: &WorldTile,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    Some(match *landing {
        Landing::Abs { level, x, z } => WorldTile { level, x, z },
        Landing::LocDelta { dx, d_level, dz } => WorldTile {
            level: loc.level + d_level,
            x: loc.x + dx,
            z: loc.z + dz,
        },
        Landing::FromLevel { d } => WorldTile {
            level: at.level + d,
            x: at.x,
            z: at.z,
        },
        Landing::FromZ { d } => WorldTile {
            level: at.level,
            x: at.x,
            z: at.z + d,
        },
        Landing::PlayerDelta { dx, d_level, dz } => WorldTile {
            level: at.level + d_level,
            x: at.x + dx,
            z: at.z + dz,
        },
        Landing::Scatter {
            level,
            x,
            z,
            min_radius,
            max_radius,
        } => scatter_tile(level, x, z, min_radius, max_radius, collision)?,
    })
}

fn scatter_tile(
    level: i32,
    x: i32,
    z: i32,
    min_radius: i32,
    max_radius: i32,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    let mut best: Option<((i32, i32, i32, i32), WorldTile)> = None;
    for dx in -max_radius..=max_radius {
        for dz in -max_radius..=max_radius {
            let ring = dx.abs().max(dz.abs());
            let tile = WorldTile {
                x: x + dx,
                z: z + dz,
                level,
            };
            if ring < min_radius || !collision.walkable(tile) {
                continue;
            }
            let key = (ring, dx.abs() + dz.abs(), tile.x, tile.z);
            if best.as_ref().is_none_or(|(held, _)| key < *held) {
                best = Some((key, tile));
            }
        }
    }
    best.map(|(_, tile)| tile)
}
