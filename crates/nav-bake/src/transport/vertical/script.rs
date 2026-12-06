//! Script walker (m8aq `parseScript`/`parseStatement`/`parseLanding`): turns
//! `ladders.rs2`/`stairs.rs2`/`trapdoors.rs2` text into per-loc script rules.
use super::super::rs2_syntax::{lex, parse_expr, Expr};
use super::super::script_text::SwitchKind;
use super::super::*;
use super::model::*;

/// Port of m8aq `parseScript`: walk a `ladders.rs2`/`stairs.rs2` text and
/// fill `out` with one rule per `[oplocN,name]` block, recording landing/
/// skip outcomes under the coord/angle/fallback guard in scope.
pub(super) fn parse_script(text: &str, kind: TransportKind, out: &mut ScriptRules) {
    let mut parser = ScriptParser::new(kind);
    for raw in text.lines() {
        let line = match raw.find("//") {
            Some(i) => raw[..i].trim(),
            None => raw.trim(),
        };
        if line.is_empty() {
            continue;
        }
        parser.feed(line, out);
    }
}

/// Line-by-line state of [`parse_script`].
struct ScriptParser {
    kind: TransportKind,
    rule_key: Option<(String, i32)>,
    aliases: HashSet<String>,
    guard: Option<Guard>,
    guard_brace: i32,
    switch_on: Option<SwitchOn>,
    switch_brace: i32,
    depth: i32,
    last_if_was_coord: bool,
}

impl ScriptParser {
    fn new(kind: TransportKind) -> Self {
        Self {
            kind,
            rule_key: None,
            aliases: HashSet::new(),
            guard: None,
            guard_brace: -1,
            switch_on: None,
            switch_brace: -1,
            depth: 0,
            last_if_was_coord: false,
        }
    }

    /// Consume one comment-free, non-empty trimmed line.
    fn feed(&mut self, line: &str, out: &mut ScriptRules) {
        if let Some((a, b)) = script_header(line) {
            self.open_block(a, b, out);
            return;
        }
        if self.rule_key.is_none() {
            return;
        }
        if let Some(alias) = def_coord_alias(line) {
            self.aliases.insert(alias);
            return;
        }
        let before = self.depth;
        if let Some(body) = self.classify(line, before) {
            if !body.is_empty() {
                self.record_body(body, out);
            }
        }
        self.depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        self.close_scopes();
    }

    /// A `[oplocN,name]` header starts a fresh block with an empty rule.
    fn open_block(&mut self, a: &str, b: &str, out: &mut ScriptRules) {
        self.rule_key = oploc_option(a).map(|option| (b.to_string(), option));
        if let Some(key) = &self.rule_key {
            out.insert(key.clone(), (self.kind, ScriptRule::default()));
        }
        self.aliases.clear();
        self.clear_guard();
        self.switch_on = None;
        self.switch_brace = -1;
        self.depth = 0;
    }

