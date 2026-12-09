//! Deterministic expression evaluation for the forced-walk interpreter:
//! the value and condition readers shared by motion, entrances and obstacles.
use super::super::super::rs2_syntax::ArithmeticOp;
use super::gates::tool_needs;
use super::motion::Motion;
use super::*;

impl Motion<'_> {
    pub(super) fn value(&mut self, expr: &Expr, env: &Env) -> Option<Val> {
        if self.entrance.is_some() {
            if let Some(value) = self.entrance_value(expr, env) {
                return value;
            }
        }
        match expr {
            Expr::Arithmetic(op, a, b) => self.arithmetic_value(*op, a, b, env),
            Expr::Word(name) => self.word_value(expr, name, env),
            Expr::Call(name, args) => self.call_value(expr, name, args, env),
            _ => self.base.value(expr, env),
        }
    }

    fn arithmetic_value(&mut self, op: ArithmeticOp, a: &Expr, b: &Expr, env: &Env) -> Option<Val> {
        let (Val::Int(a), Val::Int(b)) = (self.value(a, env)?, self.value(b, env)?) else {
            return None;
        };
        let value = match op {
            ArithmeticOp::Add => a.checked_add(b),
            ArithmeticOp::Subtract => a.checked_sub(b),
            ArithmeticOp::Multiply => a.checked_mul(b),
            ArithmeticOp::Divide => a.checked_div(b),
            ArithmeticOp::Modulo => a.checked_rem(b),
        }?;
        Some(Val::Int(value))
    }

    fn word_value(&mut self, expr: &Expr, name: &str, env: &Env) -> Option<Val> {
        if name == "coord" {
            return Some(Val::Coord(self.here));
        }
        if name == "loc_shape" {
            return Some(Val::Int(self.shape));
        }
        if name == "null" {
            return Some(Val::Name("null".to_owned()));
        }
        if name == "loc_type" {
            return (!self.loc_modified).then_some(Val::Loc(LocRef::Itself));
        }
        if name.starts_with('~') && self.selectors.contains_key(&name[1..]) {
            return self.select_tool(&name[1..]);
        }
        self.base.value(expr, env)
    }

    fn call_value(&mut self, expr: &Expr, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        if args.is_empty()
            && matches!(
                name,
                "coord" | "loc_coord" | "loc_angle" | "loc_shape" | "loc_type"
            )
        {
            return self.loc_read(name);
        }
        if name.starts_with('~') && self.selectors.contains_key(&name[1..]) {
            return self.selector_call(name, args);
        }
        if name == "loc_param" && !self.loc_modified {
            return self.loc_param_value(args);
        }
        match name {
            "calc" => self.calc_value(args, env),
            "multiply" | "add" | "sub" | "divide" | "mod" | "modulo" | "min" | "max" => {
                self.binary_call(name, args, env)
            }
            "movecoord" => self.movecoord_value(args, env),
            "coordx" | "coordy" | "coordz" => self.coord_component(name, args, env),
            "~check_axis" => self.check_axis_value(args, env),
            "~check_axis_locactive" => self.check_axis_locactive_value(args, env),
            _ => self.base.value(expr, env),
        }
    }

    fn loc_read(&self, name: &str) -> Option<Val> {
        match name {
            "coord" => Some(Val::Coord(self.here)),
            "loc_coord" => Some(Val::Coord(self.base.at)),
            "loc_angle" => Some(Val::Int(self.base.angle)),
            "loc_shape" => Some(Val::Int(self.shape)),
            _ => (!self.loc_modified).then_some(Val::Loc(LocRef::Itself)),
        }
    }

    fn selector_call(&mut self, name: &str, args: &[Expr]) -> Option<Val> {
        if !args.is_empty() {
            return None;
        }
        self.select_tool(&name[1..])
    }

    fn calc_value(&mut self, args: &[Expr], env: &Env) -> Option<Val> {
        let [value] = args else {
            return None;
        };
        self.value(value, env)
    }

    fn binary_call(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        let [a, b] = args else {
            return None;
        };
        let (Val::Int(a), Val::Int(b)) = (self.value(a, env)?, self.value(b, env)?) else {
            return None;
        };
        let value = match name {
            "multiply" => a.checked_mul(b),
            "add" => a.checked_add(b),
            "sub" => a.checked_sub(b),
            "divide" => a.checked_div(b),
            "mod" | "modulo" => a.checked_rem(b),
            "min" => Some(a.min(b)),
            _ => Some(a.max(b)),
        }?;
        Some(Val::Int(value))
    }

    fn movecoord_value(&mut self, args: &[Expr], env: &Env) -> Option<Val> {
        let [coord, dx, dy, dz] = args else {
            return None;
        };
        let (Val::Coord(coord), Val::Int(dx), Val::Int(dy), Val::Int(dz)) = (
            self.value(coord, env)?,
            self.value(dx, env)?,
            self.value(dy, env)?,
            self.value(dz, env)?,
        ) else {
            return None;
        };
        Some(Val::Coord(WorldTile {
            x: coord.x.checked_add(dx)?,
            z: coord.z.checked_add(dz)?,
            level: coord.level.checked_add(dy)?,
        }))
    }

    fn coord_component(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        let [coord] = args else {
            return None;
        };
        let Val::Coord(coord) = self.value(coord, env)? else {
            return None;
        };
        Some(Val::Int(match name {
            "coordx" => coord.x,
            "coordy" => coord.level,
            _ => coord.z,
        }))
    }

    fn loc_param_value(&self, args: &[Expr]) -> Option<Val> {
        let [Expr::Word(param)] = args else {
            return None;
        };
        self.facts.params.get(param)?.clone()
    }

    fn check_axis_value(&mut self, args: &[Expr], env: &Env) -> Option<Val> {
        if !self.base.supported.contains("check_axis") {
            return None;
        }
        let [coord, loc, angle] = args else {
            return None;
        };
        let (Val::Coord(coord), Val::Coord(loc), Val::Int(angle)) = (
            self.value(coord, env)?,
            self.value(loc, env)?,
            self.value(angle, env)?,
        ) else {
            return None;
        };
        Some(Val::Bool(check_axis(coord, loc, angle)))
    }

    fn check_axis_locactive_value(&mut self, args: &[Expr], env: &Env) -> Option<Val> {
        if !self.base.supported.contains("check_axis_locactive") {
            return None;
        }
        let [coord] = args else {
            return None;
        };
        let Val::Coord(coord) = self.value(coord, env)? else {
            return None;
        };
        Some(Val::Bool(check_axis(coord, self.base.at, self.base.angle)))
    }

    pub(super) fn condition(&mut self, expr: &Expr, env: &Env) -> Cond {
        match expr {
            Expr::Or(a, b) | Expr::And(a, b) => {
                let (a, b) = (self.condition(a, env), self.condition(b, env));
                combine_cond(matches!(expr, Expr::Or(..)), a, b)
            }
            Expr::Cmp(op, lhs, rhs) => self.cmp_condition(*op, lhs, rhs, env),
            _ => match self.value(expr, env) {
                Some(Val::Bool(value)) => Cond::known(value),
                _ => Cond::unknown(),
            },
        }
    }
}

