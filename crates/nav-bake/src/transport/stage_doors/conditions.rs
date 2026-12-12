//! Pure expression values and the three-valued condition model: what an
//! opener can bind, call, and compare under the "past every threshold"
//! assumption.
use super::super::rs2_syntax::{CmpOp, Expr};
use super::*;

impl Eval<'_> {
    /// A pure expression's value, or `None` for anything with an effect
    /// or an unbound local.
    pub(in crate::transport) fn value(&self, e: &Expr, env: &Env) -> Option<Val> {
        match e {
            Expr::Num(n) => Some(Val::Int(*n)),
            Expr::Str(calls) if calls.iter().all(|c| PURE_OPAQUE.contains(&c.as_str())) => {
                Some(Val::Name(String::new()))
            }
            Expr::Str(_) => None,
            Expr::Word(w) => self.word(w, env),
            Expr::Call(name, args) => self.call_value(name, args, env),
            Expr::Cmp(..)
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::Arithmetic(..)
            | Expr::Other(_) => None,
        }
    }

    pub(in crate::transport) fn word(&self, w: &str, env: &Env) -> Option<Val> {
        if w == "last_useitem" {
            return env.get(w).cloned();
        }
        if let Some(value) = self.literal_word(w) {
            return Some(value);
        }
        if w.starts_with('$') {
            return env.get(w).cloned();
        }
        if let Some(name) = w.strip_prefix('^') {
            return self
                .src
                .constants
                .get(name)
                .copied()
                .map(Val::Int)
                .or_else(|| self.src.coord_constants.get(name).copied().map(Val::Coord));
        }
        if w.starts_with(['%', '~', '@', '.']) {
            return None;
        }
        Some(match coord_literal(w) {
            Some((level, x, z)) => Val::Coord(WorldTile { x, z, level }),
            None => Val::Name(w.to_string()),
        })
    }

    pub(in crate::transport) fn call_value(
        &self,
        name: &str,
        args: &[Expr],
        env: &Env,
    ) -> Option<Val> {
        if self.vertical_handoff && args.is_empty() && matches!(name, "coord" | "loc_coord") {
            return self.literal_word(name);
        }
        let vals: Option<Vec<Val>> = args.iter().map(|a| self.value(a, env)).collect();
        let vals = vals?;
        if let Some(value) = self.axis_call(name, &vals) {
            return Some(value);
        }
        if let Some(value) = coord_call(name, &vals) {
            return Some(value);
        }
        match (name, vals.as_slice()) {
            ("loc_param", [Val::Name(p)]) if p == "next_loc_stage" => {
                Some(Val::Loc(LocRef::NextStage))
            }
            ("lc_param", [Val::Loc(LocRef::Itself), Val::Name(p)]) if p == "next_loc_stage" => {
                Some(Val::Loc(LocRef::NextStage))
            }
            ("~door_open", [_, _]) if self.supported.contains("door_open") => Some(Val::Opaque),
            ("loc_param", [_]) => Some(Val::Opaque),
            _ if PURE_OPAQUE.contains(&name) => Some(Val::Opaque),
            _ => None,
        }
    }

    /// A condition under the "past every threshold" assumption.
    pub(in crate::transport) fn cond(&self, e: &Expr, env: &Env) -> Cond {
        match e {
            Expr::Or(a, b) => {
                let (a, b) = (self.cond(a, env), self.cond(b, env));
                or_decision(a, b)
            }
            Expr::And(a, b) => {
                let (a, b) = (self.cond(a, env), self.cond(b, env));
                and_decision(a, b)
            }
            Expr::Cmp(op, lhs, rhs) => self.compare(*op, lhs, rhs, env),
            _ => Cond::unknown(),
        }
    }

    pub(in crate::transport) fn compare(
        &self,
        op: CmpOp,
        lhs: &Expr,
        rhs: &Expr,
        env: &Env,
    ) -> Cond {
        let Some(rhs_val) = self.value(rhs, env) else {
            return Cond::unknown();
        };
        match lhs {
            Expr::Word(w) if w.starts_with('%') => self.varp_cond(op, w, rhs_val),
            Expr::Word(w) if w == "map_members" => self.members_cond(op, rhs_val),
            Expr::Call(f, args) if f == "stat" => self.stat_cond(op, args, rhs_val),
            Expr::Call(f, args) if f == "inv_getobj" => self.worn_obj_cond(op, args, rhs_val, env),
            Expr::Call(f, args) if f == "inv_total" => self.inv_total_cond(op, args, rhs_val),
            _ => self.plain_cond(op, lhs, rhs_val, env),
        }
    }

    /// Words with a value that does not depend on the environment.
    fn literal_word(&self, w: &str) -> Option<Val> {
        match w {
            "true" => Some(Val::Bool(true)),
            "false" => Some(Val::Bool(false)),
            "coord" => Some(match self.stand {
                Some(stand) => Val::Coord(stand),
                None => Val::Rel(0, 0, 0),
            }),
            "loc_coord" => Some(Val::Coord(self.at)),
            "loc_angle" => Some(Val::Int(self.angle)),
            "loc_type" => Some(Val::Loc(LocRef::Itself)),
            "loc_shape" | "null" => Some(Val::Opaque),
            _ => None,
        }
    }

    /// The modelled axis-check procs, evaluated against this placement.
    fn axis_call(&self, name: &str, vals: &[Val]) -> Option<Val> {
        match (name, vals) {
            ("~check_axis", [Val::Coord(c), Val::Coord(l), Val::Int(angle)])
                if self.supported.contains("check_axis") =>
            {
                Some(Val::Bool(check_axis(*c, *l, *angle)))
            }
            ("~check_axis_locactive", [Val::Coord(c)])
                if self.supported.contains("check_axis_locactive") =>
            {
                Some(Val::Bool(check_axis(*c, self.at, self.angle)))
            }
            _ => None,
        }
    }

    /// A `%varp` comparison: the quest journal's authoritative domain when
    /// the content proves one, else the raw varp minimum.
    fn varp_cond(&self, op: CmpOp, w: &str, rhs_val: Val) -> Cond {
        let (Some(&id), Val::Int(c)) = (self.src.varps.get(&w[1..]), rhs_val) else {
            return Cond::unknown();
        };
        if let Some(gate) = self.quest_gate_cond(op, w, c) {
            return gate;
        }
        let (value, min) = past_threshold(op, c);
        Cond {
            value: Some(value),
            needs: Needs {
                varps: vec![(id, min)],
                ..Needs::default()
            },
        }
    }

    /// The quest gate for an authoritative stage domain, if this signal has
    /// one. A green journal row is canonical only when the authoritative
    /// domain makes completion exact.
    fn quest_gate_cond(&self, op: CmpOp, w: &str, c: i32) -> Option<Cond> {
        let (Some((_, complete)), Some(facts)) = (
            self.src.quest_complete.get(&w[1..]),
            self.src.quest_stage.get(&w[1..]),
        ) else {
            return None;
        };
        let domain = authoritative_stage_domain(*facts, *complete)?;
        Some(self.quest_window_cond(op, w, c, *complete, *facts, domain))
    }

    /// The gate an authoritative domain proves: `Cond::unknown()` when the
    /// comparison has no single safe window on it.
    fn quest_window_cond(
        &self,
        op: CmpOp,
        w: &str,
        c: i32,
        complete: i32,
        facts: QuestStageFacts,
        domain: (i32, i32),
    ) -> Cond {
        let (min, max) = domain;
        let value = if op == CmpOp::Eq && c != 0 {
            true
        } else {
            past_threshold(op, c).0
        };
        let Some(values) = comparison_window(op, value, c, min, max) else {
            return Cond::unknown();
        };
        let quest = &self.src.quest_complete[&w[1..]].0;
        let gate = if facts.colour_authoritative
            && max == complete
            && values.min == Some(complete)
            && values.max == Some(complete)
        {
            api_read::selected::QuestGate::Complete(quest.clone())
        } else {
            api_read::selected::QuestGate::Window(api_read::selected::StageWindow {
                quest: quest.clone(),
                signal: api_read::selected::FactKey::new(&w[1..]),
                values,
            })
        };
        Cond {
            value: Some(value),
            needs: Needs {
                quests: vec![gate],
                ..Needs::default()
            },
        }
    }

    /// A members world: `map_members` reads `^true`.
    fn members_cond(&self, op: CmpOp, rhs_val: Val) -> Cond {
        let (Some(&t), Val::Int(c)) = (self.src.constants.get("true"), rhs_val) else {
            return Cond::unknown();
        };
        let value = match op {
            CmpOp::Eq => c == t,
            CmpOp::Ne => c != t,
            _ => return Cond::unknown(),
        };
        Cond {
            value: Some(value),
            needs: Needs {
                members: true,
                ..Needs::default()
            },
        }
    }

    fn stat_cond(&self, op: CmpOp, args: &[Expr], rhs_val: Val) -> Cond {
        let (Some(skill), Val::Int(c)) = (stat_id(args), rhs_val) else {
            return Cond::unknown();
        };
        let (value, min) = past_threshold(op, c);
        Cond {
            value: Some(value),
            needs: Needs {
                skills: vec![(skill, min)],
                ..Needs::default()
            },
        }
    }

    /// An exact worn-slot test: the obj must be the one its content wear
    /// position puts in that slot.
    fn worn_obj_cond(&self, op: CmpOp, args: &[Expr], rhs_val: Val, env: &Env) -> Cond {
        let [Expr::Word(inv), slot] = args else {
            return Cond::unknown();
        };
        let (Some(Val::Int(slot)), Val::Name(obj)) = (self.value(slot, env), rhs_val) else {
            return Cond::unknown();
        };
        let Some(&obj) = self.src.objs.get(&obj) else {
            return Cond::unknown();
        };
        if inv != "worn" || self.src.worn_slots.get(&obj) != Some(&slot) {
            return Cond::unknown();
        }
        let value = match op {
            CmpOp::Eq => true,
            CmpOp::Ne => false,
            _ => return Cond::unknown(),
        };
        Cond {
            value: Some(value),
            needs: Needs {
                worn: vec![(obj, 1)],
                ..Needs::default()
            },
        }
    }

    fn inv_total_cond(&self, op: CmpOp, args: &[Expr], rhs_val: Val) -> Cond {
        let ([Expr::Word(inv), Expr::Word(obj)], Val::Int(c)) = (args, rhs_val) else {
            return Cond::unknown();
        };
        let Some(&obj) = self.src.objs.get(obj) else {
            return Cond::unknown();
        };
        let (value, min) = past_threshold(op, c);
        let needs = match inv.as_str() {
            "inv" => Needs {
                items: vec![(obj, min)],
                ..Needs::default()
            },
            "worn" if min <= 1 => Needs {
                worn: vec![(obj, min)],
                ..Needs::default()
            },
            _ => return Cond::unknown(),
        };
        Cond {
            value: Some(value),
            needs,
        }
    }

    /// A comparison of two evaluated values.
    fn plain_cond(&self, op: CmpOp, lhs: &Expr, rhs_val: Val, env: &Env) -> Cond {
        let Some(lhs_val) = self.value(lhs, env) else {
            return Cond::unknown();
        };
        match (lhs_val, rhs_val) {
            (Val::Int(a), Val::Int(b)) => int_cond(op, a, b),
            (Val::Bool(a), Val::Bool(b)) => eq_cond(op, a, b),
            (Val::Bool(a), Val::Int(b)) | (Val::Int(b), Val::Bool(a)) => {
                bool_int_cond(op, a, b, &self.src.constants)
            }
            (Val::Coord(a), Val::Coord(b)) => eq_cond(op, a, b),
            (Val::Name(a), Val::Name(b)) => eq_cond(op, a, b),
            _ => Cond::unknown(),
        }
    }
}

