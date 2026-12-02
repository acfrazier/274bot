use super::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairWatchStatus {
    Disabled,
    Ready,
    Running,
    Qualified,
    Failed,
}

#[derive(Clone, Default)]
pub struct PairWatch {
    active: Arc<AtomicBool>,
    inner: Arc<Mutex<PairWatchState>>,
}

struct SlotReady {
    account: String,
    peer: String,
    settings: Map<String, Value>,
    latest_air: Option<AirObservation>,
    latest_flax: Option<FlaxObservation>,
    latest_duel: Option<DuelObservation>,
    weapon_id: i32,
}

enum PairRuntimeWitness {
    Air(Box<AirPairWitness>),
    Mule(Box<MulePairWitness>),
    Flax(Box<FlaxPairWitness>),
    Duel(Box<DuelPairWitness>),
}

#[derive(Default)]
enum PairWatchState {
    #[default]
    Disabled,
    Ready {
        case: PairCase,
        a: Box<SlotReady>,
        b: Box<SlotReady>,
    },
    Running {
        a_account: String,
        b_account: String,
        witness: PairRuntimeWitness,
        duel_weapon_id: i32,
        ready_for_retry: Option<(PairCase, Box<SlotReady>, Box<SlotReady>)>,
    },
    Qualified {
        evidence: Arc<Value>,
    },
    Failed {
        error: String,
        evidence: Option<Value>,
    },
}

impl PairWatch {
    pub fn configure(
        &self,
        case: PairCase,
        account_a: impl Into<String>,
        account_b: impl Into<String>,
    ) {
        let a = account_a.into();
        let b = account_b.into();
        *self.inner.lock().expect("inner mutex poisoned") = PairWatchState::Ready {
            case,
            a: Box::new(SlotReady {
                account: a.clone(),
                peer: b.clone(),
                settings: Map::new(),
                latest_air: None,
                latest_flax: None,
                latest_duel: None,
                weapon_id: 0,
            }),
            b: Box::new(SlotReady {
                account: b,
                peer: a,
                settings: Map::new(),
                latest_air: None,
                latest_flax: None,
                latest_duel: None,
                weapon_id: 0,
            }),
        };
        self.active.store(true, Ordering::Release);
    }

    /// Carry the actual per-slot bags constructed for Start through the
    /// owned watch so freeze/receipt do not invent empty settings.
    pub fn install_prepared_settings(
        &self,
        account_a: &str,
        bag_a: Map<String, Value>,
        account_b: &str,
        bag_b: Map<String, Value>,
    ) -> Result<(), String> {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        match &mut *state {
            PairWatchState::Ready { case, a, b }
                if a.account == account_a && b.account == account_b =>
            {
                prepared_settings_match(*case, account_a, account_b, &bag_a)?;
                prepared_settings_match(*case, account_b, account_a, &bag_b)?;
                a.settings = bag_a;
                b.settings = bag_b;
                Ok(())
            }
            PairWatchState::Ready { a, b, .. } => Err(format!(
                "pair settings slots {account_a:?}/{account_b:?} are not configured accounts {:?}/{:?}",
                a.account, b.account
            )),
            _ => Err("pair settings can only be installed on a configured ready pair".into()),
        }
    }

    /// Bind the selected-revision bronze scimitar id so snapshot
    /// observations can check the actual equipped weapon. Counterpart
    /// identity is already the other configured account.
    pub fn install_duel_weapon(&self, weapon_id: i32) -> Result<(), String> {
        if weapon_id <= 0 {
            return Err("Duel weapon id must come from the selected cache".into());
        }
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        match &mut *state {
            PairWatchState::Ready {
                case: PairCase::Duel,
                a,
                b,
            } => {
                a.weapon_id = weapon_id;
                b.weapon_id = weapon_id;
                Ok(())
            }
            PairWatchState::Ready { case, .. } => {
                Err(format!("Duel weapon is not used for headed {case:?} cells"))
            }
            _ => Err("Duel weapon can only be installed on a configured ready pair".into()),
        }
    }

