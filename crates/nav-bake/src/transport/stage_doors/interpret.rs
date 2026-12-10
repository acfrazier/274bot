//! The opener interpreter's statement walk: blocks, returns, inert `if`s,
//! local bindings, jumps, and the certified crossing procs.
use super::super::rs2_syntax::{Expr, Stmt};
use super::*;

impl Eval<'_> {
    pub(in crate::transport) fn run(&mut self, stmts: &[Stmt], env: &mut Env) -> Flow {
        for (k, stmt) in stmts.iter().enumerate() {
            match self.stmt(stmt, env) {
                Flow::Next => {}
                Flow::Crossed(leaf, true) => return Flow::Crossed(leaf, true),
                Flow::Crossed(leaf, false) => {
                    for rest in &stmts[k + 1..] {
                        if !self.src.certified(rest)
                            && !super::forced::obstacles::pinned_inert(rest)
                        {
                            return Flow::Refused;
                        }
                        self.relative_landing_safe &= !relative_landing_side_effect(rest);
                        if matches!(rest, Stmt::Return(_) | Stmt::ReturnValue(_)) {
                            return Flow::Crossed(leaf, true);
                        }
                    }
                    return Flow::Crossed(leaf, false);
                }
                other => return other,
            }
        }
        Flow::Next
    }

    pub(in crate::transport) fn stmt(&mut self, stmt: &Stmt, env: &mut Env) -> Flow {
        if super::forced::obstacles::pinned_inert(stmt) {
            return Flow::Next;
        }
        self.eval_stmt(stmt, env)
    }

    fn eval_stmt(&mut self, stmt: &Stmt, env: &mut Env) -> Flow {
        match stmt {
            Stmt::Block(body) => self.run(body, env),
            Stmt::Return(calls) => return_flow(calls.is_empty()),
            Stmt::ReturnValue(_) => returned_value_flow(stmt),
            Stmt::If(arms, other) => self.run_if(arms, other, stmt, env),
            Stmt::Jump(name, args) => self.jump(name, args, env),
            Stmt::Def(var, value) => self.bind(var, value, env),
            Stmt::Assign(lhs, value) => self.rebind(lhs, value, env),
            Stmt::Call(name, args) => self.call_stmt(name, args, env),
            Stmt::Switch(on, arms) => self.switch(on, arms, env),
            Stmt::While(..) | Stmt::Other(_) => Flow::Refused,
        }
    }

    /// A `~proc` call opens a crossing; a certified inert call whose
    /// arguments all evaluate merely passes through.
    fn call_stmt(&mut self, name: &str, args: &[Expr], env: &mut Env) -> Flow {
        if let Some(proc) = name.strip_prefix('~') {
            return self.open(proc, args, env);
        }
        if INERT_CALLS.contains(&name) && args.iter().all(|a| self.value(a, env).is_some()) {
            self.relative_landing_safe &= name == "p_arrivedelay";
            Flow::Next
        } else {
            Flow::Refused
        }
    }

    /// An inert `if` (only certified commands, nothing side-effecting)
    /// keeps the path alive; otherwise its branches are evaluated.
    fn run_if(
        &mut self,
        arms: &[(Expr, Vec<Stmt>)],
        other: &Option<Vec<Stmt>>,
        stmt: &Stmt,
        env: &mut Env,
    ) -> Flow {
        if arms.iter().all(|(_, body)| inert(body))
            && other.as_deref().is_none_or(inert)
            && self.src.certified(stmt)
        {
            self.relative_landing_safe &= !relative_landing_side_effect(stmt);
            Flow::Next
        } else {
            self.run_branches(arms, other, env)
        }
    }

    fn run_branches(
        &mut self,
        arms: &[(Expr, Vec<Stmt>)],
        other: &Option<Vec<Stmt>>,
        env: &mut Env,
    ) -> Flow {
        for (cond, body) in arms {
            let c = self.cond(cond, env);
            let Some(value) = c.value else {
                return Flow::Refused;
            };
            self.needs.merge(c.needs);
            if value {
                return self.run(body, env);
            }
        }
        match other {
            Some(body) => self.run(body, env),
            None => Flow::Next,
        }
    }

    /// A `switch_*` on a placement value (`loc_coord`, `loc_angle`): the arm
    /// whose key equals it runs, else the `default` arm; no arm falls
    /// through to the next statement. A value that is not a coordinate or an
    /// integer, or a key that does not evaluate to the same kind, refuses.
    fn switch(&mut self, on: &Expr, arms: &[(Vec<Expr>, Vec<Stmt>)], env: &mut Env) -> Flow {
        if !self.vertical_handoff {
            return Flow::Refused;
        }
        let value = match self.value(on, env) {
            Some(value @ (Val::Coord(_) | Val::Int(_))) => value,
            _ => return Flow::Refused,
        };
        let mut default = None;
        for (keys, body) in arms {
            for key in keys {
                if matches!(key, Expr::Word(word) if word == "default") {
                    default = Some(body);
                    continue;
                }
                match self.value(key, env) {
                    Some(case) if case == value => return self.run(body, env),
                    Some(case)
                        if std::mem::discriminant(&case) == std::mem::discriminant(&value) => {}
                    _ => return Flow::Refused,
                }
            }
        }
        default.map_or(Flow::Next, |body| self.run(body, env))
    }

    fn bind(&mut self, var: &str, value: &Option<Expr>, env: &mut Env) -> Flow {
        let v = match value {
            None => Some(Val::Opaque),
            Some(e) => self.value(e, env),
        };
        match v {
            Some(v) => {
                env.insert(var.to_owned(), v);
                Flow::Next
            }
            None => Flow::Refused,
        }
    }

    fn rebind(&mut self, lhs: &[String], value: &Expr, env: &mut Env) -> Flow {
        if !lhs.iter().all(|w| w.starts_with('$')) {
            return Flow::Refused;
        }
        let v = match lhs {
            [_] => self.value(value, env),
            _ => self.value(value, env).map(|_| Val::Opaque),
        };
        match v {
            Some(v) => {
                for w in lhs {
                    env.insert(w.clone(), v.clone());
                }
                Flow::Next
            }
            None => Flow::Refused,
        }
    }

    fn jump(&mut self, name: &str, args: &[Expr], env: &Env) -> Flow {
        self.jumps += 1;
        if self.jumps > MAX_JUMPS {
            return Flow::Refused;
        }
        let Lookup::Found(block) = Sources::one(&self.src.labels, name) else {
            return Flow::Refused;
        };
        if block.params.len() != args.len() {
            return Flow::Refused;
        }
        let mut inner = Env::new();
        for (param, arg) in block.params.iter().zip(args) {
            let Some(v) = self.value(arg, env) else {
                return Flow::Refused;
            };
            inner.insert(param.clone(), v);
        }
        match self.run(&block.body, &mut inner) {
            Flow::Next => Flow::Return,
            Flow::Crossed(leaf, _) => Flow::Crossed(leaf, true),
            other => other,
        }
    }

    /// A supported crossing or the modelled passability side effect.
    /// Every other proc remains a refusal.
    pub(in crate::transport) fn open(&mut self, proc: &str, args: &[Expr], env: &Env) -> Flow {
        if proc == "black_knights_aggro" {
            return self.black_knights_aggro(args, env);
        }
        if proc == "climb_ladder" {
            return self.climb(args, env);
        }
        let Some(leaf) = self.open_leaf_checked(proc, args, env) else {
            return Flow::Refused;
        };
        Flow::Crossed(Arrival::Door(leaf), false)
    }

    /// Validates a generic open proc and returns the leaf it places, or
    /// `None` when any argument check fails.
    fn open_leaf_checked(&mut self, proc: &str, args: &[Expr], env: &Env) -> Option<LocRef> {
        let spec = OPEN_PROCS.iter().find(|p| p.name == proc)?;
        if !self.supported.contains(spec.name) {
            return None;
        }
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            vals.push(self.value(a, env)?);
        }
        let stand = self.stand?;
        if vals.get(spec.entering) != Some(&Val::Bool(stand == self.at)) {
            return None;
        }
        if let Some([ty, _shape, angle, coord]) = spec.loc_args {
            if vals.get(ty) != Some(&Val::Loc(LocRef::Itself))
                || vals.get(angle) != Some(&Val::Int(self.angle))
                || vals.get(coord) != Some(&Val::Coord(self.at))
            {
                return None;
            }
        }
        self.open_leaf(spec, &vals)
    }

    /// The modelled Black Knights' aggro proc: it only selects NPCs, speaks
    /// and sets their attack target, so a crossing-shaped call with two
    /// coord arguments is certified inert and keeps the path alive.
    fn black_knights_aggro(&mut self, args: &[Expr], env: &Env) -> Flow {
        if !self.supported.contains("black_knights_aggro") {
            return Flow::Refused;
        }
        let [first, all] = args else {
            return Flow::Refused;
        };
        if !matches!(self.value(first, env), Some(Val::Coord(_)))
            || !matches!(self.value(all, env), Some(Val::Coord(_)))
        {
            return Flow::Refused;
        }
        self.relative_landing_safe = false;
        Flow::Next
    }

    /// The replacement leaf a certified crossing places, or `None` when the
    /// proc's arguments do not name one.
    fn open_leaf(&self, spec: &OpenProc, vals: &[Val]) -> Option<LocRef> {
        match spec.leaf {
            OpenLeaf::NextStage => {
                let left = self.src.constants.get("left").copied();
                let right = self.src.constants.get("right").copied();
                let sided = spec.side.and_then(|side| vals.get(side)).is_some_and(
                    |value| matches!(value, Val::Int(s) if Some(*s) == left || Some(*s) == right),
                );
                sided.then_some(LocRef::NextStage)
            }
            OpenLeaf::Argument(index) => match vals.get(index) {
                Some(Val::Loc(leaf)) => Some(*leaf),
                Some(Val::Name(name)) => loc_pack_id(name, &self.src.ids).map(LocRef::Id),
                _ => None,
            },
            OpenLeaf::Fixed(name) => loc_pack_id(name, &self.src.ids).map(LocRef::Id),
        }
    }

    /// `~climb_ladder(<dest>, <up>)` on a ladder (no stand): the proc
    /// `p_telejump`s to `<dest>`. A player-relative dest bakes from the
    /// loc tile the way [`landing_tile`] does for `ladders.rs2` — a pure
    /// level change or a cellar `z ± 6400` shift; any horizontal shift
    /// depends on the side the player climbed from and is refused.
    fn climb(&mut self, args: &[Expr], env: &Env) -> Flow {
        if self.stand.is_some() || !self.supported.contains("climb_ladder") {
            return Flow::Refused;
        }
        let [dest, up] = args else {
            return Flow::Refused;
        };
        if !matches!(self.value(up, env), Some(Val::Bool(_))) {
            return Flow::Refused;
        }
        let (to, player_delta) = match self.value(dest, env) {
            Some(Val::Coord(to)) => (to, None),
            Some(Val::Rel(0, dy, 0)) => (
                WorldTile {
                    level: self.at.level + dy,
                    ..self.at
                },
                Some(WorldTile {
                    x: 0,
                    z: 0,
                    level: dy,
                }),
            ),
            Some(Val::Rel(0, 0, dz)) if dz == CELLAR_SHIFT || dz == -CELLAR_SHIFT => (
                WorldTile {
                    z: self.at.z + dz,
                    ..self.at
                },
                Some(WorldTile {
                    x: 0,
                    z: dz,
                    level: 0,
                }),
            ),
            _ => return Flow::Refused,
        };
        Flow::Crossed(Arrival::Climb { to, player_delta }, false)
    }
}

/// A value-returning statement is modelled only when its expression makes
/// no call at all.
fn returned_value_flow(stmt: &Stmt) -> Flow {
    let mut calls = Vec::new();
    stmt.calls(&mut calls);
    if calls.is_empty() {
        Flow::Return
    } else {
        Flow::Refused
    }
}

/// A bare `return` is modelled as a return only when it carries no calls.
fn return_flow(empty: bool) -> Flow {
    if empty {
        Flow::Return
    } else {
        Flow::Refused
    }
}