    /// Update guard state for `line`; returns the statement text to parse,
    /// if the line carries one.
    fn classify<'l>(&mut self, line: &'l str, before: i32) -> Option<&'l str> {
        if let Some((kind, target)) = switch_kind(line) {
            self.enter_switch(kind, &target, before);
            return None;
        }
        if let Some((key, rest)) = case_parts(line) {
            self.guard = Some(self.case_guard(key));
            self.guard_brace = -1;
            return Some(rest);
        }
        if line.starts_with("} else if (") {
            self.guard = Some(Guard::Unknown);
            return None;
        }
        if line.starts_with("} else {") {
            self.guard = Some(if self.last_if_was_coord {
                Guard::Default
            } else {
                Guard::Unknown
            });
            return None;
        }
        if line.starts_with("if") && line.contains('(') {
            self.enter_if(line, before);
            return None;
        }
        Some(line)
    }

    fn clear_guard(&mut self) {
        self.guard = None;
        self.guard_brace = -1;
    }

    fn enter_switch(&mut self, kind: SwitchKind, target: &str, before: i32) {
        self.switch_on = Some(match (kind, target) {
            (SwitchKind::Int, "loc_angle") => SwitchOn::Angle,
            (SwitchKind::Coord, t) if t == "loc_coord" || self.aliases.contains(t) => {
                SwitchOn::Coord
            }
            _ => SwitchOn::Unknown,
        });
        self.switch_brace = before;
        self.clear_guard();
    }

    /// The guard of a `case <key>:` arm under the switch in scope.
    fn case_guard(&self, key: &str) -> Guard {
        if key == "default" {
            return Guard::Default;
        }
        match self.switch_on {
            Some(SwitchOn::Coord) => coord_literal(key)
                .map(|(level, x, z)| Guard::Coord(pack_coord(level, x, z)))
                .unwrap_or(Guard::Unknown),
            Some(SwitchOn::Angle) => key
                .parse::<i32>()
                .map(Guard::Angle)
                .unwrap_or(Guard::Unknown),
            _ => Guard::Unknown,
        }
    }

    fn enter_if(&mut self, line: &str, before: i32) {
        let if_line = if_coord_target(line);
        self.last_if_was_coord = if_line
            .as_ref()
            .is_some_and(|(t, _)| t == "loc_coord" || self.aliases.contains(t));
        self.guard = Some(if self.last_if_was_coord {
            if_line
                .as_ref()
                .and_then(|(_, lit)| coord_literal(lit))
                .map(|(level, x, z)| Guard::Coord(pack_coord(level, x, z)))
                .unwrap_or(Guard::Unknown)
        } else {
            Guard::Unknown
        });
        self.guard_brace = before;
    }

    fn record_body(&self, body: &str, out: &mut ScriptRules) {
        let Some(key) = self.rule_key.as_ref() else {
            return;
        };
        if let Some(outcome) = parse_statement(body) {
            record(out, key, &self.guard, outcome);
        }
    }

    /// Drop a switch or guard once the brace depth leaves its scope.
    fn close_scopes(&mut self) {
        if self.switch_on.is_some() && self.depth <= self.switch_brace {
            self.switch_on = None;
            self.clear_guard();
        } else if self.guard.is_some() && self.guard_brace >= 0 && self.depth <= self.guard_brace {
            self.clear_guard();
        }
    }
}

/// First-wins record under the current guard (m8aq `record`).
pub(super) fn record(
    out: &mut ScriptRules,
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

pub(super) fn landing_expr(expr: &Expr) -> Outcome {
    match expr {
        Expr::Word(coord) => match coord_literal(coord) {
            Some((level, x, z)) => Outcome::Landing(Landing::Abs { level, x, z }),
            None => Outcome::Skipped(SKIP_UNPARSED),
        },
        Expr::Call(name, args) => call_landing(name, args),
        _ => Outcome::Skipped(SKIP_UNPARSED),
    }
}

fn call_landing(name: &str, args: &[Expr]) -> Outcome {
    if name == "map_findsquare" {
        return scatter_landing(args);
    }
    if name != "movecoord" {
        return Outcome::Skipped(SKIP_UNPARSED);
    }
    movecoord_landing(args)
}

/// `movecoord(<base>, dx, d_level, dz)` with literal displacements.
fn movecoord_landing(args: &[Expr]) -> Outcome {
    let [base, dx, d_level, dz] = args else {
        return Outcome::Skipped(SKIP_UNPARSED);
    };
    let (Expr::Num(dx), Expr::Num(d_level), Expr::Num(dz)) = (dx, d_level, dz) else {
        return Outcome::Skipped(SKIP_RANDOM);
    };
    let base = match base {
        Expr::Word(name) => name.as_str(),
        Expr::Call(name, args) if args.is_empty() => name.as_str(),
        _ => return Outcome::Skipped(SKIP_UNPARSED),
    };
    delta_landing(base, *dx, *d_level, *dz)
}

/// The landing of a `movecoord` whose base is `loc_coord`, `coord`, or a
/// coordinate literal.
fn delta_landing(base: &str, dx: i32, d_level: i32, dz: i32) -> Outcome {
    if base == "loc_coord" {
        return Outcome::Landing(Landing::LocDelta { dx, d_level, dz });
    }
    if base == "coord" {
        return Outcome::Landing(coord_delta(dx, d_level, dz));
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

/// A displacement from the player's own tile, classified by its shape.
fn coord_delta(dx: i32, d_level: i32, dz: i32) -> Landing {
    if dx == 0 && dz == 0 {
        return Landing::FromLevel { d: d_level };
    }
    if dx == 0 && d_level == 0 && dz.abs() == CELLAR_SHIFT {
        return Landing::FromZ { d: dz };
    }
    Landing::PlayerDelta { dx, d_level, dz }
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
