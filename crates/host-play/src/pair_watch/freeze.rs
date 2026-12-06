use super::*;
use script::StartLoadError::{Refused, Waiting};

/// Freezes a prepared pair into its witness, or says why it must wait or is refused.
pub(super) fn freeze_pair(
    case: PairCase,
    a: &SlotReady,
    b: &SlotReady,
) -> Result<PairRuntimeWitness, script::StartLoadError> {
    if a.settings.is_empty() != b.settings.is_empty() {
        return Err(Refused(
            "pair settings must be prepared for both slots or neither".into(),
        ));
    }
    let a_settings = freeze_slot_settings(case, a, &b.account).map_err(Refused)?;
    let b_settings = freeze_slot_settings(case, b, &a.account).map_err(Refused)?;
    match case {
        PairCase::Air => freeze_air(a, b, a_settings, b_settings),
        PairCase::Mule => freeze_mule(a, b, a_settings, b_settings),
        PairCase::Flax => freeze_flax(a, b, a_settings, b_settings),
        PairCase::Duel => freeze_duel(a, b, a_settings, b_settings),
    }
}

fn freeze_air(
    a: &SlotReady,
    b: &SlotReady,
    a_settings: Map<String, Value>,
    b_settings: Map<String, Value>,
) -> Result<PairRuntimeWitness, script::StartLoadError> {
    let (a_obs, b_obs) = published_pair(a.latest_air.as_ref(), b.latest_air.as_ref())?;
    validate_pair_start_context(
        &a.account,
        BaselineAttachment {
            ingame: a_obs.ingame,
            scene_state: a_obs.scene_state,
            inventory_tab_available: a_obs.inventory_tab_available,
            player: a_obs.player.as_deref(),
        },
        &a_obs,
    )?;
    validate_pair_start_context(
        &b.account,
        BaselineAttachment {
            ingame: b_obs.ingame,
            scene_state: b_obs.scene_state,
            inventory_tab_available: b_obs.inventory_tab_available,
            player: b_obs.player.as_deref(),
        },
        &b_obs,
    )?;
    air_prepared_current(AirRole::Master, &a.account, &a_obs).map_err(Waiting)?;
    air_prepared_current(AirRole::Runner, &b.account, &b_obs).map_err(Waiting)?;
    Ok(PairRuntimeWitness::Air(Box::new(AirPairWitness {
        master: AirSlotRecord::new(
            AirRole::Master,
            a.account.clone(),
            a.account.clone(),
            b.account.clone(),
            a_settings,
            a_obs,
        ),
        runner: AirSlotRecord::new(
            AirRole::Runner,
            b.account.clone(),
            b.account.clone(),
            a.account.clone(),
            b_settings,
            b_obs,
        ),
    })))
}

fn freeze_mule(
    a: &SlotReady,
    b: &SlotReady,
    a_settings: Map<String, Value>,
    b_settings: Map<String, Value>,
) -> Result<PairRuntimeWitness, script::StartLoadError> {
    let (a_obs, b_obs) = published_pair(a.latest_air.as_ref(), b.latest_air.as_ref())?;
    validate_pair_start_context(
        &a.account,
        BaselineAttachment {
            ingame: a_obs.ingame,
            scene_state: a_obs.scene_state,
            inventory_tab_available: a_obs.inventory_tab_available,
            player: a_obs.player.as_deref(),
        },
        &a_obs,
    )?;
    validate_pair_start_context(
        &b.account,
        BaselineAttachment {
            ingame: b_obs.ingame,
            scene_state: b_obs.scene_state,
            inventory_tab_available: b_obs.inventory_tab_available,
            player: b_obs.player.as_deref(),
        },
        &b_obs,
    )?;
    mule_prepared_current(MuleRole::Crafter, &a.account, &a_obs).map_err(Waiting)?;
    mule_prepared_current(MuleRole::Mule, &b.account, &b_obs).map_err(Waiting)?;
    Ok(PairRuntimeWitness::Mule(Box::new(MulePairWitness {
        crafter: MuleSlotRecord::new(
            MuleRole::Crafter,
            a.account.clone(),
            a.account.clone(),
            b.account.clone(),
            a_settings,
            a_obs,
        ),
        mule: MuleSlotRecord::new(
            MuleRole::Mule,
            b.account.clone(),
            b.account.clone(),
            a.account.clone(),
            b_settings,
            b_obs,
        ),
    })))
}

