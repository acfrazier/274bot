//! Narrow content rules for obstacle handlers with failure rolls or scenery
//! writes. The obstacle class is selected by handler name; geometry and
//! requirements come from the live parsed handler.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Stile,
    Rocks,
    Log,
    Wall,
    Window,
    Ladder,
    Gate,
    Cart,
}

/// The obstacle handlers the interpreter models, by handler name.
fn class_of(name: &str) -> Option<Class> {
    match name {
        "death_fullstyle" | "mcgruborlooserailing" | "treegnomelooserailing" => Some(Class::Stile),
        "troll_climbingrocks"
        | "troll_climbingrocks_top"
        | "troll_climbingrocks_bottom"
        | "troll_mountain_shortcut_climbingrocks1"
        | "troll_mountain_shortcut_climbingrocks2"
        | "horror_jumping_spot1"
        | "horror_jumping_spot2"
        | "horror_jumping_spot3"
        | "horror_jumping_spot4"
        | "horror_jumping_spot5"
        | "horror_jumping_spot6"
        | "horror_jumping_spot7"
        | "horror_jumping_spot8"
        | "horror_jumping_spot9"
        | "horror_jumping_spot10" => Some(Class::Rocks),
        "zq_logbalance" => Some(Class::Log),
        "ardougnewalldoor_left" | "ardougnewalldoor_right" => Some(Class::Wall),
        "loc_2299" => Some(Class::Window),
        "watchladderup"
        | "_troll_stronghold_top_exit"
        | "troll_stronghold_exit"
        | "troll_stronghold_door"
        | "troll_pass_entrance"
        | "troll_pass_exit"
        | "troll_mad_eadgar_exit"
        | "troll_stronghold_stairs"
        | "troll_stronghold_stairstop" => Some(Class::Ladder),
        "_ball_irongate" | "gnome_areagate" | "treedoorl" | "treedoorr" | "championdoor" => {
            Some(Class::Gate)
        }
        "touristtrap_minecart" => Some(Class::Cart),
        _ => None,
    }
}

struct Templates {
    failures: Vec<Stmt>,
    rolls: Vec<Stmt>,
    dialogue_guards: Vec<Stmt>,
    tails: Vec<Stmt>,
}

fn scan_obstacle_stmts(
    name: &str,
    stmts: &[Stmt],
    templates: &mut Templates,
    roll_vars: &mut Vec<String>,
) {
    for stmt in stmts {
        if let Stmt::Def(var, Some(Expr::Call(roll, _))) = stmt {
            if roll == "stat_random" {
                templates.rolls.push(stmt.clone());
                roll_vars.push(var.clone());
            }
        }
        if let Stmt::If(arms, other) = stmt {
            if other.is_none()
                && matches!(arms.as_slice(), [(Expr::Cmp(CmpOp::Eq, variable, failed), _)]
                    if matches!(variable.as_ref(), Expr::Word(var) if roll_vars.contains(var))
                        && matches!(failed.as_ref(), Expr::Word(failed) if failed == "false"))
            {
                templates.failures.push(stmt.clone());
            }
            if name == "gnome_areagate" && arms_mention_help(arms) {
                templates.dialogue_guards.push(stmt.clone());
            }
            if arms_roll_stat_random(arms) {
                templates.failures.push(stmt.clone());
            }
            for (_, body) in arms {
                scan_obstacle_stmts(name, body, templates, roll_vars);
            }
            if let Some(body) = other {
                scan_obstacle_stmts(name, body, templates, roll_vars);
            }
        } else if let Stmt::Block(body) = stmt {
            scan_obstacle_stmts(name, body, templates, roll_vars);
        }
    }
}

