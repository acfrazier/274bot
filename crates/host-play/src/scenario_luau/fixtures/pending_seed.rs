use super::*;

impl PendingSeed {
    pub(in crate::scenario_luau) fn sent_commands(&self) -> (&str, Option<&str>) {
        match &self.action {
            PendingAction::Teleport { command, .. }
            | PendingAction::Give { command, .. }
            | PendingAction::GiveBank { command, .. }
            | PendingAction::ClearInventory { command, .. }
            | PendingAction::ClearBank { command }
            | PendingAction::Stat { command, .. }
            | PendingAction::EnergyFullRunOn { command, .. } => (command, None),
            PendingAction::SetVar {
                set_command,
                get_command,
                ..
            } => (set_command, Some(get_command)),
        }
    }

    pub fn poll(
        &mut self,
        _client: &mut Client,
        snapshot: &GameSnapshot,
        watermark: ScenarioObserveWatermark,
        events: &[Option<AppliedEvent>],
    ) -> Result<Option<Value>, String> {
        check_watermark(&self.baseline, &watermark)?;
        if has_fresh_access_refusal(snapshot, self.chat_sequence) {
            return Err(
                "fixture command was refused: Please finish what you're doing first.".into(),
            );
        }
        self.update_receipts(events, &watermark)?;
        self.update_replies(snapshot)?;
        let elapsed = snapshot.tick().wrapping_sub(self.start_tick);

        if let Some(result) = self.confirmed(snapshot, elapsed)? {
            return Ok(Some(result));
        }

        if elapsed >= self.tick_budget {
            return Err(format!(
                "{} did not meet its required confirmation within {} observed ticks",
                self.operation.name(),
                self.tick_budget
            ));
        }
        Ok(None)
    }

    /// The confirmed result for this seed's action, if its evidence is complete.
    fn confirmed(&self, snapshot: &GameSnapshot, elapsed: u32) -> Result<Option<Value>, String> {
        match &self.action {
            PendingAction::Teleport {
                x,
                z,
                level,
                command,
            } => Ok(self.confirm_teleport(snapshot, elapsed, (*x, *z, *level), command)),
            PendingAction::Give { .. } => self.confirm_give(snapshot, &self.action),
            PendingAction::GiveBank { .. } | PendingAction::ClearBank { .. } => {
                Ok(self.confirm_unconfirmed_bank(elapsed, &self.action))
            }
            PendingAction::ClearInventory { .. } => {
                Ok(self.confirm_clear_inventory(snapshot, &self.action))
            }
            PendingAction::Stat { .. } => Ok(self.confirm_stat(snapshot, &self.action)),
            PendingAction::SetVar { .. } => Ok(self.confirm_set_var(snapshot, &self.action)),
            PendingAction::EnergyFullRunOn { .. } => {
                Ok(self.confirm_energy(snapshot, elapsed, &self.action))
            }
        }
    }

    fn confirm_teleport(
        &self,
        snapshot: &GameSnapshot,
        elapsed: u32,
        (x, z, level): (i32, i32, i32),
        command: &str,
    ) -> Option<Value> {
        if elapsed > 0 && teleport_state_matches(snapshot, x, z, level) {
            return Some(json!({
                "operation": self.operation.name(),
                "status": "confirmed",
                "confirmation": "established-state",
                "why": self.why.as_ref(),
                "requested": {"x": x, "z": z, "level": level},
                "command": command,
                "send": "sent",
                "observed": {
                    "tile_x": snapshot.tile().map(|tile| tile.0),
                    "tile_z": snapshot.tile().map(|tile| tile.1),
                    "scene_level": snapshot.scene().level,
                    "scene_available": snapshot.scene().available,
                    "player_moving": false,
                    "interfaces_closed": interfaces_closed(snapshot),
                    "map_flag_clear": snapshot.map_flag().is_none(),
                    "player_info_ticks": elapsed,
                    "interaction_cancelled": "declared-engine-effect-not-inferred",
                },
                "artifact_sha256": self.artifact_sha256.as_ref(),
            }));
        }
        None
    }

