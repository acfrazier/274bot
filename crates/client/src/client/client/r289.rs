use super::*;

mod interface_fields;
mod interface_open;
mod social;

impl Client {
    pub(super) fn apply_operation_289(&mut self, operation: R289Operation) -> R289Outcome {
        let publication = match operation {
            R289Operation::Rebuild { zone_x, zone_z } => {
                self.apply_rebuild_zones(zone_x, zone_z);
                R289Publication::ALL
            }
            R289Operation::Zones(frame) => frame.apply(self),
            R289Operation::Actors(frame) => frame.apply(self),
            R289Operation::ResetAnims => self.apply_reset_anims_289(),
            R289Operation::UpdatePid { slot, members } => {
                self.self_slot = slot;
                self.members_account = members;
                R289Publication::default()
            }
            R289Operation::LastLoginInfo(info) => self.apply_last_login_info(info),
            operation => return self.apply_operation_289_extended(operation),
        };
        self.ptype = -1;
        R289Outcome::Applied(publication)
    }

    fn apply_operation_289_extended(&mut self, operation: R289Operation) -> R289Outcome {
        let publication = match operation {
            R289Operation::Logout => {
                self.server_logout_289();
                self.ptype = -1;
                return R289Outcome::Reset;
            }
            R289Operation::Interface(operation) => self.apply_interface_operation_289(operation),
            R289Operation::Social(operation) => self.apply_social_operation_289(operation),
            R289Operation::Misc(operation) => operation.apply(self),
            operation => return self.apply_operation_289_state(operation),
        };
        self.ptype = -1;
        R289Outcome::Applied(publication)
    }

    fn apply_operation_289_state(&mut self, operation: R289Operation) -> R289Outcome {
        let publication = match operation {
            R289Operation::InventoryFull { component, entries } => {
                self.apply_inventory_full_operation_289(component, entries)
            }
            R289Operation::InventoryPartial { component, entries } => {
                self.apply_inventory_partial_operation_289(component, entries)
            }
            R289Operation::InventoryStopTransmit { component } => {
                self.apply_inventory_stop_operation_289(component)
            }
            R289Operation::VarpSmall { id, value } => {
                self.apply_varp_small_operation_289(id, value)
            }
            R289Operation::VarpLarge { id, value } => {
                self.apply_varp_large_operation_289(id, value)
            }
            R289Operation::VarpSync => self.apply_varp_sync_289(),
            R289Operation::UpdateStat { stat, xp, level } => {
                self.apply_update_stat_operation_289(stat, xp, level)
            }
            R289Operation::RunEnergy(value) => self.apply_run_energy_289(value),
            R289Operation::RunWeight(value) => self.apply_run_weight_289(value),
            _ => unreachable!("unhandled R289 operation"),
        };
        self.ptype = -1;
        R289Outcome::Applied(publication)
    }

    fn apply_reset_anims_289(&mut self) -> R289Publication {
        for player in self.players.iter_mut().flatten() {
            player.primary_anim = -1;
        }
        for npc in self.npc.iter_mut().flatten() {
            npc.primary_anim = -1;
        }
        if let Some(local) = self.local_player.as_mut() {
            local.primary_anim = -1;
        }
        R289Publication {
            player: true,
            npc: true,
            ..Default::default()
        }
    }

    fn apply_inventory_full_operation_289(
        &mut self,
        component: i32,
        entries: Vec<(i32, i32)>,
    ) -> R289Publication {
        self.apply_inventory_full_289(component, entries);
        R289Publication {
            inv: true,
            ..Default::default()
        }
    }

    fn apply_inventory_partial_operation_289(
        &mut self,
        component: i32,
        entries: Vec<(i32, i32, i32)>,
    ) -> R289Publication {
        self.apply_inventory_partial_289(component, entries);
        R289Publication {
            inv: true,
            ..Default::default()
        }
    }

    fn apply_inventory_stop_operation_289(&mut self, component: i32) -> R289Publication {
        self.apply_inventory_stop_transmit_289(component);
        R289Publication {
            inv: true,
            ..Default::default()
        }
    }

    fn apply_varp_small_operation_289(&mut self, id: i32, value: i32) -> R289Publication {
        self.apply_varp_289(
            id,
            value,
            #[cfg(feature = "scenario-observe")]
            VarpPacketForm::Small,
        )
    }

