use super::super::execute::{engine, known, pop, pop_text, Exec, ExecResult};
use super::*;

impl Exec<'_, '_> {
    pub(super) fn var_push(&mut self, st: &mut State, id: u16) -> ExecResult<()> {
        let value = self.var_read(st, VarpId(id))?;
        match value {
            Stored::Int(v) => self.push(st, v)?,
            Stored::Str(t) => self.push_text(st, t)?,
        }
        Ok(())
    }
    pub(super) fn var_pop(&mut self, st: &mut State, id: u16) -> ExecResult<()> {
        let varp = self
            .machine
            .program
            .packs
            .varps
            .get(&VarpId(id))
            .ok_or_else(|| engine(st.at, "invalid varp"))?;
        if varp.protect && !st.protected {
            return Err(engine(st.at, "protected varp write without access").into());
        }
        let value = if varp.string {
            Stored::Str(pop_text(st)?)
        } else {
            Stored::Int(pop(st)?)
        };
        let saved = self.clone_stored(&value, st.at)?;
        self.store(st, VarpId(id), saved)?;
        self.effect(
            st,
            Effect::VarWrite {
                varp: VarpId(id),
                bits: None,
                value,
            },
        )?;
        Ok(())
    }
    pub(super) fn varbit_push(&mut self, st: &mut State, id: u16) -> ExecResult<()> {
        let bit = self
            .machine
            .program
            .packs
            .varbits
            .get(&id)
            .ok_or_else(|| engine(st.at, "invalid varbit"))?;
        let (base, lo, hi) = (bit.base, bit.lo, bit.hi);
        let Stored::Int(value) = self.var_read(st, base)? else {
            return Err(engine(st.at, "varbit has string backing varp").into());
        };
        let value = self.bits(st, value, lo, hi)?;
        self.push(st, value)?;
        Ok(())
    }
    pub(super) fn varbit_pop(&mut self, st: &mut State, id: u16) -> ExecResult<()> {
        let bit = self
            .machine
            .program
            .packs
            .varbits
            .get(&id)
            .ok_or_else(|| engine(st.at, "invalid varbit"))?;
        let (base, lo, hi) = (bit.base, bit.lo, bit.hi);
        let varp = self
            .machine
            .program
            .packs
            .varps
            .get(&base)
            .ok_or_else(|| engine(st.at, "varbit backing varp missing"))?;
        if varp.protect && !st.protected {
            return Err(engine(st.at, "protected varbit write without access").into());
        }
        let mut value = pop(st)?;
        let mask = domains::mask(lo, hi);
        if let Some(n) = known(st, &self.arena, value) {
            value = Value::Known(if n < 0 || n as u32 > mask { 0 } else { n });
        }
        let Stored::Int(old) = self.var_read(st, base)? else {
            return Err(engine(st.at, "varbit has string backing varp").into());
        };
        let next = self.with_bits(st, old, lo, hi, value)?;
        let stored = Stored::Int(next);
        self.store(st, base, stored.clone())?;
        self.effect(
            st,
            Effect::VarWrite {
                varp: base,
                bits: Some((lo, hi)),
                value: stored,
            },
        )?;
        Ok(())
    }
    pub(super) fn live_var_push(&mut self, st: &mut State, name: &str, id: u16) -> ExecResult<()> {
        if name == "PUSH_VARN" && st.active_npc[0].is_none() {
            return Err(engine(st.at, "no active NPC for varn").into());
        }
        let table = if name == "PUSH_VARN" {
            &self.machine.program.packs.varns
        } else {
            &self.machine.program.packs.varss
        };
        let string = table
            .get(&id)
            .copied()
            .ok_or_else(|| engine(st.at, "invalid live variable"))?;
        if string {
            self.push_text(st, Text::Unknown(st.at))?;
        } else {
            let v = self.observe(
                st,
                AtomKind::Live(if name == "PUSH_VARN" { "varn" } else { "vars" }),
                CondClass::Live,
                (i32::MIN, i32::MAX),
                true,
            )?;
            self.push(st, v)?;
        }
        Ok(())
    }
    pub(super) fn varp_kept(&self, id: &VarpId) -> bool {
        self.machine
            .program
            .packs
            .varps
            .get(id)
            .is_some_and(|v| v.protect)
    }
}