    fn confirm_give(
        &self,
        snapshot: &GameSnapshot,
        action: &PendingAction,
    ) -> Result<Option<Value>, String> {
        let PendingAction::Give {
            alias,
            item_id,
            count,
            before_count,
            command,
            receipt,
        } = action
        else {
            return Ok(None);
        };
        let Some(receipt) = receipt else {
            return Ok(None);
        };
        let after_count = inventory_count(snapshot, *item_id)?;
        let expected = *before_count + i64::from(*count);
        if snapshot.inventory_size() > 0
            && after_count == expected
            && receipt.item_id == Some(*item_id)
        {
            return Ok(Some(json!({
                "operation": self.operation.name(),
                "status": "confirmed",
                "confirmation": "confirmed-operation",
                "why": self.why.as_ref(),
                "requested": {"item": alias, "item_id": item_id, "count": count},
                "command": command,
                "send": "sent",
                "inventory": {
                    "before_count": before_count,
                    "after_count": after_count,
                    "delta": count,
                    "receipt": receipt_json(receipt),
                },
                "artifact_sha256": self.artifact_sha256.as_ref(),
            })));
        }
        Ok(None)
    }

    fn confirm_unconfirmed_bank(&self, elapsed: u32, action: &PendingAction) -> Option<Value> {
        if elapsed < BANK_UNCONFIRMED_OBSERVED_TICKS {
            return None;
        }
        match action {
            PendingAction::GiveBank {
                alias,
                item_id,
                count,
                command,
            } => Some(unconfirmed_bank_result(
                self,
                command,
                json!({"item": alias, "item_id": item_id, "count": count}),
                elapsed,
            )),
            PendingAction::ClearBank { command } => {
                Some(unconfirmed_bank_result(self, command, json!({}), elapsed))
            }
            _ => None,
        }
    }

    fn confirm_clear_inventory(
        &self,
        snapshot: &GameSnapshot,
        action: &PendingAction,
    ) -> Option<Value> {
        let PendingAction::ClearInventory {
            command,
            reply,
            receipt,
        } = action
        else {
            return None;
        };
        let reply = reply.as_ref()?;
        if snapshot.inventory_size() > 0 && snapshot.inv().is_empty() {
            return Some(json!({
                "operation": self.operation.name(),
                "status": "confirmed",
                "confirmation": "confirmed-operation",
                "why": self.why.as_ref(),
                "command": command,
                "send": "sent",
                "reply": reply.line,
                "chat_sequence": reply.sequence,
                "inventory_empty": true,
                "inventory_receipt": receipt.as_ref().map(inventory_receipt_json),
                "artifact_sha256": self.artifact_sha256.as_ref(),
            }));
        }
        None
    }

    fn confirm_stat(&self, snapshot: &GameSnapshot, action: &PendingAction) -> Option<Value> {
        let PendingAction::Stat {
            skill,
            skill_id,
            level,
            xp_wire,
            command,
            receipt,
        } = action
        else {
            return None;
        };
        let receipt = receipt.as_ref()?;
        if receipt.current_level == *level
            && receipt.wire_xp == *xp_wire
            && snapshot_stat_matches(snapshot, *skill_id, *level, *xp_wire)
        {
            return Some(json!({
                "operation": self.operation.name(),
                "status": "confirmed",
                "confirmation": "confirmed-operation",
                "why": self.why.as_ref(),
                "requested": {"skill": skill, "skill_id": skill_id, "level": level},
                "command": command,
                "send": "sent",
                "stat": {
                    "effective": level,
                    "base": level,
                    "xp_wire": xp_wire,
                    "receipt": stat_receipt_json(receipt),
                },
                "artifact_sha256": self.artifact_sha256.as_ref(),
            }));
        }
        None
    }

    fn confirm_set_var(&self, snapshot: &GameSnapshot, action: &PendingAction) -> Option<Value> {
        let PendingAction::SetVar {
            variable,
            value,
            confirmation,
            set_command,
            get_command,
            readback_reply,
            receipt,
            ..
        } = action
        else {
            return None;
        };
        let reply = readback_reply.as_ref()?;
        if !protected_effects_match(variable, snapshot) {
            return None;
        }
        let base_varp_value = if variable.transmit {
            snapshot_base_varp_value(variable, snapshot)
        } else {
            None
        };
        let client_value_matches = !variable.transmit
            || base_varp_value
                .is_some_and(|observed| variable_value_matches(variable, *value, observed));
        let matching_receipt = receipt
            .as_ref()
            .filter(|observed| varp_state_matches(variable, *value, observed, snapshot));
        let confirmed = match confirmation {
            SetVarConfirmation::State => client_value_matches,
            SetVarConfirmation::Operation => matching_receipt
                .is_some_and(|event| event.receipt.source_serial > self.baseline.source_serial),
        };
        if !confirmed {
            return None;
        }
        Some(set_var_result(
            self,
            variable,
            *value,
            *confirmation,
            [set_command, get_command],
            SetVarReadback {
                reply,
                base_varp_value,
                receipt: matching_receipt,
            },
        ))
    }