    fn apply_varp_large_operation_289(&mut self, id: i32, value: i32) -> R289Publication {
        self.apply_varp_289(
            id,
            value,
            #[cfg(feature = "scenario-observe")]
            VarpPacketForm::Large,
        )
    }

    fn apply_update_stat_operation_289(
        &mut self,
        stat: i32,
        xp: i32,
        level: i32,
    ) -> R289Publication {
        self.apply_update_stat_289(stat, xp, level);
        R289Publication {
            stat: true,
            ..Default::default()
        }
    }

    fn apply_run_energy_289(&mut self, value: i32) -> R289Publication {
        if self.active_icon == 12 {
            self.redraw_side = true;
        }
        self.runenergy = value;
        R289Publication {
            stat: true,
            ..Default::default()
        }
    }

    fn apply_run_weight_289(&mut self, value: i32) -> R289Publication {
        self.runweight = value;
        if self.active_icon == 12 {
            self.redraw_side = true;
        }
        R289Publication {
            stat: true,
            ..Default::default()
        }
    }

    pub(crate) fn apply_social_operation_289(
        &mut self,
        operation: R289SocialOperation,
    ) -> R289Publication {
        social::apply(self, operation)
    }

    pub(crate) fn apply_message_game_text_289(&mut self, message: &str) {
        let suffix = if message.ends_with(":tradereq:") {
            Some((4, "wishes to trade with you."))
        } else if message.ends_with(":duelreq:") {
            Some((8, "wishes to duel with you."))
        } else if message.ends_with(":chalreq:") {
            Some((8, ""))
        } else {
            None
        };
        if let Some((kind, text)) = suffix {
            let player = message.split(':').next().unwrap_or("");
            let hash = JString::to_userhash(player) as i64;
            if self.chat_disabled == 0
                && !self.ignore_userhash[..self.ignore_count as usize].contains(&hash)
            {
                let chat_text = if message.ends_with(":chalreq:") {
                    // Java 3264-3276 uses the challenge body, excluding the
                    // nine-byte ":chalreq:" suffix, as the chat text.
                    let start = message.find(':').map(|i| i + 1).unwrap_or(0);
                    let end = message.len().saturating_sub(9);
                    message.get(start..end).unwrap_or("")
                } else {
                    text
                };
                self.add_chat(kind, chat_text, player);
            }
        } else {
            self.add_chat(0, message, "");
        }
    }

    pub(crate) fn apply_inventory_full_289(&mut self, component: i32, entries: Vec<(i32, i32)>) {
        self.redraw_side = true;
        if let Some(inv) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(component as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            if let (Some(types), Some(numbers)) =
                (inv.link_obj_type.as_mut(), inv.link_obj_number.as_mut())
            {
                let n = entries.len().min(types.len());
                for (i, &(object, count)) in entries.iter().take(n).enumerate() {
                    types[i] = object;
                    numbers[i] = count;
                }
                for i in n..types.len() {
                    types[i] = 0;
                    numbers[i] = 0;
                }
            }
        }
        self.observe_inventory_full(component);
    }

    pub(crate) fn apply_inventory_partial_289(
        &mut self,
        component: i32,
        entries: Vec<(i32, i32, i32)>,
    ) {
        self.redraw_side = true;
        if let Some(inv) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(component as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            if let (Some(types), Some(numbers)) =
                (inv.link_obj_type.as_mut(), inv.link_obj_number.as_mut())
            {
                for &(slot, object, count) in &entries {
                    if slot >= 0 && (slot as usize) < types.len() {
                        types[slot as usize] = object;
                        numbers[slot as usize] = count;
                    }
                }
            }
        }
        self.observe_inventory_partial(component);
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_inventory_partial(component, entries.iter().copied());
    }

    pub(crate) fn apply_inventory_stop_transmit_289(&mut self, component: i32) {
        if let Some(inv) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(component as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            if let Some(types) = inv.link_obj_type.as_mut() {
                types.fill(0);
            }
        }
        self.observe_inventory_stop(component);
    }

    pub(crate) fn apply_varp_289(
        &mut self,
        id: i32,
        value: i32,
        #[cfg(feature = "scenario-observe")] form: VarpPacketForm,
    ) -> R289Publication {
        let changed = self.var.get(id as usize).copied().unwrap_or(0) != value;
        grow_write(&mut self.var_serv, id, value);
        if changed {
            grow_write(&mut self.var, id, value);
            self.client_var(id);
            self.redraw_side = true;
            if self.tut_com_id != -1 {
                self.redraw_chat = true;
            }
        }
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_varp_direct(id, value, form);
        R289Publication {
            varp: true,
            ..Default::default()
        }
    }