    pub fn clear(&self) {
        self.active.store(false, Ordering::Release);
        *self.inner.lock().expect("inner mutex poisoned") = PairWatchState::Disabled;
    }

    pub fn configured(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn barrier(&self) -> StartBarrier {
        let state = self.inner.lock().expect("inner mutex poisoned");
        match &*state {
            PairWatchState::Disabled => StartBarrier::Wait,
            PairWatchState::Ready { case, a, b } => {
                let a_ok = slot_prepared(*case, true, a);
                let b_ok = slot_prepared(*case, false, b);
                shared_start_barrier(StartBarrierInput {
                    a_prepared: a_ok,
                    b_prepared: b_ok,
                    a_started: false,
                    b_started: false,
                    a_wait_ack: false,
                    b_wait_ack: false,
                    a_current_ok: a_ok,
                    b_current_ok: b_ok,
                })
            }
            PairWatchState::Running { .. }
            | PairWatchState::Qualified { .. }
            | PairWatchState::Failed { .. } => StartBarrier::Wait,
        }
    }

    /// Missing publication and case readiness remain retryable; identity and
    /// settings mismatches refuse Start.
    pub fn begin_shared_start(
        &self,
        account_a: &str,
        account_b: &str,
    ) -> Result<(), script::StartLoadError> {
        use script::StartLoadError::Refused;

        let mut state = self.inner.lock().expect("inner mutex poisoned");
        let current = std::mem::take(&mut *state);
        match current {
            PairWatchState::Disabled => {
                *state = PairWatchState::Disabled;
                Ok(())
            }
            PairWatchState::Ready { case, a, b }
                if a.account == account_a && b.account == account_b =>
            {
                match freeze_pair(case, &a, &b) {
                    Ok(witness) => {
                        *state = PairWatchState::Running {
                            a_account: account_a.to_string(),
                            b_account: account_b.to_string(),
                            witness,
                            duel_weapon_id: a.weapon_id,
                            ready_for_retry: Some((case, a, b)),
                        };
                        Ok(())
                    }
                    Err(error) => {
                        *state = PairWatchState::Ready { case, a, b };
                        Err(error)
                    }
                }
            }
            PairWatchState::Ready { case, a, b } => {
                let error = format!(
                    "pair core Start slots {account_a:?}/{account_b:?} are not configured accounts {:?}/{:?}",
                    a.account, b.account
                );
                *state = PairWatchState::Ready { case, a, b };
                Err(Refused(error))
            }
            other => {
                *state = other;
                Err(Refused("pair core Start was armed more than once".into()))
            }
        }
    }

    /// Restore the prepared pair after a retryable first-slot Start refusal.
    pub fn retry_start(&self) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        let current = std::mem::take(&mut *state);
        *state = match current {
            PairWatchState::Running {
                ready_for_retry: Some((case, a, b)),
                ..
            } => PairWatchState::Ready { case, a, b },
            other => other,
        };
    }

    /// Release the pre-Start pair snapshot after the first script is accepted.
    pub fn accept_start(&self) {
        if let PairWatchState::Running {
            ready_for_retry, ..
        } = &mut *self.inner.lock().expect("inner mutex poisoned")
        {
            *ready_for_retry = None;
        }
    }