fn templates() -> &'static Templates {
    static TEMPLATES: std::sync::LazyLock<Templates> = std::sync::LazyLock::new(|| {
        let mut templates = Templates {
            failures: Vec::new(),
            rolls: Vec::new(),
            dialogue_guards: Vec::new(),
            tails: Vec::new(),
        };
        for (_, name, _, body) in header_blocks(include_str!("obstacle_handlers.rs2")) {
            let body = parse_body(&body).expect("reviewed obstacle syntax");
            let mut roll_vars: Vec<String> = Vec::new();
            scan_obstacle_stmts(&name, &body, &mut templates, &mut roll_vars);
            if name == "open_troll_stronghold_arena_entrance" {
                for stmt in [body.first(), body.last()].into_iter().flatten() {
                    if matches!(stmt, Stmt::If(..)) {
                        templates.tails.push(stmt.clone());
                    }
                }
            } else if name == "championdoor" {
                if let Some(stmt @ Stmt::If(..)) = body.last() {
                    templates.tails.push(stmt.clone());
                }
            }
        }
        templates
    });
    &TEMPLATES
}

/// Whether any arm condition mentions the server-only Femi help.
fn arms_mention_help(arms: &[(Expr, Vec<Stmt>)]) -> bool {
    arms.iter().any(|(test, _)| mentions_server_only_help(test))
}

/// Whether any arm condition calls `stat_random`.
fn arms_roll_stat_random(arms: &[(Expr, Vec<Stmt>)]) -> bool {
    arms.iter().any(|(test, _)| test_rolls_stat_random(test))
}

/// Whether the expression's returned value calls `stat_random`.
fn test_rolls_stat_random(test: &Expr) -> bool {
    let mut calls = Vec::new();
    Stmt::ReturnValue(test.clone()).calls(&mut calls);
    calls.iter().any(|call| call == "stat_random")
}

/// The class of the obstacle handler `name`. Every label the handler can
/// jump to must resolve to exactly one definition.
pub(super) fn classify(name: &str, handler: &Block, src: &Sources) -> Option<Class> {
    let class = class_of(name)?;
    let mut calls = Vec::new();
    handler.body.iter().for_each(|stmt| stmt.calls(&mut calls));
    let mut seen = HashSet::new();
    while let Some(call) = calls.pop() {
        if let Some(label) = call.strip_prefix('@') {
            if !seen.insert(label.to_owned()) {
                continue;
            }
            let Lookup::Found(actual) = Sources::one(&src.labels, label) else {
                return None;
            };
            actual.body.iter().for_each(|stmt| stmt.calls(&mut calls));
        }
    }
    Some(class)
}

/// An agility failure arm and the stored result of a reviewed agility roll.
pub(super) fn failure(stmt: &Stmt) -> bool {
    templates().failures.contains(stmt)
}

/// A `stat_random(<skill>, ...) = false` failure arm that prints, optionally
/// deals self damage (`~damage_self`), and returns without moving.
pub(super) fn chance_failure(stmt: &Stmt) -> bool {
    let Stmt::If(arms, None) = stmt else {
        return false;
    };
    let [(Expr::Cmp(CmpOp::Eq, lhs, rhs), body)] = arms.as_slice() else {
        return false;
    };
    let Expr::Call(roll, args) = lhs.as_ref() else {
        return false;
    };
    if roll != "stat_random"
        || !matches!(args.first(), Some(Expr::Word(skill)) if STATS.contains(&skill.as_str()))
        || !matches!(rhs.as_ref(), Expr::Word(word) if word == "false")
    {
        return false;
    }
    let Some((Stmt::Return(calls), prior)) = body.split_last() else {
        return false;
    };
    calls.is_empty()
        && prior.iter().all(|stmt| {
            matches!(
                stmt,
                Stmt::Call(name, _)
                    if matches!(
                        name.as_str(),
                        "mes" | "say" | "anim" | "sound_synth" | "~damage_self"
                    )
            )
        })
}

/// Extract the literal integer return values of the single top-level choice
/// proc call (`def_int $op = ~p_choice*(...)`) in a dialogue-crossing handler.
pub(super) fn choice_return_values(handler: &Block, src: &Sources) -> Option<Vec<i32>> {
    let mut found: Option<Vec<i32>> = None;
    for stmt in &handler.body {
        let Stmt::Def(_, Some(Expr::Call(name, args))) = stmt else {
            continue;
        };
        let Some(proc_name) = name.strip_prefix('~') else {
            continue;
        };
        let Some(option_count) = choice_proc_option_count(proc_name, src) else {
            continue;
        };
        if found.is_some() || args.len() < option_count * 2 {
            return None;
        }
        let mut values = Vec::with_capacity(option_count);
        for index in 0..option_count {
            let value = match &args[index * 2 + 1] {
                Expr::Num(value) => *value,
                Expr::Word(word) => *word.strip_prefix('^').and_then(|k| src.constants.get(k))?,
                _ => return None,
            };
            values.push(value);
        }
        found = Some(values);
    }
    found.filter(|values| !values.is_empty())
}

