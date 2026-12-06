use super::*;

impl FixtureDefinitions {
    /// Read-only control for the ordered File closure barrier: the ordinary
    /// `option_run` varp. The loader already refused a varp/varbit name
    /// collision, so `getvar` takes its read-only varp branch
    /// (`ClientCheatHandler.ts:279-318`), never the protected-varbit branch.
    pub fn barrier_varp(&self) -> Result<&str, String> {
        let definition = self
            .variables
            .get("option_run")
            .filter(|definition| {
                definition.start_bit.is_none() && definition.kind == VariableKind::Integer
            })
            .ok_or("selected content has no ordinary option_run varp for the closure barrier")?;
        Ok(&definition.name)
    }

    /// Resolve the exact observer domains before the host arms the adapter.
    pub fn selection(
        &self,
        operation: BuiltinSeed,
        args: &Map<String, Value>,
    ) -> Result<DecodedDomainSelection, String> {
        Ok(self.prepare_seed(operation, args)?.domain_selection())
    }

    /// Resolve the domains for a read-only `server_var` predicate.
    pub fn server_var_selection(
        &self,
        args: &Map<String, Value>,
    ) -> Result<DecodedDomainSelection, String> {
        self.prepare_getvar(args)?;
        Ok(DecodedDomainSelection::new())
    }

    /// Send one fixed built-in seed at the caller's pre-send watermark.
    pub fn start(
        &self,
        client: &mut Client,
        snapshot: &GameSnapshot,
        game_data: &Arc<SelectedGameData>,
        request: SeedRequest<'_>,
        watermark: ScenarioObserveWatermark,
    ) -> Result<PendingSeed, String> {
        let SeedRequest {
            operation,
            args,
            why,
            policy,
        } = request;
        validate_reason(why)?;
        require_ingame_snapshot(snapshot)?;
        if game_data.revision() != self.revision {
            return Err("selected game data revision does not match fixture definitions".into());
        }
        let prepared = self.prepare_seed(operation, args)?;
        let start_tick = snapshot.tick();
        let chat_sequence = chat_head_sequence(snapshot);
        let (action, tick_budget) = match prepared {
            PreparedSeed::Teleport { x, z, level } => {
                start_teleport(client, snapshot, x, z, level)?
            }
            PreparedSeed::Give {
                alias,
                item_id,
                count,
            } => start_give(client, snapshot, game_data, alias, item_id, count)?,
            PreparedSeed::GiveBank {
                alias,
                item_id,
                count,
            } => start_give_bank(client, game_data, policy, alias, item_id, count)?,
            PreparedSeed::ClearInventory => start_clear_inventory(client, snapshot)?,
            PreparedSeed::ClearBank => start_clear_bank(client, snapshot, policy)?,
            PreparedSeed::SetStat {
                skill,
                skill_id,
                level,
                xp_tenths,
            } => start_set_stat(client, snapshot, skill, skill_id, level, xp_tenths)?,
            PreparedSeed::ResetAndAdvanceStat {
                skill,
                skill_id,
                level,
                xp_tenths,
            } => start_advance_stat(client, snapshot, skill, skill_id, level, xp_tenths)?,
            PreparedSeed::SetVar {
                variable,
                value,
                confirmation,
            } => start_set_var(
                client,
                snapshot,
                variable,
                value,
                confirmation,
                chat_sequence,
            )?,
            PreparedSeed::EnergyFullRunOn {
                run_varp_id,
                run_on_value,
            } => start_energy_full_run_on(client, snapshot, run_varp_id, run_on_value)?,
        };

        Ok(PendingSeed {
            operation,
            why: why.to_owned().into_boxed_str(),
            artifact_sha256: self.artifact_sha256.clone().into_boxed_str(),
            baseline: watermark,
            start_tick,
            chat_sequence,
            tick_budget,
            action,
        })
    }

    /// Send one ordinary `getvar` query for a `server_var` predicate.
    pub fn start_server_var(
        &self,
        client: &mut Client,
        snapshot: &GameSnapshot,
        args: &Map<String, Value>,
        why: &str,
        watermark: ScenarioObserveWatermark,
    ) -> Result<PendingGetvar, String> {
        validate_reason(why)?;
        require_ingame_snapshot(snapshot)?;
        let (definition, expected) = self.prepare_getvar(args)?;
        if definition.protect && definition.start_bit.is_some() {
            require_fixture_idle(snapshot)?;
        }
        let command = checked_command(format!("getvar {}", definition.name))?;
        let chat_sequence = chat_head_sequence(snapshot);
        send_cheat_once(client, &command)?;
        Ok(PendingGetvar {
            why: why.to_owned().into_boxed_str(),
            artifact_sha256: self.artifact_sha256.clone().into_boxed_str(),
            baseline: watermark,
            start_tick: snapshot.tick(),
            tick_budget: DEFAULT_OBSERVED_TICK_BUDGET,
            command,
            definition: definition.clone(),
            readback: GetVarWait::new(&definition.name, expected, chat_sequence),
            reply: None,
        })
    }
}

/// `tele` takes the plane, map square and local tile (ClientCheatHandler `tele`).
fn start_teleport(
    client: &mut Client,
    snapshot: &GameSnapshot,
    x: i32,
    z: i32,
    level: i32,
) -> Result<(PendingAction, u32), String> {
    require_fixture_idle(snapshot)?;
    // ClientCheatHandler `tele`: plane, map square, local tile.
    let command = checked_command(format!(
        "tele {level},{},{},{},{}",
        x >> 6,
        z >> 6,
        x & 63,
        z & 63,
    ))?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::Teleport {
            x,
            z,
            level,
            command,
        },
        TELEPORT_OBSERVED_TICK_BUDGET,
    ))
}