    pub fn fail_start(&self, error: impl Into<String>) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        let current = std::mem::take(&mut *state);
        *state = match current {
            PairWatchState::Running { witness, .. } => PairWatchState::Failed {
                error: error.into(),
                evidence: Some(runtime_evidence(&witness)),
            },
            other => other,
        };
    }

    pub fn observe_air(&self, account: &str, observation: AirObservation, session_boundary: bool) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        observe_air_locked(&mut state, account, observation, session_boundary);
    }

    pub fn observe_flax(
        &self,
        account: &str,
        observation: FlaxObservation,
        session_boundary: bool,
    ) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        observe_flax_locked(&mut state, account, observation, session_boundary);
    }

    pub fn observe_duel(
        &self,
        account: &str,
        observation: DuelObservation,
        session_boundary: bool,
    ) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        observe_duel_locked(&mut state, account, observation, session_boundary);
    }

    pub fn observe_snapshot(&self, account: &str, snapshot: &GameSnapshot, session_boundary: bool) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        let dispatch = match &*state {
            PairWatchState::Ready { case, a, b }
                if a.account == account || b.account == account =>
            {
                let (peer, weapon_id) = if a.account == account {
                    (a.peer.clone(), a.weapon_id)
                } else {
                    (b.peer.clone(), b.weapon_id)
                };
                Some((*case, peer, weapon_id))
            }
            PairWatchState::Running {
                a_account,
                b_account,
                witness,
                duel_weapon_id,
                ..
            } if a_account == account || b_account == account => {
                let case = match witness {
                    PairRuntimeWitness::Air(_) => PairCase::Air,
                    PairRuntimeWitness::Mule(_) => PairCase::Mule,
                    PairRuntimeWitness::Flax(_) => PairCase::Flax,
                    PairRuntimeWitness::Duel(_) => PairCase::Duel,
                };
                let peer = match witness {
                    PairRuntimeWitness::Duel(pair) if a_account == account => {
                        pair.a.partner.clone()
                    }
                    PairRuntimeWitness::Duel(pair) => pair.b.partner.clone(),
                    _ => String::new(),
                };
                Some((case, peer, *duel_weapon_id))
            }
            _ => None,
        };
        let Some((case, peer, weapon_id)) = dispatch else {
            return;
        };
        match case {
            PairCase::Flax => {
                observe_flax_locked(
                    &mut state,
                    account,
                    FlaxObservation::from_snapshot(snapshot),
                    session_boundary,
                );
            }
            PairCase::Air | PairCase::Mule => {
                observe_air_locked(
                    &mut state,
                    account,
                    AirObservation::from_snapshot(snapshot),
                    session_boundary,
                );
            }
            PairCase::Duel => {
                observe_duel_locked(
                    &mut state,
                    account,
                    DuelObservation::from_snapshot(snapshot, &peer, weapon_id),
                    session_boundary,
                );
            }
        }
    }

    pub fn status(&self) -> PairWatchStatus {
        if !self.active.load(Ordering::Acquire) {
            return PairWatchStatus::Disabled;
        }
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        let should_cache = match &*state {
            PairWatchState::Running { witness, .. } => runtime_full_cycle(witness).is_ok(),
            _ => false,
        };
        if should_cache {
            let current = std::mem::take(&mut *state);
            if let PairWatchState::Running { witness, .. } = current {
                *state = PairWatchState::Qualified {
                    evidence: Arc::new(runtime_evidence(&witness)),
                };
            }
        }
        match &*state {
            PairWatchState::Disabled => PairWatchStatus::Disabled,
            PairWatchState::Ready { .. } => PairWatchStatus::Ready,
            PairWatchState::Running { .. } => PairWatchStatus::Running,
            PairWatchState::Qualified { .. } => PairWatchStatus::Qualified,
            PairWatchState::Failed { .. } => PairWatchStatus::Failed,
        }
    }

    pub fn failure(&self) -> Option<String> {
        match &*self.inner.lock().expect("inner mutex poisoned") {
            PairWatchState::Failed { error, .. } => Some(error.clone()),
            _ => None,
        }
    }

    pub fn qualify(&self) -> Result<Arc<Value>, String> {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        let current = std::mem::take(&mut *state);
        match current {
            PairWatchState::Running {
                a_account,
                b_account,
                witness,
                duel_weapon_id,
                ready_for_retry,
            } => match runtime_terminal_claim(&witness) {
                Ok(()) => {
                    let evidence = Arc::new(runtime_evidence(&witness));
                    *state = PairWatchState::Qualified {
                        evidence: Arc::clone(&evidence),
                    };
                    Ok(evidence)
                }
                Err(error) => {
                    *state = PairWatchState::Running {
                        a_account,
                        b_account,
                        witness,
                        duel_weapon_id,
                        ready_for_retry,
                    };
                    Err(error)
                }
            },
            PairWatchState::Qualified { evidence } => {
                let receipt = Arc::clone(&evidence);
                *state = PairWatchState::Qualified { evidence };
                Ok(receipt)
            }
            failed @ PairWatchState::Failed { .. } => {
                let error = match &failed {
                    PairWatchState::Failed { error, .. } => error.clone(),
                    _ => unreachable!(),
                };
                *state = failed;
                Err(error)
            }
            ready @ PairWatchState::Ready { .. } => {
                *state = ready;
                Err("pair core Start not observed".into())
            }
            PairWatchState::Disabled => {
                *state = PairWatchState::Disabled;
                Err("pair core watch disabled".into())
            }
        }
    }

    pub fn evidence(&self) -> Value {
        match &*self.inner.lock().expect("inner mutex poisoned") {
            PairWatchState::Disabled => json!({"phase": "disabled"}),
            PairWatchState::Ready { case, a, b } => json!({
                "phase": "ready",
                "case": case,
                "a": a.account,
                "b": b.account,
            }),
            PairWatchState::Running { witness, .. } => json!({
                "phase": "running",
                "witness": runtime_evidence(witness),
                "qualification": runtime_terminal_claim(witness).err(),
            }),
            PairWatchState::Qualified { evidence } => json!({
                "phase": "qualified",
                "receipt": evidence,
            }),
            PairWatchState::Failed { error, evidence } => json!({
                "phase": "failed",
                "error": error,
                "witness": evidence,
            }),
        }
    }
}