    pub(crate) fn apply_varp_sync_289(&mut self) -> R289Publication {
        let mut changed = false;
        for i in 0..self.var_serv.len() {
            let Some(&value) = self.var_serv.get(i) else {
                continue;
            };
            if self.var.get(i).copied().unwrap_or(0) != value {
                grow_write(&mut self.var, i as i32, value);
                self.client_var(i as i32);
                changed = true;
            }
        }
        if changed {
            self.redraw_side = true;
        }
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_varp_sync();
        R289Publication {
            varp: true,
            ..Default::default()
        }
    }

    pub(crate) fn apply_update_stat_289(&mut self, stat: i32, xp: i32, level: i32) {
        self.redraw_side = true;
        if let Some(index) = usize::try_from(stat)
            .ok()
            .filter(|&i| i < self.stat_xp.len())
        {
            self.stat_xp[index] = xp;
            self.stat_effective_level[index] = level;
            let mut base = 1;
            for (i, threshold) in level_experience().iter().enumerate().take(98) {
                if xp >= *threshold {
                    base = (i + 2) as i32;
                }
            }
            self.stat_base_level[index] = base;
            #[cfg(feature = "scenario-observe")]
            self.observe_decoded_stat(stat, level, xp);
        }
    }

    pub(crate) fn apply_interface_operation_289(
        &mut self,
        operation: R289InterfaceOperation,
    ) -> R289Publication {
        match &operation {
            R289InterfaceOperation::IfSetTab { .. }
            | R289InterfaceOperation::IfSetHide { .. }
            | R289InterfaceOperation::IfSetPosition { .. }
            | R289InterfaceOperation::IfSetModel { .. }
            | R289InterfaceOperation::IfSetNpcHead { .. }
            | R289InterfaceOperation::IfSetAnim { .. }
            | R289InterfaceOperation::IfSetColour { .. } => {
                interface_fields::apply_basic(self, operation);
            }
            R289InterfaceOperation::IfSetText { .. }
            | R289InterfaceOperation::IfSetScrollPos { .. }
            | R289InterfaceOperation::IfSetObject { .. }
            | R289InterfaceOperation::IfSetPlayerHead(_) => {
                interface_fields::apply_content(self, operation);
            }
            _ => {
                interface_open::apply(self, operation);
            }
        }
        R289Publication {
            iface: true,
            ..Default::default()
        }
    }

    pub(crate) fn apply_last_login_info(&mut self, info: LastLoginInfo) -> R289Publication {
        self.last_login_ip = info.ip;
        self.days_since_login = info.days;
        self.days_since_recovery_change = info.recovery_days;
        self.last_login_message_count = info.messages;
        self.members_warning = info.members_warning;
        self.last_login_dns_display = None;
        self.welcome_interface_id = -1;
        let mut publication = R289Publication::default();
        if self.last_login_ip != 0 && self.main_modal_id == -1 {
            // Java method110, not the inbound IF_CLOSE operation: emit the
            // close acknowledgement, retain count-dialog state, and only
            // clear resumed pause when a side/chat modal was closed.
            self.out.p1_enc(self.client_opcode(ClientProt::CLOSE_MODAL));
            if self.side_modal_id != -1 {
                self.side_modal_id = -1;
                self.redraw_side = true;
                self.redraw_icons = true;
                self.resumed_pause_button = false;
            }
            if self.chat_modal_id != -1 {
                self.chat_modal_id = -1;
                self.redraw_chat = true;
                self.resumed_pause_button = false;
            }
            // Closing alone is an iface effect, even with no matching welcome
            // component. Conservative once-per-operation publication also
            // covers the report state reset and an already-closed UI.
            publication.iface = true;
            let client_code = if self.days_since_recovery_change != 201 || self.members_warning == 1
            {
                655
            } else {
                650
            };
            self.welcome_interface_id = self
                .ifaces
                .iter()
                .flatten()
                .find(|component| component.client_code == client_code)
                .map(|component| component.layer_id)
                .unwrap_or(-1);
            if self.welcome_interface_id != -1 {
                self.main_modal_id = self.welcome_interface_id;
            }
            self.report_abuse_input.clear();
            self.report_abuse_mute_option = false;
        }
        publication
    }
}
