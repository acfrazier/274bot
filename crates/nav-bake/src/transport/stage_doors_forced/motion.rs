//! The forced-walk interpreter: statement dispatch, bounded price/relocation
//! and the reviewed movement primitives a handler may call.
use super::gates::{has_requirement, tool_needs};
use super::*;

pub struct Motion<'a> {
    pub(super) base: Eval<'a>,
    pub(super) facts: &'a LocFacts,
    pub(super) proofs: &'a HashSet<String>,
    pub(super) selectors: &'a HashMap<String, Vec<Tool>>,
    pub(super) dialogue_procs: &'a HashSet<String>,
    pub(super) tool: Option<(&'a str, Tool)>,
    pub(super) here: WorldTile,
    pub(super) loc_id: i32,
    pub(super) loc_modified: bool,
    pub(super) shape: i32,
    pub(super) moved: bool,
    pub(super) ticks: i32,
    pub(super) gate_read: bool,
    /// The forced walk's bounded one-tile path, as (tile, delta) pairs.
    pub(super) steps: Vec<(WorldTile, (i32, i32))>,
    /// OpLoc closes any preexisting modal before starting this handler.
    /// Pure reads and branches preserve this fact; commands clear it.
    pub(super) entry_modal_closed: bool,
    /// A proven dialogue must be followed immediately by its safe close.
    pub(super) dialogue_close_pending: bool,
    pub(super) dialogue_close_allowed: bool,
    pub(super) entrance: Option<entrances::Inputs<'a>>,
    pub(super) returned: Option<Val>,
    pub(super) value_query: bool,
    pub(super) timer: Option<&'a str>,
    pub(super) obstacle: Option<obstacles::Class>,
    pub(super) choice_value: Option<i32>,
}

