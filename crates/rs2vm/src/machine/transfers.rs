use super::execute::{engine, known, pop, unsupported, Exec, ExecResult};
use super::*;
use crate::world::{Tri, WorldError};
use crate::Coord;

mod varops;

impl Exec<'_, '_> {
    /// CoreOps.ts:25-106,288-296. No secondary player store is modelled.
    pub(super) fn var_op(
        &mut self,
        st: &mut State,
        op: crate::program::OpCode,
        operand: i32,
    ) -> ExecResult<()> {
        use crate::program::OpCode;
        if operand & 0x1_0000 != 0 {
            return Err(unsupported(st.at, "secondary var opcode").into());
        }
        match op {
            OpCode::PushVarp => self.var_push(st, operand as u16),
            OpCode::PopVarp => self.var_pop(st, operand as u16),
            OpCode::PushVarbit => self.varbit_push(st, operand as u16),
            OpCode::PopVarbit => self.varbit_pop(st, operand as u16),
            OpCode::PushVarn => self.live_var_push(st, "PUSH_VARN", operand as u16),
            OpCode::PushVars => self.live_var_push(st, "PUSH_VARS", operand as u16),
            _ => Err(unsupported(st.at, "unsupported variable opcode").into()),
        }
    }
    fn store(&mut self, st: &mut State, id: VarpId, value: Stored) -> ExecResult<()> {
        if let Some((_, v)) = st.vars.iter_mut().find(|(key, _)| *key == id) {
            *v = value;
        } else {
            self.reserve(&mut st.vars, 1, st.at)?;
            st.vars.push((id, value));
        }
        Ok(())
    }
    fn clone_stored(&mut self, value: &Stored, at: Site) -> Result<Stored, EntryFailure> {
        Ok(match value {
            Stored::Int(v) => Stored::Int(*v),
            Stored::Str(t) => Stored::Str(self.clone_text(t, at)?),
        })
    }
    pub(super) fn var_read(&mut self, st: &mut State, id: VarpId) -> ExecResult<Stored> {
        if let Some((_, value)) = st.vars.iter().find(|(key, _)| *key == id) {
            return Ok(self.clone_stored(value, st.at)?);
        }
        let config = self
            .machine
            .program
            .packs
            .varps
            .get(&id)
            .ok_or_else(|| engine(st.at, "invalid varp"))?;
        let value = if config.string {
            Stored::Str(Text::Unknown(st.at))
        } else {
            let class = if st.epoch > 0 && !config.protect {
                CondClass::Live
            } else if config.transmit {
                CondClass::Requirement
            } else {
                CondClass::Hidden
            };
            Stored::Int(self.observe(st, AtomKind::Varp(id), class, (i32::MIN, i32::MAX), false)?)
        };
        let saved = self.clone_stored(&value, st.at)?;
        self.store(st, id, saved)?;
        Ok(value)
    }
    pub(super) fn bits(&mut self, st: &State, value: Value, lo: u8, hi: u8) -> ExecResult<Value> {
        if lo > hi || hi > 31 {
            return Err(engine(st.at, "invalid bit range").into());
        }
        if let Some(v) = known(st, &self.arena, value) {
            return Ok(Value::Known(
                ((v >> lo) as u32 & domains::mask(lo, hi)) as i32,
            ));
        }
        let Value::Sym(of) = value else {
            return Ok(Value::Opaque(st.at));
        };
        match self.arena.expr(of) {
            Some(Expr::WithBits {
                to, lo: l, hi: h, ..
            }) if lo == *l && hi == *h => Ok(*to),
            Some(Expr::WithBits {
                of: old,
                lo: l,
                hi: h,
                ..
            }) if hi < *l || lo > *h => self.bits(st, Value::Sym(*old), lo, hi),
            Some(Expr::WithBits { .. }) => Ok(Value::Opaque(st.at)),
            _ => Ok(self.expr(Expr::Bits { of, lo, hi }, st.at)?),
        }
    }
    pub(super) fn with_bits(
        &mut self,
        st: &State,
        old: Value,
        lo: u8,
        hi: u8,
        to: Value,
    ) -> ExecResult<Value> {
        if lo > hi || hi > 31 {
            return Err(engine(st.at, "invalid bit range").into());
        }
        let mask = domains::mask(lo, hi);
        let (min, max) = domains::bounds(&self.arena, &st.domains, to);
        if min < 0 || max as u32 > mask {
            return Ok(Value::Opaque(st.at));
        }
        if let (Some(old), Some(to)) = (known(st, &self.arena, old), known(st, &self.arena, to)) {
            return Ok(Value::Known(
                ((old as u32 & !(mask << lo)) | ((to as u32 & mask) << lo)) as i32,
            ));
        }
        let Value::Sym(of) = old else {
            return Ok(Value::Opaque(st.at));
        };
        Ok(self.expr(Expr::WithBits { of, lo, hi, to }, st.at)?)
    }
    /// PlayerOps.ts:359-380; Player.ts:2173-2182,2212-2221; ScriptIterators.ts:331-343,377-382.
    /// Both delay rows use this transfer.
    pub(super) fn suspend(&mut self, st: &mut State, ticks: u32, possible: bool) -> ExecResult<()> {
        if !st.protected {
            return Err(unsupported(st.at, "suspension without protected player access").into());
        }
        delay_clock(st, ticks, possible);
        st.vars.retain(|(id, _)| self.varp_kept(id));
        age_iters(st, possible);
        self.overlay(st, |world, w, budget| {
            world.age_bounded(
                w,
                Ticks {
                    min: if possible { 0 } else { ticks },
                    max: ticks,
                },
                budget,
            )
        })?;
        self.audit.suspensions += 1;
        st.transfers.suspensions += 1;
        self.effect(
            st,
            Effect::Delay {
                min: if possible { 0 } else { ticks },
                max: ticks,
            },
        )?;
        Ok(())
    }
    /// Player.ts:760-813. Never execute cancelled script tails or ignore a callback.
    pub(super) fn close(&mut self, st: &mut State, clear_weak: bool) -> ExecResult<()> {
        if clear_weak {
            self.effect(st, Effect::WeakQueueCleared)?;
        }
        for interface in [st.modal.main, st.modal.chat, st.modal.side]
            .into_iter()
            .flatten()
        {
            let trigger = self
                .machine
                .program
                .trigger("IF_CLOSE")
                .ok_or_else(|| unsupported(st.at, "IF_CLOSE trigger number is unavailable"))?;
            if self
                .machine
                .program
                .lookup(trigger, Some(interface), None)
                .is_some()
            {
                return Err(
                    unsupported(st.at, "close callback is outside the command inventory").into(),
                );
            }
        }
        if st.modal != Modal::default() {
            st.modal = Modal::default();
            self.effect(
                st,
                Effect::Modal {
                    state: st.modal.clone(),
                },
            )?;
        }
        Ok(())
    }
    /// Player.ts:2222-2229. An end close never clears the weak queue.
    pub(super) fn finish(&mut self, st: &mut State) -> ExecResult<()> {
        if st.modal.main.is_none() {
            match st.suspended {
                Suspension::Yes => {
                    self.close(st, false)?;
                    self.audit.automatic_closes += 1;
                    st.transfers.automatic_closes += 1;
                }
                Suspension::Maybe if st.modal.chat.is_some() || st.modal.side.is_some() => {
                    return Err(
                        unsupported(st.at, "possible suspension ended with a modal open").into(),
                    )
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub(super) fn validate_coord(&self, st: &State, value: Value) -> Result<(), End> {
        if let Some(n) = known(st, &self.arena, value) {
            return if n >= 0 {
                Ok(())
            } else {
                Err(engine(st.at, "invalid coordinate"))
            };
        }
        let valid = match value {
            Value::Sym(id) => self.coord_proof_expr(st, id),
            Value::Opaque(site) => self.arena.near.contains(&site),
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(unsupported(st.at, "coordinate validation needs a proof"))
        }
    }
    fn coord_proof_expr(&self, st: &State, id: ExprId) -> bool {
        match self.arena.expr(id) {
            Some(Expr::CoordPlus { of, .. }) => self.validate_coord(st, Value::Sym(*of)).is_ok(),
            Some(Expr::Atom(atom)) => self.arena.atom(*atom).is_some_and(|a| match &a.kind {
                AtomKind::Stand => true,
                AtomKind::Live(n) => *n == "npc_coord",
                _ => false,
            }),
            _ => false,
        }
    }
    pub(super) fn move_to(
        &mut self,
        st: &mut State,
        value: Value,
        kind: MoveKind,
    ) -> ExecResult<super::execute::Step> {
        self.validate_coord(st, value)?;
        let pos = self.move_pos(st, value)?;
        if let PlayerPos::Tile(to) = pos {
            return self.move_tile(st, to, pos, kind);
        }
        self.record_move(st, pos, kind)?;
        Ok(super::execute::Step::Next)
    }
    fn move_pos(&mut self, st: &State, value: Value) -> ExecResult<PlayerPos> {
        if let Some(n) = known(st, &self.arena, value) {
            return Ok(PlayerPos::Tile(Coord(n)));
        }
        Ok(match value {
            Value::Sym(id) => match self.arena.expr(id) {
                Some(Expr::Atom(atom))
                    if self
                        .arena
                        .atom(*atom)
                        .is_some_and(|a| a.kind == AtomKind::Stand) =>
                {
                    PlayerPos::Rel {
                        dx: 0,
                        dlevel: 0,
                        dz: 0,
                    }
                }
                Some(Expr::CoordPlus { of, dx, dlevel, dz })
                    if self
                        .arena
                        .atom_of(Value::Sym(*of))
                        .is_some_and(|a| a.kind == AtomKind::Stand) =>
                {
                    PlayerPos::Rel {
                        dx: *dx,
                        dlevel: *dlevel,
                        dz: *dz,
                    }
                }
                _ => PlayerPos::Unknown(value),
            },
            Value::Opaque(site) => PlayerPos::Near(site),
            _ => return Err(unsupported(st.at, "unknown move destination").into()),
        })
    }
    fn move_tile(
        &mut self,
        st: &mut State,
        to: Coord,
        pos: PlayerPos,
        kind: MoveKind,
    ) -> ExecResult<super::execute::Step> {
        let allocation = self.machine.world.zone_alloc(to);
        if allocation.on_members == Tri::Unknown {
            return Err(unsupported(st.at, "destination zone allocation is unknown").into());
        }
        if allocation.on_members == Tri::No {
            self.no_move(st, to)?;
            return Ok(super::execute::Step::Next);
        }
        let stand_members = if let PlayerPos::Tile(stand) = st.player {
            self.machine.world.zone_alloc(stand).on_free == Tri::No
        } else {
            false
        };
        if allocation.on_free != Tri::Yes && !stand_members {
            return self.move_split(st, to, allocation.on_free, pos, kind);
        }
        self.record_move(st, pos, kind)?;
        Ok(super::execute::Step::Next)
    }
    fn move_split(
        &mut self,
        st: &mut State,
        to: Coord,
        on_free: Tri,
        pos: PlayerPos,
        kind: MoveKind,
    ) -> ExecResult<super::execute::Step> {
        let members = self.atom(Atom {
            kind: AtomKind::Members,
            epoch: 0,
            nth: 0,
            site: Site::default(),
            class: CondClass::Requirement,
            bounds: (0, 1),
        })?;
        let mut children = self.split(
            st,
            Pred::Cmp {
                lhs: members,
                op: CmpOp::Eq,
                rhs: Value::Known(1),
            },
        )?;
        for child in &mut children {
            if pop(child)? == Value::Known(1) {
                self.record_move(child, pos, kind)?;
            } else if on_free == Tri::No {
                self.no_move(child, to)?;
            } else {
                child.forced_end =
                    Some(unsupported(st.at, "free-world zone allocation is unknown"));
            }
        }
        Ok(super::execute::Step::Split(children))
    }
    fn no_move(&mut self, st: &mut State, to: Coord) -> ExecResult<()> {
        self.effect(st, Effect::NoMove { to })?;
        self.charge("Invalid teleport!".len(), st.at)?;
        self.effect(
            st,
            Effect::Message {
                text: Text::Lit("Invalid teleport!".into()),
            },
        )
    }
    fn record_move(&mut self, st: &mut State, to: PlayerPos, kind: MoveKind) -> ExecResult<()> {
        st.player = to;
        self.effect(st, Effect::Move { kind, to })
    }
}
fn age(old: IterAge, possible: bool) -> IterAge {
    if !possible || old == IterAge::Stale {
        IterAge::Stale
    } else {
        IterAge::MaybeStale
    }
}
fn delay_clock(st: &mut State, ticks: u32, possible: bool) {
    st.ticks.min = st
        .ticks
        .min
        .saturating_add(if possible { 0 } else { ticks });
    st.ticks.max = st.ticks.max.saturating_add(ticks);
    st.epoch = st.epoch.saturating_add(1);
    st.suspended = if possible && st.suspended != Suspension::Yes {
        Suspension::Maybe
    } else {
        Suspension::Yes
    };
}
fn age_iters(st: &mut State, possible: bool) {
    if let Some(iter) = &mut st.loc_iter {
        iter.age = age(iter.age, possible);
    }
    if let Some(iter) = &mut st.npc_iter {
        iter.age = age(iter.age, possible);
    }
}
pub(super) fn world_end(site: Site, error: WorldError) -> End {
    let reason = world_end_reason(&error);
    if error.is_engine_fault() {
        engine(site, reason)
    } else {
        unsupported(site, reason)
    }
}
fn world_end_reason(error: &WorldError) -> &'static str {
    match error {
        WorldError::InvalidCoordinate { .. } => "invalid location coordinate",
        WorldError::InvalidLocType { .. } => "invalid location type",
        WorldError::InvalidLocShape { .. } => "invalid location shape",
        WorldError::InvalidLocAngle { .. } => "invalid location angle",
        WorldError::InvalidDuration { .. } => "invalid location duration",
        WorldError::InvalidTickRange { .. } => "invalid elapsed tick range",
        WorldError::InvalidZoneKey { .. } => "invalid world zone key",
        _ => world_end_reason_rest(error),
    }
}
fn world_end_reason_rest(error: &WorldError) -> &'static str {
    match error {
        WorldError::InvalidWorldPlacement { .. } => "invalid world placement",
        WorldError::DuplicatePlacedId { .. } => "duplicate world placement",
        WorldError::InvalidWorldZoneList { .. } => "invalid world zone list",
        WorldError::UnknownLifeState { .. } => "unknown location life state",
        WorldError::UnknownZoneState { .. } => "unknown location zone state",
        WorldError::MissingPlacedObject { .. } => "missing placed location",
        WorldError::MissingCreatedObject { .. } => "missing created location",
        _ => world_end_reason_tail(error),
    }
}
fn world_end_reason_tail(error: &WorldError) -> &'static str {
    match error {
        WorldError::ObjectNotInZone { .. } => "location is not in its zone",
        WorldError::CreatedIdExhausted => "created location ids exhausted",
        WorldError::ListStampExhausted { .. } => "location list stamp exhausted",
        WorldError::ByteLimit { .. } => "entry byte limit",
        _ => unreachable!(),
    }
}
