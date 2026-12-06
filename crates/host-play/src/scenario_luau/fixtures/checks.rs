use super::*;

pub(in crate::scenario_luau) fn check_watermark(
    baseline: &ScenarioObserveWatermark,
    current: &ScenarioObserveWatermark,
) -> Result<(), String> {
    if baseline.session != current.session || baseline.client_session != current.client_session {
        return Err("fixture operation crossed a client session boundary".into());
    }
    if current.source_serial < baseline.source_serial
        || current.application_serial < baseline.application_serial
    {
        return Err("fixture observer watermark moved backward".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) struct SetVarReadback<'a> {
    pub(super) reply: &'a GetVarReply,
    pub(super) base_varp_value: Option<i32>,
    pub(super) receipt: Option<&'a VarpObservation>,
}

pub(in crate::scenario_luau) fn set_var_result(
    pending: &PendingSeed,
    variable: &VariableDefinition,
    value: i32,
    confirmation: SetVarConfirmation,
    commands: [&str; 2],
    readback: SetVarReadback<'_>,
) -> Value {
    let SetVarReadback {
        reply,
        base_varp_value,
        receipt,
    } = readback;
    let client_value = base_varp_value.map(|base_value| {
        json!({
            "base_varp": variable.base_varp,
            "base_value": base_value,
            "value": variable.decode_value(base_value).unwrap_or(base_value),
            "receipt": receipt.map(varp_receipt_json),
        })
    });
    json!({
        "operation": pending.operation.name(),
        "status": "confirmed",
        "confirmation": match confirmation {
            SetVarConfirmation::State => "established-state",
            SetVarConfirmation::Operation => "confirmed-operation",
        },
        "why": pending.why.as_ref(),
        "requested": {
            "name": variable.name,
            "id": variable.id,
            "base_varp": variable.base_varp,
            "value": value,
            "confirmation": match confirmation {
                SetVarConfirmation::State => "state",
                SetVarConfirmation::Operation => "operation",
            },
        },
        "commands": commands,
        "send": "sent",
        "getvar_reply": reply.line,
        "getvar_sequence": reply.sequence,
        "client_value": client_value,
        "protected_variable_effects_observed": variable.protect,
        "artifact_sha256": pending.artifact_sha256.as_ref(),
    })
}

pub(in crate::scenario_luau) fn snapshot_base_varp_value(
    variable: &VariableDefinition,
    snapshot: &GameSnapshot,
) -> Option<i32> {
    snapshot
        .varps()
        .iter()
        .find(|row| row.index == variable.base_varp)
        .map(|row| row.value)
}

pub(in crate::scenario_luau) fn variable_value_matches(
    variable: &VariableDefinition,
    requested: i32,
    base_value: i32,
) -> bool {
    match variable.start_bit {
        None => base_value == requested,
        Some(_) => variable.decode_value(base_value) == Some(requested),
    }
}

pub(in crate::scenario_luau) fn varp_state_matches(
    variable: &VariableDefinition,
    requested: i32,
    receipt: &VarpObservation,
    snapshot: &GameSnapshot,
) -> bool {
    receipt.id == variable.base_varp
        && snapshot_base_varp_value(variable, snapshot) == Some(receipt.value)
        && variable_value_matches(variable, requested, receipt.value)
}

pub(in crate::scenario_luau) fn snapshot_stat_matches(
    snapshot: &GameSnapshot,
    skill_id: i32,
    level: i32,
    xp_wire: i32,
) -> bool {
    snapshot.stats().iter().any(|stat| {
        stat.index == skill_id
            && stat.used
            && stat.effective == level
            && stat.base == level
            && stat.xp == xp_wire
    })
}

pub(in crate::scenario_luau) fn require_snapshot_skill(
    snapshot: &GameSnapshot,
    skill_id: i32,
    name: &str,
) -> Result<(), String> {
    let index = usize::try_from(skill_id).map_err(|_| "invalid selected skill id".to_string())?;
    if !snapshot::stat_used(index) || snapshot::stat_name(index) != name {
        return Err("selected engine skill does not match the client skill table".into());
    }
    if !snapshot
        .stats()
        .iter()
        .any(|stat| stat.index == skill_id && stat.used && stat.name == name)
    {
        return Err("selected skill is absent from the current client snapshot".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) fn teleport_state_matches(
    snapshot: &GameSnapshot,
    x: i32,
    z: i32,
    level: i32,
) -> bool {
    if !snapshot.ingame() || snapshot.scene_state() != 2 || !snapshot.scene().available {
        return false;
    }
    let Some((actual_x, actual_z, _)) = snapshot.tile() else {
        return false;
    };
    let scene = snapshot.scene();
    let inside_scene = match (
        scene.base_x.checked_add(scene.width),
        scene.base_z.checked_add(scene.height),
    ) {
        (Some(max_x), Some(max_z)) => {
            actual_x >= scene.base_x
                && actual_x < max_x
                && actual_z >= scene.base_z
                && actual_z < max_z
        }
        _ => false,
    };
    actual_x == x
        && actual_z == z
        && scene.level == level
        && inside_scene
        && snapshot
            .local_player()
            .is_some_and(|player| !player.player.actor.moving)
        && interfaces_closed(snapshot)
        && snapshot.map_flag().is_none()
}

pub(in crate::scenario_luau) fn require_fixture_idle(
    snapshot: &GameSnapshot,
) -> Result<(), String> {
    if snapshot.modals().main >= 0 || snapshot.modals().chat >= 0 {
        return Err("fixture command requires no main or chat modal".into());
    }
    if snapshot
        .local_player()
        .is_none_or(|player| player.player.actor.moving)
    {
        return Err("fixture command requires a stationary local player".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) fn protected_effects_match(
    variable: &VariableDefinition,
    snapshot: &GameSnapshot,
) -> bool {
    if variable.protect {
        interfaces_closed(snapshot) && snapshot.map_flag().is_none()
    } else {
        true
    }
}

pub(in crate::scenario_luau) fn interfaces_closed(snapshot: &GameSnapshot) -> bool {
    snapshot.modals().main < 0 && snapshot.modals().side < 0 && snapshot.modals().chat < 0
}

pub(in crate::scenario_luau) fn require_inventory_ready(
    snapshot: &GameSnapshot,
) -> Result<(), String> {
    if snapshot.inventory_size() <= 0 {
        return Err("carried inventory is not present in the current snapshot".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) fn require_ingame_snapshot(
    snapshot: &GameSnapshot,
) -> Result<(), String> {
    if !snapshot.attached() || !snapshot.ingame() || snapshot.local_player().is_none() {
        return Err("fixture command requires an attached in-game local player".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) fn inventory_count(
    snapshot: &GameSnapshot,
    item_id: i32,
) -> Result<i64, String> {
    let mut total = 0_i64;
    for (id, count) in snapshot.inv().iter() {
        if *id == item_id {
            total = total
                .checked_add(i64::from(*count))
                .ok_or_else(|| "carried inventory count overflowed".to_string())?;
        }
    }
    Ok(total)
}

pub(in crate::scenario_luau) fn chat_head_sequence(snapshot: &GameSnapshot) -> Option<i32> {
    snapshot.chat_lines().first().map(|line| line.sequence)
}

pub(in crate::scenario_luau) fn sequence_after(sequence: i32, baseline: Option<i32>) -> bool {
    match baseline {
        Some(baseline) => sequence.wrapping_sub(baseline) > 0,
        None => true,
    }
}

pub(in crate::scenario_luau) fn has_fresh_access_refusal(
    snapshot: &GameSnapshot,
    baseline: Option<i32>,
) -> bool {
    snapshot.chat_lines().iter().any(|line| {
        line.type_ == 0 && sequence_after(line.sequence, baseline) && line.text == ACCESS_REFUSAL
    })
}

pub(in crate::scenario_luau) fn find_fresh_exact_chat(
    snapshot: &GameSnapshot,
    baseline: Option<i32>,
    expected: &str,
) -> Result<Option<ChatObservation>, String> {
    let mut found = None;
    for line in snapshot.chat_lines() {
        if line.type_ != 0 || !sequence_after(line.sequence, baseline) || line.text != expected {
            continue;
        }
        if found.is_some() {
            return Err("multiple fresh exact fixture replies make the result ambiguous".into());
        }
        found = Some(ChatObservation {
            line: line.text.clone(),
            sequence: line.sequence,
        });
    }
    Ok(found)
}

pub(in crate::scenario_luau) fn unconfirmed_bank_result(
    pending: &PendingSeed,
    command: &str,
    requested: Value,
    elapsed: u32,
) -> Value {
    json!({
        "operation": pending.operation.name(),
        "status": "unconfirmed",
        "confirmation": "unconfirmed",
        "why": pending.why.as_ref(),
        "requested": requested,
        "command": command,
        "send": "sent",
        "observed_ticks": elapsed,
        "effect_confirmed": false,
        "artifact_sha256": pending.artifact_sha256.as_ref(),
    })
}