fn slot_prepared(case: PairCase, first: bool, slot: &SlotReady) -> bool {
    match case {
        PairCase::Air => slot.latest_air.as_ref().is_some_and(|obs| {
            air_prepared_current(
                if first {
                    AirRole::Master
                } else {
                    AirRole::Runner
                },
                &slot.account,
                obs,
            )
            .is_ok()
        }),
        PairCase::Mule => slot.latest_air.as_ref().is_some_and(|obs| {
            mule_prepared_current(
                if first {
                    MuleRole::Crafter
                } else {
                    MuleRole::Mule
                },
                &slot.account,
                obs,
            )
            .is_ok()
        }),
        PairCase::Flax => slot.latest_flax.as_ref().is_some_and(|obs| {
            flax_prepared_current(
                if first {
                    FlaxRole::Runner
                } else {
                    FlaxRole::Spinner
                },
                &slot.account,
                obs,
            )
            .is_ok()
        }),
        PairCase::Duel => slot
            .latest_duel
            .as_ref()
            .is_some_and(|obs| duel_prepared_current(&slot.account, obs).is_ok()),
    }
}

fn freeze_pair(
    case: PairCase,
    a: &SlotReady,
    b: &SlotReady,
) -> Result<PairRuntimeWitness, script::StartLoadError> {
    use script::StartLoadError::{Refused, Waiting};
    if a.settings.is_empty() != b.settings.is_empty() {
        return Err(Refused(
            "pair settings must be prepared for both slots or neither".into(),
        ));
    }
    let a_settings = freeze_slot_settings(case, a, &b.account).map_err(Refused)?;
    let b_settings = freeze_slot_settings(case, b, &a.account).map_err(Refused)?;
    match case {
        PairCase::Air => {
            let Some(a_obs) = a.latest_air.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            let Some(b_obs) = b.latest_air.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            validate_pair_start_context(
                &a.account,
                a_obs.ingame,
                a_obs.scene_state,
                a_obs.inventory_tab_available,
                a_obs.player.as_deref(),
                &a_obs,
            )?;
            validate_pair_start_context(
                &b.account,
                b_obs.ingame,
                b_obs.scene_state,
                b_obs.inventory_tab_available,
                b_obs.player.as_deref(),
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
        PairCase::Mule => {
            let Some(a_obs) = a.latest_air.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            let Some(b_obs) = b.latest_air.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            validate_pair_start_context(
                &a.account,
                a_obs.ingame,
                a_obs.scene_state,
                a_obs.inventory_tab_available,
                a_obs.player.as_deref(),
                &a_obs,
            )?;
            validate_pair_start_context(
                &b.account,
                b_obs.ingame,
                b_obs.scene_state,
                b_obs.inventory_tab_available,
                b_obs.player.as_deref(),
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
        PairCase::Flax => {
            let Some(a_obs) = a.latest_flax.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            let Some(b_obs) = b.latest_flax.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            validate_pair_start_context(
                &a.account,
                a_obs.ingame,
                a_obs.scene_state,
                a_obs.inventory_tab_available,
                a_obs.player.as_deref(),
                &a_obs,
            )?;
            validate_pair_start_context(
                &b.account,
                b_obs.ingame,
                b_obs.scene_state,
                b_obs.inventory_tab_available,
                b_obs.player.as_deref(),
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
        PairCase::Duel => {
            let Some(a_obs) = a.latest_duel.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            let Some(b_obs) = b.latest_duel.clone() else {
                return Err(Waiting(
                    "pair core has no published pre-Start observation".into(),
                ));
            };
            validate_pair_start_context(
                &a.account,
                a_obs.ingame,
                a_obs.scene_state,
                a_obs.inventory_tab_available,
                a_obs.player.as_deref(),
                &a_obs,
            )?;
            validate_pair_start_context(
                &b.account,
                b_obs.ingame,
                b_obs.scene_state,
                b_obs.inventory_tab_available,
                b_obs.player.as_deref(),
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
    }
}

fn validate_pair_start_context(
    expected_player: &str,
    ingame: bool,
    scene_state: i32,
    inventory_tab_available: bool,
    player: Option<&str>,
    observation: &impl std::fmt::Debug,
) -> Result<(), script::StartLoadError> {
    use script::StartLoadError::{Refused, Waiting};

    if !ingame || scene_state != 2 {
        return Err(Waiting(format!(
            "Start baseline is not attached ingame scene2: {observation:?}"
        )));
    }
    if !inventory_tab_available {
        return Err(Waiting(
            "Start baseline inventory tab is not bound after relog".into(),
        ));
    }
    let player = player.ok_or_else(|| Waiting("Start baseline has no local player".into()))?;
    if !account_identity_eq(player, expected_player) {
        return Err(Refused(format!(
            "Start baseline player {player:?} is not fresh account {expected_player:?}"
        )));
    }
    Ok(())
}

fn freeze_slot_settings(
    case: PairCase,
    slot: &SlotReady,
    partner: &str,
) -> Result<Map<String, Value>, String> {
    prepared_settings_match(case, &slot.account, partner, &slot.settings)?;
    Ok(slot.settings.clone())
}

fn prepared_settings_match(
    case: PairCase,
    account: &str,
    partner: &str,
    bag: &Map<String, Value>,
) -> Result<(), String> {
    if bag.is_empty() {
        return Ok(());
    }
    match case {
        PairCase::Duel => {
            if let Some(mode) = bag.get("mode") {
                if mode.as_str() != Some("Train") {
                    return Err(format!(
                        "Duel settings for {account} require Train mode, not {mode}"
                    ));
                }
            }
            match bag.get("partner") {
                // The Train schema includes the helper mode's hidden empty
                // default. It does not select the native witness counterpart.
                None => Ok(()),
                Some(Value::String(name)) if name.is_empty() => Ok(()),
                Some(value) => Err(format!(
                    "Duel settings for {account} must not carry partner {value}; counterpart identity is native witness-owned"
                )),
            }
        }
        PairCase::Air | PairCase::Mule | PairCase::Flax => {
            match bag.get("partner").and_then(Value::as_str) {
                Some(name) if account_identity_eq(name, partner) => Ok(()),
                Some(name) => Err(format!(
                    "pair settings partner {name:?} is not the reciprocal account {partner:?}"
                )),
                None => Err(format!("pair settings for {account} are missing partner")),
            }
        }
    }
}

fn observe_air_locked(
    state: &mut PairWatchState,
    account: &str,
    observation: AirObservation,
    session_boundary: bool,
) {
    let current = std::mem::take(state);
    *state = match current {
        PairWatchState::Ready { case, mut a, mut b }
            if a.account == account || b.account == account =>
        {
            if session_boundary {
                if a.account == account {
                    a.latest_air = None;
                } else {
                    b.latest_air = None;
                }
            } else if a.account == account {
                a.latest_air = Some(observation);
            } else {
                b.latest_air = Some(observation);
            }
            PairWatchState::Ready { case, a, b }
        }
        PairWatchState::Running {
            a_account,
            b_account,
            mut witness,
            duel_weapon_id,
            ready_for_retry,
        } if a_account == account || b_account == account => {
            if session_boundary {
                PairWatchState::Failed {
                    error: "pair core session boundary after Start".into(),
                    evidence: Some(runtime_evidence(&witness)),
                }
            } else {
                match &mut witness {
                    PairRuntimeWitness::Air(pair) if a_account == account => {
                        pair.master.observe(observation);
                    }
                    PairRuntimeWitness::Air(pair) => pair.runner.observe(observation),
                    PairRuntimeWitness::Mule(pair) if a_account == account => {
                        pair.crafter.observe(observation);
                    }
                    PairRuntimeWitness::Mule(pair) => pair.mule.observe(observation),
                    PairRuntimeWitness::Flax(_) | PairRuntimeWitness::Duel(_) => {}
                }
                PairWatchState::Running {
                    a_account,
                    b_account,
                    witness,
                    duel_weapon_id,
                    ready_for_retry,
                }
            }
        }
        other => other,
    };
}

fn observe_flax_locked(
    state: &mut PairWatchState,
    account: &str,
    observation: FlaxObservation,
    session_boundary: bool,
) {
    let current = std::mem::take(state);
    *state = match current {
        PairWatchState::Ready { case, mut a, mut b }
            if a.account == account || b.account == account =>
        {
            if session_boundary {
                if a.account == account {
                    a.latest_flax = None;
                } else {
                    b.latest_flax = None;
                }
            } else if a.account == account {
                a.latest_flax = Some(observation);
            } else {
                b.latest_flax = Some(observation);
            }
            PairWatchState::Ready { case, a, b }
        }
        PairWatchState::Running {
            a_account,
            b_account,
            mut witness,
            duel_weapon_id,
            ready_for_retry,
        } if a_account == account || b_account == account => {
            if session_boundary {
                PairWatchState::Failed {
                    error: "pair core session boundary after Start".into(),
                    evidence: Some(runtime_evidence(&witness)),
                }
            } else {
                if let PairRuntimeWitness::Flax(pair) = &mut witness {
                    if a_account == account {
                        pair.runner.observe(observation);
                    } else {
                        pair.spinner.observe(observation);
                    }
                }
                PairWatchState::Running {
                    a_account,
                    b_account,
                    witness,
                    duel_weapon_id,
                    ready_for_retry,
                }
            }
        }
        other => other,
    };
}

fn observe_duel_locked(
    state: &mut PairWatchState,
    account: &str,
    observation: DuelObservation,
    session_boundary: bool,
) {
    let current = std::mem::take(state);
    *state = match current {
        PairWatchState::Ready { case, mut a, mut b }
            if a.account == account || b.account == account =>
        {
            if session_boundary {
                if a.account == account {
                    a.latest_duel = None;
                } else {
                    b.latest_duel = None;
                }
            } else if a.account == account {
                a.latest_duel = Some(observation);
            } else {
                b.latest_duel = Some(observation);
            }
            PairWatchState::Ready { case, a, b }
        }
        PairWatchState::Running {
            a_account,
            b_account,
            mut witness,
            duel_weapon_id,
            ready_for_retry,
        } if a_account == account || b_account == account => {
            if session_boundary {
                PairWatchState::Failed {
                    error: "pair core session boundary after Start".into(),
                    evidence: Some(runtime_evidence(&witness)),
                }
            } else {
                if let PairRuntimeWitness::Duel(pair) = &mut witness {
                    if a_account == account {
                        pair.a.observe(observation);
                    } else {
                        pair.b.observe(observation);
                    }
                }
                PairWatchState::Running {
                    a_account,
                    b_account,
                    witness,
                    duel_weapon_id,
                    ready_for_retry,
                }
            }
        }
        other => other,
    };
}

fn runtime_full_cycle(witness: &PairRuntimeWitness) -> Result<(), String> {
    match witness {
        PairRuntimeWitness::Air(pair) => pair.qualify_full_cycle().map(|_| ()),
        PairRuntimeWitness::Mule(pair) => pair.qualify_full_cycle().map(|_| ()),
        PairRuntimeWitness::Flax(pair) => pair.qualify_full_cycle().map(|_| ()),
        PairRuntimeWitness::Duel(pair) => pair.qualify_full_cycle().map(|_| ()),
    }
}

fn runtime_terminal_claim(witness: &PairRuntimeWitness) -> Result<(), String> {
    match witness {
        PairRuntimeWitness::Air(_) | PairRuntimeWitness::Mule(_) | PairRuntimeWitness::Flax(_) => {
            runtime_full_cycle(witness)
        }
        PairRuntimeWitness::Duel(pair) => pair
            .qualify_full_cycle()
            .map(|_| ())
            .or_else(|_| pair.qualify_supported().map(|_| ())),
    }
}

fn runtime_evidence(witness: &PairRuntimeWitness) -> Value {
    match witness {
        PairRuntimeWitness::Air(pair) => json!({
            "case": PairCase::Air,
            "supported": pair.qualify_supported().ok(),
            "full": pair.qualify_full_cycle().ok(),
            "master": pair.master,
            "runner": pair.runner,
        }),
        PairRuntimeWitness::Mule(pair) => json!({
            "case": PairCase::Mule,
            "supported": pair.qualify_supported().ok(),
            "full": pair.qualify_full_cycle().ok(),
            "crafter": pair.crafter,
            "mule": pair.mule,
        }),
        PairRuntimeWitness::Flax(pair) => json!({
            "case": PairCase::Flax,
            "supported": pair.qualify_supported().ok(),
            "full": pair.qualify_full_cycle().ok(),
            "frozen_script_delivery_callback": {
                "baseline_source": "confirm_time_fallback_without_explicit_pre_offer_baseline",
                "message_authoritative": false,
                "delivery_evidence": if pair.qualify_supported().is_ok() {
                    "confirmed_by_bilateral_pair_observations"
                } else {
                    "unproven_by_bilateral_pair_observations"
                },
                "explanation": "The frozen FlaxRunner passes an inventory metric without a pre-offer baseline; the helper samples at confirm after offered flax has left the pack, so its zero post-close delta can report closed_without_delivering even when this independent witness confirms delivery."
            },
            "runner": pair.runner,
            "spinner": pair.spinner,
        }),
        PairRuntimeWitness::Duel(pair) => json!({
            "case": PairCase::Duel,
            "claim": pair.qualify_full_cycle().ok().or_else(|| pair.qualify_supported().ok()),
            "supported": pair.qualify_supported().ok(),
            "full": pair.qualify_full_cycle().ok(),
            "a": pair.a,
            "b": pair.b,
        }),
    }
}
