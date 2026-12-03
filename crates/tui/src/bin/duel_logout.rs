//! Live clean-logout through the duel arena: account control and the logout entry points.

use super::*;

pub(super) struct LiveLogoutAccount {
    pub(super) name: String,
    pub(super) combat: frontend_core::live::CombatLogout,
    pub(super) error: Option<String>,
}

#[derive(Default)]
pub(super) struct LiveLogoutControl {
    pub(super) accounts: Vec<LiveLogoutAccount>,
    pub(super) duel: Option<LiveDuelLogout>,
}

pub(super) type LiveLogoutAccounts = Arc<Mutex<LiveLogoutControl>>;

impl TuiSession {
    pub(super) fn clean_logout_live(&mut self, app: &mut TuiApp) -> Result<(), String> {
        if !self.is_live_mode() {
            return Ok(());
        }
        self.live_duel_receipt = None;
        if let Some(logouts) = self.live_logout.as_ref() {
            let mut control = logouts.lock().expect("live logout mutex");
            control.accounts.clear();
            control.duel = None;
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        match self.submit_raw(OperatorCommand::StopScript, Targets::Everyone) {
            Ok(_) | Err(SubmitError::NoTarget(_)) => {}
            Err(error) => return Err(format!("script stop command failed: {error}")),
        }
        loop {
            self.pump(app);
            if self.names.iter().all(|account| {
                !self.core.script_state(account).is_live() && !self.scripts.start_waiting(account)
            }) {
                break;
            }
            if Instant::now() >= deadline {
                return Err("script stop timed out before live logout".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for account in &self.names {
            eprintln!(
                "[tui-play] live logout script stopped account={account} tick={:?}",
                self.core
                    .with_slot_snapshot(account, |snapshot| snapshot.tick())
            );
        }
        if !self.live_duel_arena_teardown
            && all_live_accounts_disconnected(self.names.iter().map(|account| {
                self.core
                    .fleet_view()
                    .row(account)
                    .is_some_and(|row| row.connected())
            }))
        {
            return Ok(());
        }
        let logouts = self
            .live_logout
            .as_ref()
            .ok_or("live logout client hook is unavailable")?
            .clone();
        if self.live_duel_arena_teardown {
            self.live_duel_receipt = self.clean_logout_duel_arena(app, deadline, &logouts)?;
        }
        if all_live_accounts_disconnected(self.names.iter().map(|account| {
            self.core
                .fleet_view()
                .row(account)
                .is_some_and(|row| row.connected())
        })) {
            if let Some(receipt) = self.live_duel_receipt.as_mut() {
                receipt.primary_disconnected = true;
                receipt.peer_disconnected = true;
            }
            return Ok(());
        }
        let accounts = self
            .names
            .iter()
            .map(|account| {
                self.core
                    .with_slot_snapshot(account, |snapshot| LiveLogoutAccount {
                        name: account.clone(),
                        combat: frontend_core::live::CombatLogout::new(snapshot, deadline),
                        error: None,
                    })
                    .ok_or_else(|| format!("live logout snapshot unavailable for {account}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        {
            let mut control = logouts.lock().expect("live logout mutex");
            control.accounts = accounts;
            control.duel = None;
        }
        match self.submit_raw(OperatorCommand::Logout, Targets::Everyone) {
            Ok(_) | Err(SubmitError::NoTarget(_)) => {}
            Err(error) => return Err(format!("logout command failed: {error}")),
        }
        let mut logout_ticks = self
            .names
            .iter()
            .map(|account| {
                self.core
                    .with_slot_snapshot(account, |snapshot| snapshot.tick())
            })
            .collect::<Vec<_>>();
        loop {
            self.pump(app);
            if all_live_accounts_disconnected(self.names.iter().map(|account| {
                self.core
                    .fleet_view()
                    .row(account)
                    .is_some_and(|row| row.connected())
            })) {
                if let Some(receipt) = self.live_duel_receipt.as_mut() {
                    receipt.primary_disconnected = true;
                    receipt.peer_disconnected = true;
                }
                return Ok(());
            }
            if Instant::now() >= deadline {
                let connected = self
                    .names
                    .iter()
                    .filter(|account| {
                        self.core
                            .fleet_view()
                            .row(account)
                            .is_some_and(|row| row.connected())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                return Err(format!(
                    "logout timed out after 30 seconds for {}",
                    connected.join(", ")
                ));
            }
            for (index, last_tick) in logout_ticks.iter_mut().enumerate() {
                let account = &self.names[index];
                if !self
                    .core
                    .fleet_view()
                    .row(account)
                    .is_some_and(|row| row.connected())
                {
                    continue;
                }
                let tick = self
                    .core
                    .with_slot_snapshot(account, |snapshot| snapshot.tick());
                let may_retry = self
                    .core
                    .with_slot_snapshot(account, |snapshot| {
                        let mut accounts = logouts.lock().expect("live logout mutex");
                        let state = &mut accounts.accounts[index];
                        if let Some(error) = &state.error {
                            return Err(error.clone());
                        }
                        Ok(state.combat.allows_retry(snapshot, Instant::now()))
                    })
                    .unwrap_or(Ok(false))?;
                if may_retry && live_logout_retry_due(last_tick, tick) {
                    let account = account.clone();
                    eprintln!("[tui-play] live logout retry account={account} tick={tick:?}");
                    match self.submit_raw(OperatorCommand::Logout, Targets::Profile(&account)) {
                        Ok(_) | Err(SubmitError::NoTarget(_)) => {}
                        Err(error) => return Err(format!("logout retry failed: {error}")),
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn observe_duel_pair(&self, actor: &str, peer: &str) -> DuelPairObservation {
        let observe = |name: &str| {
            let connected = self
                .core
                .fleet_view()
                .row(name)
                .is_some_and(|row| row.connected());
            let fallback = DuelAccountObservation {
                connected,
                ..DuelAccountObservation::default()
            };
            self.core
                .with_slot_snapshot(name, |snapshot| {
                    let loaded = connected
                        && snapshot.ingame()
                        && snapshot.scene_state() == 2
                        && snapshot.scene().available;
                    let (forfeit_outcome, natural_outcome) = if loaded {
                        duel_outcome_flags(snapshot)
                    } else {
                        (false, false)
                    };
                    DuelAccountObservation {
                        connected,
                        loaded,
                        tile: loaded
                            .then(|| {
                                snapshot
                                    .tile()
                                    .map(|(x, z, level)| api::snapshot::WorldTile { x, z, level })
                            })
                            .flatten(),
                        tick: loaded.then(|| snapshot.tick()),
                        forfeit_outcome,
                        natural_outcome,
                    }
                })
                .unwrap_or(fallback)
        };
        DuelPairObservation {
            primary: observe(actor),
            peer: observe(peer),
        }
    }

    fn clean_logout_duel_arena(
        &mut self,
        app: &mut TuiApp,
        deadline: Instant,
        logouts: &LiveLogoutAccounts,
    ) -> Result<Option<DuelTeardownReceipt>, String> {
        if !self.live_duel_arena_teardown {
            return Ok(None);
        }
        if self.names.len() != 2 {
            return Err(format!(
                "duel teardown requires exactly two accounts, found {}",
                self.names.len()
            ));
        }
        let actor = self.names[0].clone();
        let peer = self.names[1].clone();
        let result = (|| loop {
            let pair = self.observe_duel_pair(&actor, &peer);
            let (mut stage, needs_bootstrap) = {
                let control = logouts.lock().expect("live logout mutex");
                (
                    control
                        .duel
                        .as_ref()
                        .map(|duel| duel.phase.label())
                        .unwrap_or("post-stop-observation"),
                    control.duel.is_none(),
                )
            };
            if let Some(error) = duel_deadline_error(Instant::now(), deadline, pair, stage) {
                return Err(error);
            }
            let candidate_pen = pair.candidate_pen();
            let nav_world = if needs_bootstrap && pair.both_connected() && candidate_pen.is_some() {
                self.core.nav_world()
            } else {
                None
            };
            {
                let mut control = logouts.lock().expect("live logout mutex");
                if control.duel.is_none() {
                    if pair.both_in_lobby() {
                        return duel_return_receipt(&actor, &peer, pair)
                            .map(Some)
                            .ok_or_else(|| {
                                format!(
                                    "duel lobby return had no outcome evidence: {}",
                                    pair.diagnostic()
                                )
                            });
                    }
                    if !pair.primary.connected && !pair.peer.connected {
                        return Ok(None);
                    }
                    if pair.initially_outside_pens() {
                        return Ok(None);
                    }
                    if !pair.connected_slots_known() {
                        stage = "post-stop-observation";
                    } else if pair.any_connected_in_pen() && !pair.both_connected() {
                        return Err(format!(
                            "duel account disconnected while its peer remained in a pen: {}",
                            pair.diagnostic()
                        ));
                    } else if pair.both_connected() {
                        if let Some(pen) = candidate_pen {
                            let nav_world =
                                nav_world.ok_or("duel teardown navigation world is unavailable")?;
                            control.duel = Some(LiveDuelLogout::new(
                                actor.clone(),
                                peer.clone(),
                                pen,
                                nav_world,
                                pair,
                            ));
                        }
                    }
                }
                if let Some(duel) = control.duel.as_mut() {
                    duel.observe_pair(pair);
                    if let Some(error) = duel.failure.as_deref() {
                        return Err(format!(
                            "duel teardown failed: {error}; {}",
                            duel.diagnostic()
                        ));
                    }
                    if let Some(receipt) = duel.receipt(pair) {
                        control.duel = None;
                        return Ok(Some(receipt));
                    }
                    stage = duel.phase.label();
                }
            }
            if let Some(error) = duel_deadline_error(Instant::now(), deadline, pair, stage) {
                return Err(error);
            }
            self.pump(app);
            std::thread::sleep(Duration::from_millis(50));
        })();
        if result.is_err() {
            logouts.lock().expect("live logout mutex").duel = None;
        }
        result
    }
}

/// R289 content `content/scripts/login_logout/logout.rs2:26-30` prevents
/// logout for 16 game ticks after combat. Snapshot ticks count PLAYER_INFO,
/// not render frames or elapsed wall time. A missing first snapshot starts
/// the wait at the first observed tick; it never authorizes an early retry.
fn live_logout_retry_due(last_tick: &mut Option<u32>, tick: Option<u32>) -> bool {
    let Some(tick) = tick else {
        return false;
    };
    let Some(previous) = *last_tick else {
        *last_tick = Some(tick);
        return false;
    };
    if tick.wrapping_sub(previous) < 16 {
        return false;
    }
    *last_tick = Some(tick);
    true
}
