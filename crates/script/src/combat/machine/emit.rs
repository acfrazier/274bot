use super::*;

impl Combat {
    pub(super) fn emit(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let mut rows: [Option<InteractReq>; 5] = Default::default();
        let mut baselines = [0i16; 5];
        for (index, row) in self.plan.iter().enumerate() {
            rows[index] = Some(self.interact_for(frame, cx, &row, &mut baselines[index])?);
        }
        let first = cx.emit_batch(rows)?;
        self.plan_first_id = first;
        self.emitted_tick = tick;
        self.flags |= EMITTED;
        self.record_plan(frame);
        self.stage_pending(&baselines);
        Ok(())
    }
    fn interact_for(
        &self,
        frame: &Frame<'_>,
        cx: &ActionContext<'_>,
        row: &PlanRow,
        baseline: &mut i16,
    ) -> Result<InteractReq, ActionError> {
        match row.kind {
            RowKind::Eat | RowKind::CureFruit | RowKind::Drink => {
                self.consumable_interact(frame, row, baseline)
            }
            RowKind::Pickup => self.pickup_interact(cx, row),
            RowKind::Wear => Self::wear_interact(frame, row),
            RowKind::Cast => self.cast_interact(frame, row),
            RowKind::Attack => self.attack_interact(frame, row),
            RowKind::Arm if row.aux & arbiter::ARM_SIDE_TAB_FLAG != 0 => {
                Ok(InteractReq::SideTab { tab: 0 })
            }
            RowKind::Prayer | RowKind::Style | RowKind::Arm => Ok(InteractReq::IfButton {
                component_id: row.id,
            }),
            RowKind::Retaliate => Ok(InteractReq::SetRetaliate { on: row.aux != 0 }),
            RowKind::Empty => unreachable!("compact combat plan"),
        }
    }
    fn consumable_interact(
        &self,
        frame: &Frame<'_>,
        row: &PlanRow,
        baseline: &mut i16,
    ) -> Result<InteractReq, ActionError> {
        if row.kind == RowKind::Drink {
            *baseline = arbiter::doses(frame, &self.tables, potion_kind(row.aux));
            return held(frame.inventory, row.id, "Drink");
        }
        *baseline = arbiter::count(frame, row.id).min(i32::from(i16::MAX)) as i16;
        held(frame.inventory, row.id, "Eat")
    }
    fn pickup_interact(
        &self,
        cx: &ActionContext<'_>,
        row: &PlanRow,
    ) -> Result<InteractReq, ActionError> {
        let tile = unpack_tile(row.id);
        let item = match cx.snapshot().ground_items() {
            Some(ground) => ground
                .value
                .iter()
                .find(|item| item.tile == tile && item.def.id == self.ranged().ammo_pick),
            None => None,
        }
        .ok_or_else(|| unavailable("planned ammo disappeared"))?;
        Ok(InteractReq::Obj {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            id: Some(item.def.id),
            name: item.def.name.to_owned(),
            action: "Take".into(),
        })
    }
    fn wear_interact(frame: &Frame<'_>, row: &PlanRow) -> Result<InteractReq, ActionError> {
        let name = item_name(frame.inventory, row.id)?.to_owned();
        let slot = frame
            .inventory
            .iter()
            .find(|item| item.def.id == row.id && item.count > 0)
            .map(|item| item.slot);
        Ok(InteractReq::Wear {
            name,
            id: Some(row.id),
            slot,
        })
    }
    fn cast_interact(&self, frame: &Frame<'_>, row: &PlanRow) -> Result<InteractReq, ActionError> {
        let actor = self
            .engaged
            .ok_or_else(|| unavailable("cast target disappeared"))?;
        if !select::actor_attackable(frame, actor) {
            return Err(unavailable("unattackable cast target"));
        }
        let (tile, name) = match actor.kind {
            ActorKind::Npc => frame
                .npcs
                .iter()
                .find(|npc| {
                    npc.index == usize::from(actor.index)
                        && npc.r#type == usize::try_from(self.engaged_type()).ok()
                })
                .map(|npc| (npc.network, npc.name.as_deref())),
            ActorKind::Player => frame
                .players
                .iter()
                .find(|player| {
                    player.index == usize::from(actor.index)
                        && player.actor.name.as_deref().map(select::ident::fnv1a)
                            == self.player_ident()
                })
                .map(|player| (player.network, player.actor.name.as_deref())),
        }
        .ok_or_else(|| unavailable("cast target identity changed"))?;
        let spell = &self.tables.selected().spells()[row.id as usize];
        Ok(crate::cast::target_request(
            spell.component_id,
            &crate::cast::CastTarget {
                kind: if actor.kind == ActorKind::Npc {
                    "npc"
                } else {
                    "player"
                },
                name,
                tile,
                index: Some(i32::from(actor.index)),
                item_id: None,
                item_slot: None,
            },
        ))
    }
    fn attack_interact(
        &self,
        frame: &Frame<'_>,
        row: &PlanRow,
    ) -> Result<InteractReq, ActionError> {
        let actor = self
            .engaged
            .ok_or_else(|| unavailable("target disappeared"))?;
        if actor_token(actor) != row.id {
            return Err(unavailable("planned target changed"));
        }
        if !select::actor_attackable(frame, actor) {
            return Err(unavailable("unattackable target"));
        }
        match actor.kind {
            ActorKind::Npc => self.npc_attack(frame, actor),
            ActorKind::Player => self.player_attack(frame, actor),
        }
    }
    fn npc_attack(&self, frame: &Frame<'_>, actor: ActorRef) -> Result<InteractReq, ActionError> {
        let npc = frame
            .npcs
            .iter()
            .find(|row| {
                row.index == usize::from(actor.index)
                    && row.r#type == usize::try_from(self.engaged_type()).ok()
            })
            .ok_or_else(|| unavailable("npc identity changed"))?;
        Ok(InteractReq::Npc {
            name: npc
                .name
                .as_deref()
                .ok_or_else(|| unavailable("npc name"))?
                .to_owned(),
            action: "Attack".into(),
            index: Some(i32::from(actor.index)),
        })
    }
    fn player_attack(
        &self,
        frame: &Frame<'_>,
        actor: ActorRef,
    ) -> Result<InteractReq, ActionError> {
        let row = frame
            .players
            .iter()
            .find(|row| {
                row.index == usize::from(actor.index)
                    && self.player_ident().is_some()
                    && row.actor.name.as_deref().map(select::ident::fnv1a) == self.player_ident()
            })
            .ok_or_else(|| unavailable("player identity"))?;
        let name = row
            .actor
            .name
            .as_deref()
            .ok_or_else(|| unavailable("player identity"))?;
        // The verb is the label the content gave the row:
        // "Attack" in the Wilderness, "Fight" in a duel.
        let label = select::attack_label(&row.actor.actions)
            .ok_or_else(|| unavailable("player attack label"))?;
        Ok(InteractReq::Player {
            name: name.to_owned(),
            action: label.into(),
        })
    }
    fn record_plan(&mut self, frame: &Frame<'_>) {
        if self.phase == Phase::Fight {
            self.flags |= PLAN_FIGHT;
        } else {
            self.flags &= !PLAN_FIGHT;
        }
        if self.plan.contains(RowKind::Pickup) {
            let baseline = self.ammo_count(frame);
            let state = self.ranged_mut();
            state.sweep_attempts += 1;
            state.pickup_baseline = baseline;
        }
        if self.plan.contains(RowKind::Eat) {
            self.eat_hp = arbiter::stat(frame, 3)
                .0
                .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            self.eat_basis = self.plan.eat_basis;
        }
        if self.phase == Phase::WindDown && self.plan.contains(RowKind::Eat) {
            self.flags |= TERMINAL_FOOD;
        }
        if self.plan.len >= 2 {
            self.counters.multi = self.counters.multi.saturating_add(1);
        }
    }
    fn stage_pending(&mut self, baselines: &[i16; 5]) {
        let mut index = 0;
        for (slot, pending) in self.pending.iter_mut().enumerate() {
            if index == usize::from(self.plan.len) {
                break;
            }
            if pending.row.kind == RowKind::Empty {
                *pending = PendingRow {
                    row: self.plan.rows[index],
                    baseline: baselines[index],
                    age: 0,
                };
                self.staged_pending |= 1 << slot;
                index += 1;
            }
        }
        debug_assert_eq!(index, usize::from(self.plan.len));
    }
}