    fn confirm_energy(
        &self,
        snapshot: &GameSnapshot,
        elapsed: u32,
        action: &PendingAction,
    ) -> Option<Value> {
        let PendingAction::EnergyFullRunOn {
            command,
            run_varp_id,
            run_on_value,
            reply,
            receipt,
        } = action
        else {
            return None;
        };
        let (reply, receipt) = (reply.as_ref()?, receipt.as_ref()?);
        let run_varp = snapshot
            .varps()
            .iter()
            .find(|row| row.index == *run_varp_id)
            .map(|row| row.value);
        let energy = snapshot.local_player().map(|player| player.energy);
        if elapsed > 0
            && run_varp == Some(*run_on_value)
            && receipt.value == *run_on_value
            && energy == Some(100)
            && snapshot.runenergy() == 100
            && interfaces_closed(snapshot)
        {
            return Some(json!({
                "operation": self.operation.name(),
                "status": "confirmed",
                "confirmation": "direct-reply-plus-established-state",
                "why": self.why.as_ref(),
                "command": command,
                "send": "sent",
                "reply": reply.line,
                "chat_sequence": reply.sequence,
                "energy_percent": 100,
                "option_run": {
                    "id": run_varp_id,
                    "value": run_on_value,
                    "receipt": varp_receipt_json(receipt),
                },
                "interfaces_closed": true,
                "player_info_ticks": elapsed,
                "artifact_sha256": self.artifact_sha256.as_ref(),
            }));
        }
        None
    }

    fn update_replies(&mut self, snapshot: &GameSnapshot) -> Result<(), String> {
        match &mut self.action {
            PendingAction::ClearInventory { reply, .. } if reply.is_none() => {
                *reply = find_fresh_exact_chat(snapshot, self.chat_sequence, INVENTORY_WIPED)?;
            }
            PendingAction::SetVar {
                readback,
                readback_reply,
                ..
            } if readback_reply.is_none() => {
                *readback_reply = readback.observe_reply(snapshot)?;
            }
            PendingAction::EnergyFullRunOn { reply, .. } if reply.is_none() => {
                *reply = find_fresh_exact_chat(snapshot, self.chat_sequence, ENERGY_RESTORED)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn update_receipts(
        &mut self,
        events: &[Option<AppliedEvent>],
        current: &ScenarioObserveWatermark,
    ) -> Result<(), String> {
        match &mut self.action {
            PendingAction::Give {
                item_id, receipt, ..
            } => update_inventory_receipt(
                &self.baseline,
                current,
                events,
                Some(*item_id),
                Some(InventoryScope::Carried),
                receipt,
            ),
            PendingAction::ClearInventory { receipt, .. } => update_inventory_receipt(
                &self.baseline,
                current,
                events,
                None,
                Some(InventoryScope::Carried),
                receipt,
            ),
            PendingAction::Stat {
                skill_id, receipt, ..
            } => update_stat_receipt(&self.baseline, current, events, *skill_id, receipt),
            PendingAction::SetVar {
                variable,
                confirmation,
                receipt,
                ..
            } => update_varp_receipt(
                &self.baseline,
                current,
                events,
                variable.base_varp,
                receipt,
                *confirmation == SetVarConfirmation::Operation,
            ),
            PendingAction::EnergyFullRunOn {
                run_varp_id,
                receipt,
                ..
            } => update_varp_receipt(&self.baseline, current, events, *run_varp_id, receipt, true),
            PendingAction::Teleport { .. }
            | PendingAction::GiveBank { .. }
            | PendingAction::ClearBank { .. } => Ok(()),
        }
    }
}