fn freeze_flax(
    a: &SlotReady,
    b: &SlotReady,
    a_settings: Map<String, Value>,
    b_settings: Map<String, Value>,
) -> Result<PairRuntimeWitness, script::StartLoadError> {
    let (a_obs, b_obs) = published_pair(a.latest_flax.as_ref(), b.latest_flax.as_ref())?;
    validate_pair_start_context(
        &a.account,
        BaselineAttachment {
            ingame: a_obs.ingame,
            scene_state: a_obs.scene_state,
            inventory_tab_available: a_obs.inventory_tab_available,
            player: a_obs.player.as_deref(),
        },
        &a_obs,
    )?;
    validate_pair_start_context(
        &b.account,
        BaselineAttachment {
            ingame: b_obs.ingame,
            scene_state: b_obs.scene_state,
            inventory_tab_available: b_obs.inventory_tab_available,
            player: b_obs.player.as_deref(),
        },
        &b_obs,
    )?;
    flax_prepared_current(FlaxRole::Runner, &a.account, &a_obs).map_err(Waiting)?;
    flax_prepared_current(FlaxRole::Spinner, &b.account, &b_obs).map_err(Waiting)?;
    Ok(PairRuntimeWitness::Flax(Box::new(FlaxPairWitness {
        runner: FlaxSlotRecord::new(
            FlaxRole::Runner,
            a.account.clone(),
            a.account.clone(),
            b.account.clone(),
            a_settings,
            a_obs,
        ),
        spinner: FlaxSlotRecord::new(
            FlaxRole::Spinner,
            b.account.clone(),
            b.account.clone(),
            a.account.clone(),
            b_settings,
            b_obs,
        ),
    })))
}

fn freeze_duel(
    a: &SlotReady,
    b: &SlotReady,
    a_settings: Map<String, Value>,
    b_settings: Map<String, Value>,
) -> Result<PairRuntimeWitness, script::StartLoadError> {
    let (a_obs, b_obs) = published_pair(a.latest_duel.as_ref(), b.latest_duel.as_ref())?;
    validate_pair_start_context(
        &a.account,
        BaselineAttachment {
            ingame: a_obs.ingame,
            scene_state: a_obs.scene_state,
            inventory_tab_available: a_obs.inventory_tab_available,
            player: a_obs.player.as_deref(),
        },
        &a_obs,
    )?;
    validate_pair_start_context(
        &b.account,
        BaselineAttachment {
            ingame: b_obs.ingame,
            scene_state: b_obs.scene_state,
            inventory_tab_available: b_obs.inventory_tab_available,
            player: b_obs.player.as_deref(),
        },
        &b_obs,
    )?;
    duel_prepared_current(&a.account, &a_obs).map_err(Waiting)?;
    duel_prepared_current(&b.account, &b_obs).map_err(Waiting)?;
    Ok(PairRuntimeWitness::Duel(Box::new(DuelPairWitness {
        a: DuelSlotRecord::new(
            a.account.clone(),
            a.account.clone(),
            b.account.clone(),
            a_settings,
            a_obs,
        ),
        b: DuelSlotRecord::new(
            b.account.clone(),
            b.account.clone(),
            a.account.clone(),
            b_settings,
            b_obs,
        ),
    })))
}

/// Both slots' latest pre-Start observations, or the wait for them.
fn published_pair<T: Clone>(
    a: Option<&T>,
    b: Option<&T>,
) -> Result<(T, T), script::StartLoadError> {
    match (a, b) {
        (Some(a), Some(b)) => Ok((a.clone(), b.clone())),
        _ => Err(Waiting(
            "pair core has no published pre-Start observation".into(),
        )),
    }
}

fn validate_pair_start_context(
    expected_player: &str,
    attachment: BaselineAttachment<'_>,
    observation: &impl std::fmt::Debug,
) -> Result<(), script::StartLoadError> {
    if !attachment.ingame || attachment.scene_state != 2 {
        return Err(Waiting(format!(
            "Start baseline is not attached ingame scene2: {observation:?}"
        )));
    }
    if !attachment.inventory_tab_available {
        return Err(Waiting(
            "Start baseline inventory tab is not bound after relog".into(),
        ));
    }
    let player = attachment
        .player
        .ok_or_else(|| Waiting("Start baseline has no local player".into()))?;
    if !account_identity_eq(player, expected_player) {
        return Err(Refused(format!(
            "Start baseline player {player:?} is not fresh account {expected_player:?}"
        )));
    }
    Ok(())
}
