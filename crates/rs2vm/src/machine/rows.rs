use super::execute::{
    engine, known, pop, pop_args, pop_array, pop_text, unsupported, Exec, ExecResult, Step,
};
use super::transfers::world_end;
use super::*;
use crate::program::ConfigValue;
use crate::world::{LocInfo, Tri};
use crate::{Coord, LocTypeId};

mod command;
mod layout;
mod npc;
mod number;

impl Exec<'_, '_> {
    pub(super) fn command(
        &mut self,
        st: &mut State,
        opcode: &str,
        operand: i32,
    ) -> ExecResult<Step> {
        let Some(row) = crate::commands::lookup(opcode) else {
            return Err(
                unsupported(st.at, "opcode is outside the closed command inventory").into(),
            );
        };
        let name = row.name;
        if operand != 0
            && !matches!(
                name,
                "loc_coord" | "loc_type" | "loc_category" | "loc_findnext"
            )
        {
            return Err(unsupported(st.at, "unsupported secondary command").into());
        }
        self.command_family(st, name, usize::from(operand != 0))
    }
    pub(super) fn required(&self, st: &State, v: Value) -> Result<i32, End> {
        known(st, &self.arena, v).ok_or_else(|| unsupported(st.at, "operand is not known"))
    }
    pub(super) fn not_null(&self, st: &State, v: Value) -> Result<i32, End> {
        let n = self.required(st, v)?;
        if n == -1 {
            Err(engine(st.at, "null operand"))
        } else {
            Ok(n)
        }
    }
    pub(super) fn positive(&self, st: &State, v: Value, nonzero: bool) -> Result<i32, End> {
        let n = self.required(st, v)?;
        if n < i32::from(nonzero) {
            Err(engine(st.at, "operand is below its minimum"))
        } else {
            Ok(n)
        }
    }
    fn inventory_was_mutated(&self, st: &State, inv: i32) -> bool {
        st.effects.iter().any(|record| {
            matches!(
                &record.effect,
                Effect::Inv { args } if known(st, &self.arena, args[0]) == Some(inv)
            )
        })
    }
    pub(super) fn position(&mut self, st: &State) -> ExecResult<Value> {
        Ok(match st.player {
            PlayerPos::Tile(c) => Value::Known(c.0),
            PlayerPos::Near(site) => Value::Opaque(site),
            PlayerPos::Unknown(v) => v,
            PlayerPos::Rel { dx, dlevel, dz } => {
                let base = self.atom(Atom {
                    kind: AtomKind::Stand,
                    epoch: 0,
                    nth: 0,
                    site: Site::default(),
                    class: CondClass::Input,
                    bounds: (i32::MIN, i32::MAX),
                })?;
                if dx == 0 && dlevel == 0 && dz == 0 {
                    base
                } else {
                    let Value::Sym(of) = base else {
                        return Err(unsupported(st.at, "stand expression missing").into());
                    };
                    self.expr(Expr::CoordPlus { of, dx, dlevel, dz }, st.at)?
                }
            }
        })
    }
    fn cosmetic(&mut self, st: &mut State, name: &'static str) -> ExecResult<()> {
        let sig = self
            .machine
            .program
            .signatures
            .get(name)
            .copied()
            .ok_or_else(|| unsupported(st.at, "missing cosmetic command signature"))?;
        let Some(expected) = cosmetic_inputs(name) else {
            return Err(unsupported(st.at, "unsupported cosmetic command").into());
        };
        if (sig.int_in, sig.string_in) != expected {
            return Err(unsupported(st.at, "cosmetic signature mismatch").into());
        }
        let args = pop_args(st, sig.int_in)?;
        for _ in 0..sig.string_in {
            pop_text(st)?;
        }
        self.cosmetic_validate(st, name, &args)?;
        if sig.int_out != 0 || sig.string_out != 0 {
            return Err(unsupported(st.at, "cosmetic signature has outputs").into());
        }
        self.effect(st, Effect::Cosmetic { command: name })
    }
    fn cosmetic_validate(&mut self, st: &mut State, name: &str, args: &[Value]) -> ExecResult<()> {
        match name {
            "facesquare" | "cam_lookat" | "cam_moveto" => self.validate_coord(st, args[0])?,
            "hint_coord" => self.validate_coord(st, args[1])?,
            "spotanim_map" => {
                self.not_null(st, args[0])?;
                self.validate_coord(st, args[1])?;
            }
            "projanim_map" => {
                self.not_null(st, args[2])?;
                self.validate_coord(st, args[0])?;
                self.validate_coord(st, args[1])?;
            }
            "if_settext" | "if_setanim" => {
                self.not_null(st, args[0])?;
            }
            _ => self.cosmetic_validate_rest(st, name, args)?,
        }
        Ok(())
    }
    fn cosmetic_validate_rest(
        &mut self,
        st: &mut State,
        name: &str,
        args: &[Value],
    ) -> ExecResult<()> {
        match name {
            "if_setnpchead" => {
                self.not_null(st, args[0])?;
                self.npc_type_proof(st, args[1])?;
            }
            "p_locmerge" => {
                self.active_loc(st, 0)?;
                self.validate_coord(st, args[2])?;
                self.validate_coord(st, args[3])?;
            }
            "sound_synth" => {
                self.not_null(st, args[0])?;
            }
            "anim" | "cam_reset" | "hint_stop" | "if_openoverlay" => {}
            _ => return Err(unsupported(st.at, "unimplemented cosmetic command").into()),
        }
        Ok(())
    }
    fn active_loc(&self, st: &State, slot: usize) -> Result<LocObj, End> {
        st.active_loc[slot].ok_or_else(|| engine(st.at, "no active loc"))
    }
    fn loc(&mut self, st: &mut State, name: &str, slot: usize) -> ExecResult<Step> {
        match name {
            "loc_add" => self.loc_add_command(st, slot),
            "loc_change" => self.loc_change_command(st, slot),
            "loc_del" => self.loc_del_command(st, slot),
            "loc_findallzone" => self.loc_zone_command(st),
            "loc_findnext" => self.loc_findnext_command(st, slot),
            "lc_param" => {
                let args = pop_array::<2>(st)?;
                let ty = LocTypeId(self.not_null(st, args[0])?);
                let id = self.not_null(st, args[1])?;
                self.loc_param(st, ty, id)?;
                Ok(Step::Next)
            }
            _ => self.loc_read_command(st, name, slot),
        }
    }
    /// LocOps.ts:18-77. Every mutation uses the same path-local ordered overlay.
    fn loc_add_command(&mut self, st: &mut State, slot: usize) -> ExecResult<Step> {
        let args = pop_array::<5>(st)?;
        let tile = Coord(self.required(st, args[0])?);
        let ty = LocTypeId(self.not_null(st, args[1])?);
        let angle = self.required(st, args[2])?;
        let shape = self.required(st, args[3])?;
        let duration = self.required(st, args[4])?;
        if !(0..4).contains(&angle) || !(0..23).contains(&shape) {
            return Err(engine(st.at, "invalid loc shape or angle").into());
        }
        let obj = self.overlay(st, |world, w, budget| {
            world.loc_add_bounded(
                w,
                tile,
                LocInfo {
                    ty,
                    shape: shape as u8,
                    angle: angle as u8,
                },
                duration,
                budget,
            )
        })?;
        st.active_loc[slot] = Some(obj);
        self.effect(
            st,
            Effect::Loc {
                kind: LocKind::Add,
                obj,
                ty,
                tile,
                shape: shape as u8,
                angle: angle as u8,
                duration,
            },
        )?;
        Ok(Step::Next)
    }
    fn loc_change_command(&mut self, st: &mut State, slot: usize) -> ExecResult<Step> {
        let args = pop_array::<2>(st)?;
        let ty = LocTypeId(self.not_null(st, args[0])?);
        let duration = self.required(st, args[1])?;
        let obj = self.active_loc(st, slot)?;
        let (info, tile) = self.overlay(st, |world, w, budget| {
            world.loc_change_bounded(w, obj, ty, duration, budget)
        })?;
        self.effect(
            st,
            Effect::Loc {
                kind: LocKind::Change,
                obj,
                ty,
                tile,
                shape: info.shape,
                angle: info.angle,
                duration,
            },
        )?;
        Ok(Step::Next)
    }
    fn loc_del_command(&mut self, st: &mut State, slot: usize) -> ExecResult<Step> {
        let v = pop(st)?;
        let duration = self.positive(st, v, true)?;
        let obj = self.active_loc(st, slot)?;
        let (info, tile) = self.overlay(st, |world, w, budget| {
            world.loc_del_bounded(w, obj, duration, budget)
        })?;
        self.effect(
            st,
            Effect::Loc {
                kind: LocKind::Del,
                obj,
                ty: info.ty,
                tile,
                shape: info.shape,
                angle: info.angle,
                duration,
            },
        )?;
        Ok(Step::Next)
    }
    fn loc_zone_command(&mut self, st: &mut State) -> ExecResult<Step> {
        let value = pop(st)?;
        let tile = Coord(self.required(st, value)?);
        self.validate_coord(st, value)?;
        let zone = ZoneKey::of(tile);
        let items = self.overlay(st, |world, w, budget| {
            world.zone_iter_bounded(w, zone, budget)
        })?;
        st.loc_iter = Some(LocIter {
            zone,
            stamp: st.world.stamp(zone),
            items,
            next: 0,
            age: IterAge::Fresh,
        });
        Ok(Step::Next)
    }
    /// LocOps.ts:102-112 and ScriptIterators.ts:329-343. Failed iteration leaves the slot.
    fn loc_findnext_command(&mut self, st: &mut State, slot: usize) -> ExecResult<Step> {
        let found = match &st.loc_iter {
            Some(iter) if iter.stamp == st.world.stamp(iter.zone) => {
                iter.items.get(iter.next).copied()
            }
            Some(_) => return Err(unsupported(st.at, "loc list changed during iteration").into()),
            None => None,
        };
        let item = found;
        if item.is_none() {
            self.push(st, Value::Known(0))?;
            return Ok(Step::Next);
        }
        let age = st.loc_iter.as_ref().map_or(IterAge::Fresh, |iter| iter.age);
        if age == IterAge::Stale {
            return Err(engine(st.at, "old loc iterator").into());
        }
        if age == IterAge::MaybeStale {
            return self.loc_findnext_aged(st, slot, item);
        }
        if let Some(iter) = &mut st.loc_iter {
            iter.next += 1;
        }
        st.active_loc[slot] = item;
        self.push(st, Value::Known(1))?;
        Ok(Step::Next)
    }
    fn loc_findnext_aged(
        &mut self,
        st: &mut State,
        slot: usize,
        item: Option<LocObj>,
    ) -> ExecResult<Step> {
        let live = self.observe(
            st,
            AtomKind::Live("loc_iterator_suspended"),
            CondClass::Live,
            (0, 1),
            true,
        )?;
        let mut children = self.split(
            st,
            Pred::Cmp {
                lhs: live,
                op: CmpOp::Eq,
                rhs: Value::Known(1),
            },
        )?;
        for child in &mut children {
            if pop(child)? == Value::Known(1) {
                child.forced_end = Some(engine(st.at, "old loc iterator"));
            } else {
                if let Some(iter) = &mut child.loc_iter {
                    iter.age = IterAge::Fresh;
                    iter.next += 1;
                }
                child.active_loc[slot] = item;
                self.push(child, Value::Known(1))?;
            }
        }
        Ok(Step::Split(children))
    }
    fn loc_read_command(&mut self, st: &mut State, name: &str, slot: usize) -> ExecResult<Step> {
        let obj = self.active_loc(st, slot)?;
        let (info, _) = st
            .world
            .read(self.machine.world, obj)
            .map_err(|e| world_end(st.at, e))?;
        st.world_reads_after_suspend += u32::from(st.epoch > 0);
        match name {
            "loc_coord" | "loc_category" => self.loc_detail_push(st, name, obj, info.ty)?,
            "loc_type" => self.push(st, Value::Known(info.ty.0))?,
            "loc_angle" => self.push(st, Value::Known(i32::from(info.angle)))?,
            "loc_shape" => self.push(st, Value::Known(i32::from(info.shape)))?,
            "loc_name" => self.push_text(st, Text::Unknown(st.at))?,
            "loc_param" => {
                let value = pop(st)?;
                let id = self.not_null(st, value)?;
                self.loc_param(st, info.ty, id)?;
            }
            _ => return Err(unsupported(st.at, "unsupported loc operation").into()),
        }
        Ok(Step::Next)
    }
    fn loc_detail_push(
        &mut self,
        st: &mut State,
        name: &str,
        obj: LocObj,
        ty: LocTypeId,
    ) -> ExecResult<()> {
        if name == "loc_coord" {
            let c = st
                .world
                .tile(self.machine.world, obj)
                .map_err(|e| world_end(st.at, e))?;
            self.push(st, Value::Known(c.0))
        } else {
            let cfg = self
                .machine
                .program
                .packs
                .locs
                .get(&ty)
                .ok_or_else(|| engine(st.at, "invalid loc type"))?;
            self.push(st, Value::Known(cfg.category.unwrap_or(-1)))
        }
    }
    fn loc_param(&mut self, st: &mut State, ty: LocTypeId, id: i32) -> ExecResult<()> {
        let param = self
            .machine
            .program
            .packs
            .params
            .get(&id)
            .ok_or_else(|| engine(st.at, "invalid param"))?;
        let loc = self
            .machine
            .program
            .packs
            .locs
            .get(&ty)
            .ok_or_else(|| engine(st.at, "invalid loc type"))?;
        if param.string {
            let source = match loc.params.get(&id) {
                Some(ConfigValue::Text(s)) => s,
                _ => &param.string_default,
            };
            self.charge(source.len(), st.at)?;
            self.push_text(st, Text::Lit(source.clone()))?;
        } else {
            let value = match loc.params.get(&id) {
                Some(ConfigValue::Int(n)) => *n,
                _ => param.int_default,
            };
            self.push(st, Value::Known(value))?;
        }
        Ok(())
    }
}
fn cosmetic_inputs(name: &str) -> Option<(usize, usize)> {
    match name {
        "anim" | "if_setanim" | "if_setnpchead" => Some((2, 0)),
        "facesquare" | "if_openoverlay" => Some((1, 0)),
        "sound_synth" | "hint_coord" => Some((3, 0)),
        "cam_lookat" | "cam_moveto" | "spotanim_map" | "p_locmerge" => Some((4, 0)),
        "projanim_map" => Some((9, 0)),
        "if_settext" => Some((1, 1)),
        "cam_reset" | "hint_stop" => Some((0, 0)),
        _ => None,
    }
}