fn choice_proc_option_count(proc_name: &str, src: &Sources) -> Option<usize> {
    let [proc_def] = src.procs.get(proc_name).map(Vec::as_slice)? else {
        return None;
    };
    let block = proc_def.block.as_ref()?;
    let mut calls = Vec::new();
    block.body.iter().for_each(|stmt| stmt.calls(&mut calls));
    if !calls.iter().any(|call| call == "if_openchat")
        || !calls.iter().any(|call| call == "p_pausebutton")
    {
        return None;
    }
    let option_count = block.params.len() / 2;
    (option_count >= 2
        && block
            .params
            .first()
            .is_some_and(|param| param.starts_with("$string")))
    .then_some(option_count)
}

/// The Tree Gnome gate's server-only Femi dialogue guard (`gnome_gate.rs2:21-23`).
pub(super) fn dialogue_guard(stmt: &Stmt) -> bool {
    templates().dialogue_guards.contains(stmt)
}

fn mentions_server_only_help(expr: &Expr) -> bool {
    match expr {
        Expr::Word(word) => word == "%femi_help",
        Expr::Cmp(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) | Expr::Arithmetic(_, a, b) => {
            mentions_server_only_help(a) || mentions_server_only_help(b)
        }
        Expr::Call(_, args) => args.iter().any(mentions_server_only_help),
        Expr::Num(_) | Expr::Str(_) | Expr::Other(_) => false,
    }
}

/// A reviewed `def_boolean $x = stat_random(...)` roll stored for later arms.
pub(super) fn roll(stmt: &Stmt) -> bool {
    templates().rolls.contains(stmt)
}

/// The arena entrance's exact pre-door hint stop and post-door first-pass tail.
pub(in super::super) fn pinned_inert(stmt: &Stmt) -> bool {
    templates().tails.contains(stmt)
}

impl Class {
    pub(super) fn kind(self) -> TransportKind {
        match self {
            Self::Stile | Self::Rocks | Self::Log | Self::Window => TransportKind::AgilityShortcut,
            Self::Wall | Self::Ladder | Self::Gate | Self::Cart => TransportKind::Ladder,
        }
    }
}