/// Resolves a seed item alias against the selected game data and checks its id.
fn require_selected_item(
    game_data: &SelectedGameData,
    alias: &str,
    item_id: i32,
) -> Result<(), String> {
    let selected = game_data
        .item_by_alias(alias)
        .ok_or_else(|| "item alias is absent from selected game data".to_string())?;
    if selected.id != item_id {
        return Err("item alias id does not match selected server data".into());
    }
    Ok(())
}

fn start_give(
    client: &mut Client,
    snapshot: &GameSnapshot,
    game_data: &SelectedGameData,
    alias: String,
    item_id: i32,
    count: i32,
) -> Result<(PendingAction, u32), String> {
    require_inventory_ready(snapshot)?;
    require_selected_item(game_data, &alias, item_id)?;
    let before_count = inventory_count(snapshot, item_id)?;
    let command = checked_command(format!("give {alias} {count}"))?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::Give {
            alias,
            item_id,
            count,
            before_count,
            command,
            receipt: None,
        },
        DEFAULT_OBSERVED_TICK_BUDGET,
    ))
}

fn start_give_bank(
    client: &mut Client,
    game_data: &SelectedGameData,
    policy: SeedPolicy,
    alias: String,
    item_id: i32,
    count: i32,
) -> Result<(PendingAction, u32), String> {
    if policy == SeedPolicy::ConfirmedOnly {
        return Err("give_bank is unconfirmed and confirmed-only policy refuses it".into());
    }
    require_selected_item(game_data, &alias, item_id)?;
    let command = checked_command(format!("givebank {alias} {count}"))?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::GiveBank {
            alias,
            item_id,
            count,
            command,
        },
        BANK_UNCONFIRMED_OBSERVED_TICKS,
    ))
}

fn start_clear_inventory(
    client: &mut Client,
    snapshot: &GameSnapshot,
) -> Result<(PendingAction, u32), String> {
    require_inventory_ready(snapshot)?;
    let command = checked_command("~clearinv".to_string())?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::ClearInventory {
            command,
            reply: None,
            receipt: None,
        },
        DEFAULT_OBSERVED_TICK_BUDGET,
    ))
}

fn start_clear_bank(
    client: &mut Client,
    snapshot: &GameSnapshot,
    policy: SeedPolicy,
) -> Result<(PendingAction, u32), String> {
    if policy == SeedPolicy::ConfirmedOnly {
        return Err("clear_bank is unconfirmed and confirmed-only policy refuses it".into());
    }
    require_fixture_idle(snapshot)?;
    let command = checked_command("~clearbank".to_string())?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::ClearBank { command },
        BANK_UNCONFIRMED_OBSERVED_TICKS,
    ))
}

fn start_set_stat(
    client: &mut Client,
    snapshot: &GameSnapshot,
    skill: String,
    skill_id: i32,
    level: i32,
    xp_tenths: i32,
) -> Result<(PendingAction, u32), String> {
    require_snapshot_skill(snapshot, skill_id, &skill)?;
    let command = checked_command(format!("setstat {skill} {level}"))?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::Stat {
            skill,
            skill_id,
            level,
            xp_wire: xp_tenths / 10,
            command,
            receipt: None,
        },
        DEFAULT_OBSERVED_TICK_BUDGET,
    ))
}

fn start_advance_stat(
    client: &mut Client,
    snapshot: &GameSnapshot,
    skill: String,
    skill_id: i32,
    level: i32,
    xp_tenths: i32,
) -> Result<(PendingAction, u32), String> {
    require_fixture_idle(snapshot)?;
    require_snapshot_skill(snapshot, skill_id, &skill)?;
    let command = checked_command(format!("advancestat {skill} {level}"))?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::Stat {
            skill,
            skill_id,
            level,
            xp_wire: xp_tenths / 10,
            command,
            receipt: None,
        },
        DEFAULT_OBSERVED_TICK_BUDGET,
    ))
}

fn start_set_var(
    client: &mut Client,
    snapshot: &GameSnapshot,
    variable: VariableDefinition,
    value: i32,
    confirmation: SetVarConfirmation,
    chat_sequence: Option<i32>,
) -> Result<(PendingAction, u32), String> {
    if variable.protect {
        require_fixture_idle(snapshot)?;
    }
    if confirmation == SetVarConfirmation::Operation && !variable.transmit {
        return Err("set_var operation confirmation requires a transmitting base varp".into());
    }
    let set_command = checked_command(format!("setvar {} {value}", variable.name))?;
    let get_command = checked_command(format!("getvar {}", variable.name))?;
    send_cheat_once(client, &set_command)?;
    send_cheat_once(client, &get_command)?;
    let readback = GetVarWait::new(&variable.name, ExpectedValue::Integer(value), chat_sequence);
    Ok((
        PendingAction::SetVar {
            variable,
            value,
            confirmation,
            set_command,
            get_command,
            readback,
            readback_reply: None,
            receipt: None,
        },
        DEFAULT_OBSERVED_TICK_BUDGET,
    ))
}

fn start_energy_full_run_on(
    client: &mut Client,
    snapshot: &GameSnapshot,
    run_varp_id: i32,
    run_on_value: i32,
) -> Result<(PendingAction, u32), String> {
    require_fixture_idle(snapshot)?;
    let command = checked_command("~energy".to_string())?;
    send_cheat_once(client, &command)?;
    Ok((
        PendingAction::EnergyFullRunOn {
            command,
            run_varp_id,
            run_on_value,
            reply: None,
            receipt: None,
        },
        DEFAULT_OBSERVED_TICK_BUDGET,
    ))
}