impl Motion<'_> {
    pub(super) fn run(&mut self, body: &[Stmt], env: &mut Env) -> End {
        for (index, stmt) in body.iter().enumerate() {
            let closing_dialogue = self.dialogue_close_pending;
            self.dialogue_close_pending = false;
            self.dialogue_close_allowed = false;
            if closing_dialogue {
                if !matches!(stmt, Stmt::Call(name, args) if name == "if_close" && args.is_empty())
                {
                    return End::Refused;
                }
                self.dialogue_close_allowed = true;
            }
            if let Some(end) = self.scenery_tail(&body[index..]) {
                return end;
            }
            if self.entrance.is_some()
                && self.moved
                && !self.value_query
                && self.obstacle != Some(obstacles::Class::Gate)
                && matches!(stmt, Stmt::If(..) | Stmt::Assign(..))
                && body[index..]
                    .iter()
                    .all(|stmt| self.base.src.certified(stmt))
            {
                return End::Continue;
            }
            let end = self.statement(stmt, env);
            self.dialogue_close_allowed = false;
            if end != End::Continue {
                return end;
            }
        }
        End::Continue
    }

    fn scenery_tail(&mut self, tail: &[Stmt]) -> Option<End> {
        if self.entrance.is_none() || !self.moved || self.value_query {
            return None;
        }
        let delay = entrances::scenery_tail(tail, self.base.src)?;
        Some(if delay == 0 || self.price(delay).is_some() {
            End::Continue
        } else {
            End::Refused
        })
    }

    fn statement(&mut self, stmt: &Stmt, env: &mut Env) -> End {
        if let Some(end) = self.obstacle_statement(stmt, env) {
            return end;
        }
        match stmt {
            Stmt::Block(body) => self.run(body, env),
            Stmt::Return(calls) if calls.is_empty() => End::Return,
            Stmt::ReturnValue(value) => self.return_value(value, env),
            Stmt::Def(name, Some(value)) => self.def_value(name, value, env),
            Stmt::Def(name, None) => {
                env.remove(name);
                End::Continue
            }
            Stmt::Assign(names, value) if matches!(names.as_slice(), [name] if name.starts_with('$')) => {
                self.assign_value(names, value, env)
            }
            _ => self.statement_dispatch(stmt, env),
        }
    }

    fn obstacle_statement(&mut self, stmt: &Stmt, env: &mut Env) -> Option<End> {
        if matches!(
            self.obstacle,
            Some(obstacles::Class::Rocks | obstacles::Class::Log)
        ) && obstacles::failure(stmt)
        {
            return Some(End::Continue);
        }
        if self.obstacle == Some(obstacles::Class::Cart) && obstacles::chance_failure(stmt) {
            return Some(End::Continue);
        }
        if let Some(end) = self.obstacle_assignment(stmt, env) {
            return Some(end);
        }
        if self.obstacle == Some(obstacles::Class::Gate) && obstacles::dialogue_guard(stmt) {
            return Some(End::Continue);
        }
        if self.obstacle == Some(obstacles::Class::Gate)
            && self.moved
            && obstacles::pinned_inert(stmt)
        {
            return Some(End::Continue);
        }
        None
    }

    fn statement_dispatch(&mut self, stmt: &Stmt, env: &mut Env) -> End {
        match stmt {
            Stmt::If(arms, other) => self.statement_if(stmt, arms, other, env),
            Stmt::Switch(on, arms) if self.obstacle == Some(obstacles::Class::Ladder) => {
                self.statement_switch(on, arms, env)
            }
            Stmt::Jump(name, args) => self.statement_jump(name, args, env),
            Stmt::Call(_, _) if self.presentation(stmt) => {
                self.entry_modal_closed = false;
                End::Continue
            }
            Stmt::Call(name, args) => self.call(name, args, env),
            _ => End::Refused,
        }
    }

    fn return_value(&mut self, value: &Expr, env: &mut Env) -> End {
        match self.value(value, env) {
            Some(value) => {
                self.returned = Some(value);
                End::Return
            }
            None => End::Refused,
        }
    }

    fn def_value(&mut self, name: &str, value: &Expr, env: &mut Env) -> End {
        match self.value(value, env) {
            Some(value) => {
                env.insert(name.to_owned(), value);
                End::Continue
            }
            None => End::Refused,
        }
    }

    fn assign_value(&mut self, names: &[String], value: &Expr, env: &mut Env) -> End {
        match self.value(value, env) {
            Some(value) => {
                env.insert(names[0].clone(), value);
                End::Continue
            }
            None => End::Refused,
        }
    }

    /// Cosmetic-only branches cannot gate the trajectory, provided
    /// evaluating the whole statement, conditions included, cannot
    /// move the player or hand control elsewhere.
    fn statement_if(
        &mut self,
        stmt: &Stmt,
        arms: &[(Expr, Vec<Stmt>)],
        other: &Option<Vec<Stmt>>,
        env: &mut Env,
    ) -> End {
        if self.entrance.is_some()
            && (entrances::preserves_completion(stmt, self.base.src)
                || entrances::is_idempotent_flag_write(stmt, self.base.src))
        {
            return End::Continue;
        }
        if self.cosmetic_if(stmt, arms, other) {
            self.entry_modal_closed = false;
            return End::Continue;
        }
        for (test, body) in arms {
            let cond = self.condition(test, env);
            self.gate_read |= has_requirement(&cond.needs);
            self.base.needs.merge(cond.needs);
            match cond.value {
                Some(true) => return self.run(body, env),
                Some(false) => {}
                None if self.timer.is_some() && self.returns_only(stmt, body) => {}
                None => return End::Refused,
            }
        }
        other
            .as_deref()
            .map_or(End::Continue, |body| self.run(body, env))
    }

    fn cosmetic_if(
        &self,
        stmt: &Stmt,
        arms: &[(Expr, Vec<Stmt>)],
        other: &Option<Vec<Stmt>>,
    ) -> bool {
        arms.iter().all(|(_, body)| self.body_pure(body))
            && other.as_deref().is_none_or(|body| self.body_pure(body))
            && self.base.src.certified(stmt)
    }

    fn body_pure(&self, body: &[Stmt]) -> bool {
        body.iter().all(|stmt| self.presentation(stmt))
    }

    fn returns_only(&self, stmt: &Stmt, body: &[Stmt]) -> bool {
        body.iter()
            .all(|stmt| matches!(stmt, Stmt::Return(calls) if calls.is_empty()))
            && self.base.src.certified(stmt)
    }

    fn statement_switch(
        &mut self,
        on: &Expr,
        arms: &[(Vec<Expr>, Vec<Stmt>)],
        env: &mut Env,
    ) -> End {
        let Some(Val::Int(value)) = self.value(on, env) else {
            return End::Refused;
        };
        let mut default = None;
        for (keys, body) in arms {
            for key in keys {
                if matches!(key, Expr::Word(word) if word == "default") {
                    default = Some(body);
                } else if matches!(self.value(key, env), Some(Val::Int(case)) if case == value) {
                    return self.run(body, env);
                }
            }
        }
        default.map_or(End::Refused, |body| self.run(body, env))
    }

    fn statement_jump(&mut self, name: &str, args: &[Expr], env: &mut Env) -> End {
        let Lookup::Found(block) = Sources::one(&self.base.src.labels, name) else {
            return End::Refused;
        };
        let end = self.invoke(block, args, env);
        if end == End::Refused {
            end
        } else {
            End::Return
        }
    }

    pub(super) fn invoke(&mut self, block: &Block, args: &[Expr], env: &Env) -> End {
        if self.base.jumps >= MAX_JUMPS || block.params.len() != args.len() {
            return End::Refused;
        }
        self.base.jumps += 1;
        let mut frame = Env::new();
        for (name, value) in block.params.iter().zip(args) {
            let Some(value) = self.value(value, env) else {
                return End::Refused;
            };
            frame.insert(name.clone(), value);
        }
        self.run(&block.body, &mut frame)
    }

    pub(super) fn price(&mut self, ticks: i32) -> Option<()> {
        if ticks < 0 {
            return None;
        }
        self.ticks = self.ticks.checked_add(ticks)?;
        Some(())
    }

    pub(super) fn relocate(&mut self, to: WorldTile) -> Option<()> {
        if !in_world_box(&to) {
            return None;
        }
        self.here = to;
        Some(())
    }

    pub(super) fn price_and_relocate_chebyshev(&mut self, to: WorldTile) -> Option<()> {
        if to.level != self.here.level {
            return None;
        }
        let distance =
            to.x.checked_sub(self.here.x)?
                .checked_abs()?
                .max(to.z.checked_sub(self.here.z)?.checked_abs()?);
        self.price(distance)?;
        let from = self.here;
        self.relocate(to)?;
        let mut at = from;
        while at != to {
            let delta = ((to.x - at.x).signum(), (to.z - at.z).signum());
            self.steps.push((at, delta));
            at = WorldTile {
                x: at.x + delta.0,
                z: at.z + delta.1,
                level: at.level,
            };
        }
        self.moved = true;
        Some(())
    }

    pub(super) fn presentation(&self, stmt: &Stmt) -> bool {
        if let Stmt::Call(name, args) = stmt {
            if name == "stat_advance" {
                return matches!(args.as_slice(), [Expr::Word(skill), Expr::Num(xp)]
                    if STATS.contains(&skill.as_str()) && *xp >= 0);
            }
        }
        matches!(stmt, Stmt::Call(name, _) if matches!(name.as_str(),
            "mes" | "say" | "npc_say" | "anim" | "sound_synth" | "facesquare" | "loc_anim" |
            "spotanim" | "spotanim_map" | "stat_advance" | "p_stopaction")
            && self.base.src.certified(stmt))
    }

    /// Only deterministic handlers with cosmetic branches can be treated as
    /// a single forced trajectory, independent of the operator's interaction.
    pub(super) fn straight_line(&self, body: &[Stmt]) -> bool {
        body.iter().all(|stmt| self.straight_line_stmt(stmt))
    }

    fn straight_line_stmt(&self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Call(name, _) => {
                matches!(
                    name.as_str(),
                    "p_delay" | "loc_change" | "~forcemove" | "~agility_force_move"
                ) || self.presentation(stmt)
            }
            Stmt::If(arms, other) => {
                arms.iter().all(|(_, body)| self.body_pure(body))
                    && other.as_deref().is_none_or(|body| self.body_pure(body))
                    && self.base.src.certified(stmt)
            }
            _ => false,
        }
    }

    pub(super) fn select_tool(&mut self, name: &str) -> Option<Val> {
        let (selector, tool) = self.tool?;
        if selector != name {
            return None;
        }
        self.base.needs.merge(tool_needs(tool));
        Some(Val::Tool)
    }
}