impl Motion<'_> {
    pub(super) fn obstacle_assignment(&mut self, stmt: &Stmt, env: &mut Env) -> Option<End> {
        if self.obstacle == Some(Class::Rocks) {
            return rocks_roll(stmt, env);
        }
        if self.obstacle != Some(Class::Gate) {
            return None;
        }
        let Stmt::Assign(names, Expr::Call(name, args)) = stmt else {
            return None;
        };
        let [x, z] = names.as_slice() else {
            return None;
        };
        if name != "~door_open" || !x.starts_with('$') || !z.starts_with('$') {
            return None;
        }
        self.door_open_assignment(args, env, x, z)
            .map_or(Some(End::Refused), |()| Some(End::Continue))
    }

    /// The `~door_open` assignment: a supported door with a flat shape and a
    /// world direction stores the resulting `x`/`z` delta.
    fn door_open_assignment(
        &mut self,
        args: &[Expr],
        env: &mut Env,
        x: &str,
        z: &str,
    ) -> Option<()> {
        let [angle, shape] = args else {
            return None;
        };
        if !self.base.supported.contains("door_open") || self.value(shape, env) != Some(Val::Int(0))
        {
            return None;
        }
        let Val::Int(angle) = self.value(angle, env)? else {
            return None;
        };
        let (dx, dz) = dir_delta(door_dir(angle)?);
        env.insert(x.to_owned(), Val::Int(dx));
        env.insert(z.to_owned(), Val::Int(dz));
        Some(())
    }
    pub(super) fn obstacle_call(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<End> {
        self.obstacle?;
        let result = match name {
            "~agility_climb_up" if self.proofs.contains("agility_climb_up") => {
                let [xp, dest] = args else {
                    return Some(End::Refused);
                };
                if !matches!(self.value(xp, env), Some(Val::Int(xp)) if xp >= 0) {
                    return Some(End::Refused);
                }
                self.climb_obstacle(dest, env)
            }
            "~climb_ladder" if self.base.supported.contains("climb_ladder") => {
                let [dest, up] = args else {
                    return Some(End::Refused);
                };
                if !matches!(self.value(up, env), Some(Val::Bool(_))) {
                    return Some(End::Refused);
                }
                self.climb_obstacle(dest, env)
            }
            "~set_forcemove_bas" if self.proofs.contains("obstacle_appearance") => {
                self.set_forcemove_bas_call(args, env)
            }
            "~update_bas" if self.proofs.contains("obstacle_appearance") && args.is_empty() => {
                Some(())
            }
            "loc_add"
                if self.obstacle == Some(Class::Wall) || self.obstacle == Some(Class::Gate) =>
            {
                self.loc_add_call(args, env)
            }
            "loc_del" if self.obstacle == Some(Class::Gate) => self.loc_del_call(args, env),
            "~agility_climb_up" | "~climb_ladder" | "~set_forcemove_bas" | "~update_bas" => None,
            _ => return None,
        };
        Some(result.map_or(End::Refused, |()| End::Continue))
    }

    /// `loc_add` for a wall or gate: a world coord, a known loc, a valid
    /// angle, shape and non-negative duration place the obstacle.
    fn loc_add_call(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [coord, loc, angle, shape, duration] = args else {
            return None;
        };
        match (
            self.value(coord, env),
            self.value(loc, env),
            self.value(angle, env),
            self.value(shape, env),
            self.value(duration, env),
        ) {
            (
                Some(Val::Coord(coord)),
                Some(Val::Name(loc)),
                Some(Val::Int(angle)),
                Some(Val::Int(shape)),
                Some(Val::Int(duration)),
            ) if in_world_box(&coord)
                && self.base.src.ids.contains_key(&loc)
                && (0..=3).contains(&angle)
                && (0..=22).contains(&shape)
                && duration >= 0 =>
            {
                Some(())
            }
            _ => None,
        }
    }

    /// `loc_del` for a gate: a non-negative duration removes the obstacle.
    fn loc_del_call(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [duration] = args else {
            return None;
        };
        matches!(self.value(duration, env), Some(Val::Int(n)) if n >= 0).then_some(())
    }

    /// `~set_forcemove_bas`: a single animatable argument sets the appearance.
    fn set_forcemove_bas_call(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        if matches!(args, [animation] if self.value(animation, env).is_some()) {
            Some(())
        } else {
            None
        }
    }

    fn climb_obstacle(&mut self, dest: &Expr, env: &Env) -> Option<()> {
        let Val::Coord(dest) = self.value(dest, env)? else {
            return None;
        };
        self.price(1)?;
        self.relocate(dest)?;
        self.moved = true;
        Some(())
    }

    /// Evaluate a choice proc call on a dialogue-crossing obstacle (`Class::Cart`)
    /// using the active choice probe value.
    pub(super) fn choice_proc_call(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        if self.obstacle != Some(Class::Cart) {
            return None;
        }
        let proc_name = name.strip_prefix('~')?;
        let option_count = choice_proc_option_count(proc_name, self.base.src)?;
        let chosen = self.choice_value?;
        if args.len() < option_count * 2 || args.iter().any(|arg| self.value(arg, env).is_none()) {
            return None;
        }
        let mut matched = false;
        for index in 0..option_count {
            if self.value(&args[index * 2 + 1], env) == Some(Val::Int(chosen)) {
                matched = true;
                break;
            }
        }
        if !matched {
            return None;
        }
        self.price(1)?;
        Some(Val::Int(chosen))
    }
}

/// A reviewed rock climb stores its roll result as a boolean.
fn rocks_roll(stmt: &Stmt, env: &mut Env) -> Option<End> {
    let Stmt::Def(name, Some(_)) = stmt else {
        return None;
    };
    if !roll(stmt) {
        return None;
    }
    env.insert(name.clone(), Val::Bool(true));
    Some(End::Continue)
}