/// Compare a boolean expression against `^true` or `^false` from `engine.constant`.
fn bool_int_cond(op: CmpOp, a: bool, b: i32, constants: &HashMap<String, i32>) -> Cond {
    let (Some(&t), Some(&f)) = (constants.get("true"), constants.get("false")) else {
        return Cond::unknown();
    };
    if t == f {
        return Cond::unknown();
    }
    if b == t {
        eq_cond(op, a, true)
    } else if b == f {
        eq_cond(op, a, false)
    } else {
        Cond::unknown()
    }
}

/// An integer comparison over all six operators.
fn int_cond(op: CmpOp, a: i32, b: i32) -> Cond {
    match op {
        CmpOp::Eq => Cond::known(a == b),
        CmpOp::Ne => Cond::known(a != b),
        CmpOp::Lt => Cond::known(a < b),
        CmpOp::Le => Cond::known(a <= b),
        CmpOp::Gt => Cond::known(a > b),
        CmpOp::Ge => Cond::known(a >= b),
    }
}

/// An equality-only comparison: any operator other than `Eq`/`Ne` stays
/// unknown.
fn eq_cond<T: PartialEq>(op: CmpOp, a: T, b: T) -> Cond {
    match op {
        CmpOp::Eq => Cond::known(a == b),
        CmpOp::Ne => Cond::known(a != b),
        _ => Cond::unknown(),
    }
}