fn combine_cond(is_or: bool, a: Cond, b: Cond) -> Cond {
    if is_or {
        or_combine(a, b)
    } else {
        and_combine(a, b)
    }
}

fn or_combine(a: Cond, b: Cond) -> Cond {
    match (a.value, b.value) {
        (Some(true), Some(true)) => cheaper(a, b),
        (Some(true), _) => a,
        (_, Some(true)) => b,
        (Some(false), Some(false)) => both(false, a, b),
        _ => Cond::unknown(),
    }
}

fn and_combine(a: Cond, b: Cond) -> Cond {
    match (a.value, b.value) {
        (Some(false), Some(false)) => cheaper(a, b),
        (Some(false), _) => a,
        (_, Some(false)) => b,
        (Some(true), Some(true)) => both(true, a, b),
        _ => Cond::unknown(),
    }
}

impl Motion<'_> {
    fn cmp_condition(&mut self, op: CmpOp, lhs: &Expr, rhs: &Expr, env: &Env) -> Cond {
        if self.entrance.is_some() {
            if let Some(condition) = self.entrance_compare(op, lhs, rhs, env) {
                return condition;
            }
        }
        let Some(right) = self.value(rhs, env) else {
            return Cond::unknown();
        };
        let rewritten = match &right {
            Val::Int(number) => Some(Expr::Num(*number)),
            Val::Name(name) => Some(Expr::Word(name.clone())),
            _ => None,
        };
        if is_gate_lhs(lhs) {
            return rewritten
                .map_or_else(Cond::unknown, |rhs| self.base.compare(op, lhs, &rhs, env));
        }
        let Some(left) = self.value(lhs, env) else {
            return Cond::unknown();
        };
        self.cmp_values(op, &left, &right)
    }

    fn cmp_values(&mut self, op: CmpOp, left: &Val, right: &Val) -> Cond {
        if let Some(value) = self.int_cmp(op, left, right) {
            return Cond::known(value);
        }
        if let Some(condition) = self.tool_null_cmp(op, left, right) {
            return condition;
        }
        if let Some(value) = self.simple_cmp(op, left, right) {
            return match value {
                CmpResult::Unknown => Cond::unknown(),
                CmpResult::Value(value) => Cond::known(value),
            };
        }
        self.loc_cmp(op, left, right)
    }

    fn int_cmp(&self, op: CmpOp, left: &Val, right: &Val) -> Option<bool> {
        let (Val::Int(a), Val::Int(b)) = (left, right) else {
            return None;
        };
        Some(match op {
            CmpOp::Eq => a == b,
            CmpOp::Ne => a != b,
            CmpOp::Lt => a < b,
            CmpOp::Le => a <= b,
            CmpOp::Gt => a > b,
            CmpOp::Ge => a >= b,
        })
    }

    fn tool_null_cmp(&mut self, op: CmpOp, left: &Val, right: &Val) -> Option<Cond> {
        let ((Val::Tool, Val::Name(name)) | (Val::Name(name), Val::Tool)) = (left, right) else {
            return None;
        };
        if name != "null" {
            return None;
        }
        let value = match op {
            CmpOp::Eq => false,
            CmpOp::Ne => true,
            _ => return Some(Cond::unknown()),
        };
        let Some((_, tool)) = self.tool else {
            return Some(Cond::unknown());
        };
        Some(Cond {
            value: Some(value),
            needs: tool_needs(tool),
        })
    }

    fn simple_cmp(&self, op: CmpOp, left: &Val, right: &Val) -> Option<CmpResult> {
        match (left, right) {
            (Val::Coord(a), Val::Coord(b)) => Some(Self::cmp_result(op, a == b)),
            (Val::Bool(a), Val::Bool(b)) => Some(Self::cmp_result(op, *a == *b)),
            (Val::Name(a), Val::Name(b)) => Some(Self::cmp_result(op, a == b)),
            _ => None,
        }
    }

    fn cmp_result(op: CmpOp, eq: bool) -> CmpResult {
        match op {
            CmpOp::Eq => CmpResult::Value(eq),
            CmpOp::Ne => CmpResult::Value(!eq),
            _ => CmpResult::Unknown,
        }
    }

    fn loc_cmp(&mut self, op: CmpOp, left: &Val, right: &Val) -> Cond {
        let ((Val::Loc(LocRef::Itself), Val::Name(name))
        | (Val::Name(name), Val::Loc(LocRef::Itself))) = (left, right)
        else {
            return Cond::unknown();
        };
        let Some(&id) = self.base.src.ids.get(name) else {
            return Cond::unknown();
        };
        match op {
            CmpOp::Eq => Cond::known(self.loc_id == id),
            CmpOp::Ne => Cond::known(self.loc_id != id),
            _ => Cond::unknown(),
        }
    }
}

fn is_gate_lhs(lhs: &Expr) -> bool {
    matches!(lhs, Expr::Word(name) if name.starts_with('%') || name == "map_members")
        || matches!(lhs, Expr::Call(name, _) if matches!(name.as_str(), "stat" | "inv_total" | "inv_getobj"))
}

enum CmpResult {
    Value(bool),
    Unknown,
}
