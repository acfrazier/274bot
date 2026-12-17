//! Live clean-logout through the duel arena: account control and the logout entry points.

use super::*;
use frontend_core::command::{RunCommand, ScriptsCommand, SessionCommand};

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
        self.stop_scripts_for_logout(app, deadline)?;
        if !self.live_duel_arena_teardown && self.all_accounts_disconnected() {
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
        if self.all_accounts_disconnected() {
            self.mark_receipt_disconnected();
            return Ok(());
        }
        let accounts = self.build_logout_accounts(deadline)?;
        {
            let mut control = logouts.lock().expect("live logout mutex");
            control.accounts = accounts;
            control.duel = None;
        }
        match self.submit_raw(
            OperatorCommand::Session(SessionCommand::Logout),
            Targets::Everyone,
        ) {
            Ok(_) | Err(SubmitError::NoTarget(_)) => {}
            Err(error) => return Err(format!("logout command failed: {error}")),
        }
        let logout_ticks = self.collect_logout_ticks();
        self.await_logout(app, deadline, &logouts, logout_ticks)
    }

    fn stop_scripts_for_logout(
        &mut self,
        app: &mut TuiApp,
        deadline: Instant,
    ) -> Result<(), String> {
        match self.submit_raw(
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StopScript)),
            Targets::Everyone,
        ) {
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
        Ok(())
    }

    fn is_account_connected(&self, account: &str) -> bool {
        self.core
            .fleet_view()
            .row(account)
            .is_some_and(|row| row.connected())
    }

    fn all_accounts_disconnected(&self) -> bool {
        all_live_accounts_disconnected(
            self.names
                .iter()
                .map(|account| self.is_account_connected(account)),
        )
    }

    fn connected_accounts(&self) -> Vec<String> {
        self.names
            .iter()
            .filter(|account| self.is_account_connected(account))
            .cloned()
            .collect()
    }

    fn mark_receipt_disconnected(&mut self) {
        if let Some(receipt) = self.live_duel_receipt.as_mut() {
            receipt.primary_disconnected = true;
            receipt.peer_disconnected = true;
        }
    }

    fn build_logout_account(
        &self,
        account: &str,
        deadline: Instant,
    ) -> Result<LiveLogoutAccount, String> {
        self.core
            .with_slot_snapshot(account, |snapshot| LiveLogoutAccount {
                name: account.to_string(),
                combat: frontend_core::live::CombatLogout::new(snapshot, deadline),
                error: None,
            })
            .ok_or_else(|| format!("live logout snapshot unavailable for {account}"))
    }

    fn build_logout_accounts(&self, deadline: Instant) -> Result<Vec<LiveLogoutAccount>, String> {
        self.names
            .iter()
            .map(|account| self.build_logout_account(account, deadline))
            .collect::<Result<Vec<_>, _>>()
    }

    fn account_tick(&self, account: &str) -> Option<u32> {
        self.core
            .with_slot_snapshot(account, |snapshot| snapshot.tick())
    }

    fn collect_logout_ticks(&self) -> Vec<Option<u32>> {
        self.names
            .iter()
            .map(|account| self.account_tick(account))
            .collect()
    }

    fn await_logout(
        &mut self,
        app: &mut TuiApp,
        deadline: Instant,
        logouts: &LiveLogoutAccounts,
        mut logout_ticks: Vec<Option<u32>>,
    ) -> Result<(), String> {
        loop {
            self.pump(app);
            if self.all_accounts_disconnected() {
                self.mark_receipt_disconnected();
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "logout timed out after 30 seconds for {}",
                    self.connected_accounts().join(", ")
                ));
            }
            for (index, last_tick) in logout_ticks.iter_mut().enumerate() {
                let account = self.names[index].clone();
                if !self.is_account_connected(&account) {
                    continue;
                }
                self.retry_logout(index, &account, logouts, last_tick)?;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn retry_logout(
        &mut self,
        index: usize,
        account: &str,
        logouts: &LiveLogoutAccounts,
        last_tick: &mut Option<u32>,
    ) -> Result<(), String> {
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
        if !may_retry || !live_logout_retry_due(last_tick, tick) {
            return Ok(());
        }
        let account = account.to_string();
        eprintln!("[tui-play] live logout retry account={account} tick={tick:?}");
        match self.submit_raw(
            OperatorCommand::Session(SessionCommand::Logout),
            Targets::Profile(&account),
        ) {
            Ok(_) | Err(SubmitError::NoTarget(_)) => {}
            Err(error) => return Err(format!("logout retry failed: {error}")),
        }
        Ok(())
    }

    fn observe_duel_pair(&self, actor: &str, peer: &str) -> DuelPairObservation {
        DuelPairObservation {
            primary: self.observe_duel_account(actor),
            peer: self.observe_duel_account(peer),
        }
    }

    fn observe_duel_account(&self, name: &str) -> DuelAccountObservation {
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
                duel_account_observation(snapshot, connected)
            })
            .unwrap_or(fallback)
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
        let result = self.run_duel_arena(app, deadline, logouts, &actor, &peer);
        if result.is_err() {
            logouts.lock().expect("live logout mutex").duel = None;
        }
        result
    }

    fn run_duel_arena(
        &mut self,
        app: &mut TuiApp,
        deadline: Instant,
        logouts: &LiveLogoutAccounts,
        actor: &str,
        peer: &str,
    ) -> Result<Option<DuelTeardownReceipt>, String> {
        loop {
            let pair = self.observe_duel_pair(actor, peer);
            let (stage, needs_bootstrap) = duel_arena_stage(logouts);
            if let Some(error) = duel_deadline_error(Instant::now(), deadline, pair, stage) {
                return Err(error);
            }
            if needs_bootstrap {
                let candidate_pen = pair.candidate_pen();
                let nav_world = if pair.both_connected() && candidate_pen.is_some() {
                    self.core.nav_world()
                } else {
                    None
                };
                if let Some(receipt) =
                    duel_arena_bootstrap(self, logouts, pair, candidate_pen, nav_world)
                {
                    return receipt;
                }
            }
            let (outcome, stage) = duel_arena_duel_step(logouts, pair);
            if let Some(done) = outcome? {
                return Ok(Some(done));
            }
            if let Some(error) = duel_deadline_error(Instant::now(), deadline, pair, stage) {
                return Err(error);
            }
            self.pump(app);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn duel_account_observation(
    snapshot: &api::snapshot::GameSnapshot,
    connected: bool,
) -> DuelAccountObservation {
    let loaded =
        connected && snapshot.ingame() && snapshot.scene_state() == 2 && snapshot.scene().available;
    let (forfeit_outcome, natural_outcome) = if loaded {
        duel_outcome_flags(snapshot)
    } else {
        (false, false)
    };
    let tile = loaded
        .then(|| snapshot.tile())
        .flatten()
        .map(|(x, z, level)| api::snapshot::WorldTile { x, z, level });
    DuelAccountObservation {
        connected,
        loaded,
        tile,
        tick: loaded.then(|| snapshot.tick()),
        forfeit_outcome,
        natural_outcome,
    }
}

fn duel_arena_duel_step(
    logouts: &LiveLogoutAccounts,
    pair: DuelPairObservation,
) -> (Result<Option<DuelTeardownReceipt>, String>, &'static str) {
    let mut control = logouts.lock().expect("live logout mutex");
    if let Some(duel) = control.duel.as_mut() {
        duel.observe_pair(pair);
        if let Some(error) = duel.failure.as_deref() {
            let stage = duel.phase.label();
            return (
                Err(format!(
                    "duel teardown failed: {error}; {}",
                    duel.diagnostic()
                )),
                stage,
            );
        }
        if let Some(receipt) = duel.receipt(pair) {
            let stage = duel.phase.label();
            control.duel = None;
            return (Ok(Some(receipt)), stage);
        }
        let stage = duel.phase.label();
        (Ok(None), stage)
    } else {
        (Ok(None), "post-stop-observation")
    }
}

fn duel_arena_stage(logouts: &LiveLogoutAccounts) -> (&'static str, bool) {
    let control = logouts.lock().expect("live logout mutex");
    let stage = control
        .duel
        .as_ref()
        .map(|duel| duel.phase.label())
        .unwrap_or("post-stop-observation");
    (stage, control.duel.is_none())
}

fn duel_arena_bootstrap(
    session: &TuiSession,
    logouts: &LiveLogoutAccounts,
    pair: DuelPairObservation,
    candidate_pen: Option<DuelArea>,
    nav_world: Option<Arc<nav_planner::world::NavWorld>>,
) -> Option<Result<Option<DuelTeardownReceipt>, String>> {
    let mut control = logouts.lock().expect("live logout mutex");
    if control.duel.is_some() {
        return None;
    }
    if pair.both_in_lobby() {
        let actor = session.names[0].clone();
        let peer = session.names[1].clone();
        return Some(
            duel_return_receipt(&actor, &peer, pair)
                .map(Some)
                .ok_or_else(|| {
                    format!(
                        "duel lobby return had no outcome evidence: {}",
                        pair.diagnostic()
                    )
                }),
        );
    }
    if (!pair.primary.connected && !pair.peer.connected) || pair.initially_outside_pens() {
        return Some(Ok(None));
    }
    if !pair.connected_slots_known() {
        return None;
    }
    if pair.any_connected_in_pen() && !pair.both_connected() {
        return Some(Err(format!(
            "duel account disconnected while its peer remained in a pen: {}",
            pair.diagnostic()
        )));
    }
    duel_arena_setup_pen(&mut control, session, pair, candidate_pen, nav_world)
}

fn duel_arena_setup_pen(
    control: &mut LiveLogoutControl,
    session: &TuiSession,
    pair: DuelPairObservation,
    candidate_pen: Option<DuelArea>,
    nav_world: Option<Arc<nav_planner::world::NavWorld>>,
) -> Option<Result<Option<DuelTeardownReceipt>, String>> {
    if !pair.both_connected() {
        return None;
    }
    let pen = candidate_pen?;
    let Some(nav_world) = nav_world else {
        return Some(Err("duel teardown navigation world is unavailable".into()));
    };
    control.duel = Some(LiveDuelLogout::new(
        session.names[0].clone(),
        session.names[1].clone(),
        pen,
        nav_world,
        pair,
    ));
    None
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