/// The coordinate-valued calls: absolute and relative coordinate reads and
/// moves.
fn coord_call(name: &str, vals: &[Val]) -> Option<Val> {
    match (name, vals) {
        ("coordx", [Val::Coord(c)]) => Some(Val::Int(c.x)),
        ("coordz", [Val::Coord(c)]) => Some(Val::Int(c.z)),
        ("coordy", [Val::Coord(c)]) => Some(Val::Int(c.level)),
        ("movecoord", [Val::Coord(c), Val::Int(dx), Val::Int(dy), Val::Int(dz)]) => {
            Some(Val::Coord(WorldTile {
                x: c.x + dx,
                z: c.z + dz,
                level: c.level + dy,
            }))
        }
        ("movecoord", [Val::Rel(x, y, z), Val::Int(dx), Val::Int(dy), Val::Int(dz)]) => {
            Some(Val::Rel(x + dx, y + dy, z + dz))
        }
        _ => None,
    }
}

/// Either true disjunct decides; the cheaper proof is kept.
fn or_decision(a: Cond, b: Cond) -> Cond {
    match (a.value, b.value) {
        (Some(true), Some(true)) => cheaper(a, b),
        (Some(true), _) => a,
        (_, Some(true)) => b,
        (Some(false), Some(false)) => both(false, a, b),
        _ => Cond::unknown(),
    }
}

/// Either false conjunct decides; the cheaper proof is kept.
fn and_decision(a: Cond, b: Cond) -> Cond {
    match (a.value, b.value) {
        (Some(false), Some(false)) => cheaper(a, b),
        (Some(false), _) => a,
        (_, Some(false)) => b,
        (Some(true), Some(true)) => both(true, a, b),
        _ => Cond::unknown(),
    }
}
