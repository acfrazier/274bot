use super::*;
use crate::commands::{js_arith, ArithOp};
use crate::Coord;

fn arith_op(name: &str) -> ArithOp {
    match name {
        "add" => ArithOp::Add,
        "sub" => ArithOp::Sub,
        "multiply" => ArithOp::Multiply,
        "divide" => ArithOp::Divide,
        _ => ArithOp::Modulo,
    }
}

impl Exec<'_, '_> {
    pub(super) fn number(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        match name {
            "add" | "sub" | "multiply" | "divide" | "modulo" => self.number_arithmetic(st, name),
            "testbit" | "clearbit" => self.number_single_bit(st, name),
            "getbit_range" | "clearbit_range" | "setbit_range_toint" => {
                self.number_bit_range(st, name)
            }
            "movecoord" => self.number_movecoord(st),
            "coordx" | "coordz" => self.number_coord_part(st, name),
            "distance" => self.number_distance(st),
            "map_findsquare" => self.number_findsquare(st),
            _ => Err(unsupported(st.at, "unsupported number row").into()),
        }
    }
    fn number_arithmetic(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        let args = pop_array::<2>(st)?;
        let a = known(st, &self.arena, args[0]);
        let b = known(st, &self.arena, args[1]);
        let value = if let (Some(a), Some(b)) = (a, b) {
            Value::Known(js_arith(arith_op(name), a, b))
        } else {
            let term = match (name, args[0], args[1], a, b) {
                ("add", Value::Sym(of), _, _, Some(c)) => Some((of, c)),
                ("add", _, Value::Sym(of), Some(c), _) => Some((of, c)),
                ("sub", Value::Sym(of), _, _, Some(c)) => Some((of, c.wrapping_neg())),
                _ => None,
            };
            match term {
                Some((of, 0)) => Value::Sym(of),
                Some((of, c)) => self.expr(Expr::AddConst { of, c }, st.at)?,
                None => Value::Opaque(st.at),
            }
        };
        self.push(st, value)?;
        Ok(Step::Next)
    }
    fn number_single_bit(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        let args = pop_array::<2>(st)?;
        let bit = self.required(st, args[1])? as u32 & 31;
        let value = if name == "testbit" {
            self.bits(st, args[0], bit as u8, bit as u8)?
        } else {
            self.with_bits(st, args[0], bit as u8, bit as u8, Value::Known(0))?
        };
        self.push(st, value)?;
        Ok(Step::Next)
    }
    fn number_bit_range(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        let args = pop_args(st, if name == "setbit_range_toint" { 4 } else { 3 })?;
        let n = args.len();
        let lo = self.required(st, args[n - 2])?;
        let hi = self.required(st, args[n - 1])?;
        if !(0..32).contains(&lo) || hi < lo || hi > 31 {
            return Err(unsupported(st.at, "unmodelled bit range").into());
        }
        let value = match name {
            "getbit_range" => self.bits(st, args[0], lo as u8, hi as u8)?,
            "clearbit_range" => self.with_bits(st, args[0], lo as u8, hi as u8, Value::Known(0))?,
            _ => self.setbit_range_value(st, &args, lo, hi)?,
        };
        self.push(st, value)?;
        Ok(Step::Next)
    }
    fn setbit_range_value(
        &mut self,
        st: &mut State,
        args: &[Value],
        lo: i32,
        hi: i32,
    ) -> ExecResult<Value> {
        let mask = domains::mask(lo as u8, hi as u8);
        let to = match known(st, &self.arena, args[1]) {
            Some(v) if v > (mask as i32) => Value::Known(mask as i32),
            _ => args[1],
        };
        if let (Some(old), Some(to)) = (known(st, &self.arena, args[0]), known(st, &self.arena, to))
        {
            return Ok(Value::Known(
                ((old as u32 & !(mask << lo)) | ((to as u32) << lo)) as i32,
            ));
        }
        self.with_bits(st, args[0], lo as u8, hi as u8, to)
    }
    fn number_movecoord(&mut self, st: &mut State) -> ExecResult<Step> {
        let args = pop_array::<4>(st)?;
        self.validate_coord(st, args[0])?;
        let offsets = [
            self.required(st, args[1])?,
            self.required(st, args[2])?,
            self.required(st, args[3])?,
        ];
        let value = self.movecoord_value(st, args[0], offsets)?;
        self.push(st, value)?;
        Ok(Step::Next)
    }
    fn movecoord_value(
        &mut self,
        st: &mut State,
        base: Value,
        offsets: [i32; 3],
    ) -> ExecResult<Value> {
        let [dx, dlevel, dz] = offsets;
        if let Some(c) = known(st, &self.arena, base) {
            return Ok(Value::Known(Coord(c).offset(dx, dlevel, dz).0));
        }
        let Value::Sym(of) = base else {
            return Ok(Value::Opaque(st.at));
        };
        let expr = match self.arena.expr(of) {
            Some(Expr::CoordPlus {
                of,
                dx: x,
                dlevel: y,
                dz: z,
            }) => Expr::CoordPlus {
                of: *of,
                dx: x.wrapping_add(dx),
                dlevel: y.wrapping_add(dlevel),
                dz: z.wrapping_add(dz),
            },
            _ => Expr::CoordPlus { of, dx, dlevel, dz },
        };
        Ok(self.expr(expr, st.at)?)
    }
    fn number_coord_part(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        let value = pop(st)?;
        self.validate_coord(st, value)?;
        let axis = if name == "coordx" { Axis::X } else { Axis::Z };
        let value = if let Some(c) = known(st, &self.arena, value) {
            Value::Known(if axis == Axis::X {
                Coord(c).x()
            } else {
                Coord(c).z()
            })
        } else if let Value::Sym(of) = value {
            self.expr(Expr::CoordPart { of, axis }, st.at)?
        } else {
            Value::Opaque(st.at)
        };
        self.push(st, value)?;
        Ok(Step::Next)
    }
    fn number_distance(&mut self, st: &mut State) -> ExecResult<Step> {
        let args = pop_array::<2>(st)?;
        self.validate_coord(st, args[0])?;
        self.validate_coord(st, args[1])?;
        let value = if let (Some(a), Some(b)) = (
            known(st, &self.arena, args[0]),
            known(st, &self.arena, args[1]),
        ) {
            Value::Known(
                (Coord(a).x() - Coord(b).x())
                    .abs()
                    .max((Coord(a).z() - Coord(b).z()).abs()),
            )
        } else {
            Value::Opaque(st.at)
        };
        self.push(st, value)?;
        Ok(Step::Next)
    }
    fn number_findsquare(&mut self, st: &mut State) -> ExecResult<Step> {
        let args = pop_array::<4>(st)?;
        self.validate_coord(st, args[0])?;
        self.positive(st, args[1], false)?;
        self.positive(st, args[2], false)?;
        let kind = self.required(st, args[3])?;
        if !(0..3).contains(&kind) {
            return Err(engine(st.at, "invalid find-square type").into());
        }
        if !self.arena.near.contains(&st.at) {
            if let Some((additional, bytes)) = super::super::execute::growth(&self.arena.near, 1) {
                self.charge(bytes, st.at)?;
                self.arena.near.reserve_exact(additional);
            }
            self.arena.near.push(st.at);
        }
        self.push(st, Value::Opaque(st.at))?;
        Ok(Step::Next)
    }
}
