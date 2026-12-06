//! Step-action dispatch: each StepKind's one-shot send, the sustain cheats fired around it, and the seed-deposit trace.

use api::interact::{cheat, logout, Interactions};

use client::client::Client;

use super::ScenarioRunner;
use crate::evidence::SeedDepositEvidence;
use crate::{StepKind, SustainWhen};

impl ScenarioRunner {
    /// Send the current step's action once. `Perform` runs its closure;
    /// `Walk` and `Follow` arm the whole-world route (`find_with` over the
    /// collision + transport graph) and drive `Traveller::follow`.
    /// `DrainDialogs` answers the chat modal's choice when one is up, else
    /// closes it (re-sent every client cycle — a refusal with nothing up is
    /// fine); `Shot` sends nothing (the step only waits for its arm to capture
    /// it).
    pub(super) fn send_current(&mut self, client: &mut Client) -> Result<(), String> {
        match &self.scenario.steps[self.step].kind {
            StepKind::BeginMeasuredWindow { name, expectation } => self
                .combat_observer
                .as_mut()
                .ok_or("measured-window observer was not armed")?
                .begin(name, *expectation)
                .map_err(str::to_owned),
            StepKind::EndMeasuredWindow { name } => self
                .combat_observer
                .as_mut()
                .ok_or("measured-window observer was not armed")?
                .end(name)
                .map_err(str::to_owned),
            StepKind::NativeSeedDeposit {
                unnoted_id,
                quantity,
                note_id,
            } => self.send_native_seed_deposit(client, *unnoted_id, *quantity, *note_id),
            StepKind::KeyGesture { key, duration_ms } => {
                self.send_key_gesture(client, *key, *duration_ms)
            }
            StepKind::DrainDialogs { choice } => self.send_drain_dialogs(client, *choice),
            StepKind::ObserveMazeCompletion { trigger, .. } => {
                self.send_maze_trigger(client, *trigger)
            }
            StepKind::Relog => self.send_relog(client),
            _ => self.send_driver_or_passive(client),
        }
    }

    /// The generic driver sends (Perform/Repeat, UI actions, the actor
    /// baseline), the observation steps that send nothing, and the nav routes.
    fn send_driver_or_passive(&mut self, client: &mut Client) -> Result<(), String> {
        match &self.scenario.steps[self.step].kind {
            StepKind::Perform { send } | StepKind::Repeat { send } => {
                if send(client, &self.snapshot) {
                    Ok(())
                } else {
                    Err("driver rejected the send".into())
                }
            }
            StepKind::RepeatInteraction { send } => {
                send(client, &self.snapshot).map_err(|reason| reason.to_string())
            }
            StepKind::MakeProduct { product_id } => {
                crate::ui_actions::make_product(&self.snapshot, client, *product_id)
            }
            StepKind::EnterAmount { value } => {
                crate::ui_actions::enter_amount(&self.snapshot, client, *value)
            }
            StepKind::ObserveActor { actor } => self.send_observe_actor(client, *actor),
            StepKind::Shot { .. }
            | StepKind::StartScript
            | StepKind::StopScript
            | StepKind::Await { .. }
            | StepKind::ObserveLampRedemption { .. }
            | StepKind::ObserveStallCombat { .. }
            | StepKind::ObserveStyleAcrossLootTrips { .. }
            | StepKind::ObserveCombatAcrossBankReturns { .. }
            | StepKind::ObserveRandomEvent { .. }
            | StepKind::ObserveVarbit { .. }
            | StepKind::ObserveMenu => Ok(()),
            StepKind::Walk { dest }
            | StepKind::Follow { dest }
            | StepKind::FollowWhen { dest, .. } => self.arm_route(*dest, self.nav_find_opts(false)),
            StepKind::FollowTele { dest } => self.arm_route(*dest, self.nav_find_opts(true)),
            _ => unreachable!("send_current dispatches every step kind"),
        }
    }

    /// The native seed deposit: attempt the bank deposit, trace the outcome,
    /// and latch `step_sent` only once the engine confirms the send.
    fn send_native_seed_deposit(
        &mut self,
        client: &mut Client,
        unnoted_id: i32,
        quantity: i32,
        note_id: Option<i32>,
    ) -> Result<(), String> {
        self.log_step("fixture-deposit", None);
        let result = crate::native_seed_deposit_attempt(
            client,
            &self.snapshot,
            unnoted_id,
            quantity,
            note_id,
        );
        let outcome = match result {
            Ok(crate::SeedDepositProgress::DepositSent) => "DepositSent",
            Ok(crate::SeedDepositProgress::AlreadyDeposited) => "AlreadyDeposited",
            Ok(crate::SeedDepositProgress::BankPending) => "BankPending",
            Err(crate::SeedDepositFailure::MissingRow { .. }) => "MissingRow",
            Err(crate::SeedDepositFailure::MissingOperation { .. }) => "MissingOperation",
            Err(crate::SeedDepositFailure::SendRefused { .. }) => "SendRefused",
        };
        self.trace_seed_deposit(outcome);
        match result {
            Ok(
                crate::SeedDepositProgress::DepositSent
                | crate::SeedDepositProgress::AlreadyDeposited,
            ) => {
                self.step_sent = true;
                Ok(())
            }
            Ok(crate::SeedDepositProgress::BankPending) => Ok(()),
            Err(failure) => Err(failure.to_string()),
        }
    }

    /// Arm the key-gesture run and begin it.
    fn send_key_gesture(
        &mut self,
        client: &mut Client,
        key: api::native_input::GestureKey,
        duration_ms: u32,
    ) -> Result<(), String> {
        let gesture = api::native_input::KeyGesture::new(key, duration_ms)
            .map_err(|error| error.to_string())?;
        self.key_run
            .as_mut()
            .ok_or("key input was not armed")?
            .begin(gesture, &self.snapshot, client.gens.session)
    }

    /// Answer the chat modal's choice when one is up, else close it.
    fn send_drain_dialogs(&mut self, client: &mut Client, choice: i32) -> Result<(), String> {
        let mut ix = Interactions::new(&self.snapshot, client);
        if self.snapshot.chat_continue_component_id() != -1 {
            ix.continue_dialog(None);
        } else if !self.snapshot.chat_options().is_empty() {
            ix.answer_choice(choice);
        } else {
            let m = self.snapshot.modals();
            if m.main != -1 || m.side != -1 || m.chat != -1 || m.tutorial != -1 {
                ix.close_modal();
            }
        }
        Ok(())
    }

    /// Fire the maze trigger command when the step carries one.
    fn send_maze_trigger(
        &mut self,
        client: &mut Client,
        trigger: Option<&'static str>,
    ) -> Result<(), String> {
        if let Some(cmd) = trigger {
            self.log_step("maze-trigger", Some(cmd));
            if cheat(client, cmd).is_sent() {
                Ok(())
            } else {
                Err("driver rejected the send".into())
            }
        } else {
            Ok(())
        }
    }

    /// Observe the actor: a fresh baseline, then the armed selector.
    fn send_observe_actor(
        &mut self,
        client: &mut Client,
        actor: api::snapshot::ActorSelector,
    ) -> Result<(), String> {
        let observer = self.actor_observer.get_or_insert_with(Box::default);
        // Every dispatched step owns a new baseline, including consecutive selectors.
        crate::actor::ActorObserver::observe(Some(observer), client, None)
            .map_err(str::to_owned)?;
        crate::actor::ActorObserver::observe(Some(observer), client, Some(actor))
            .map_err(str::to_owned)
    }

    /// The relog send: latch the session, post the operator logout once, then
    /// arm the login.
    fn send_relog(&mut self, client: &mut Client) -> Result<(), String> {
        self.relog_session.get_or_insert(client.gens.session);
        if client.ingame && !self.relog_logout_sent {
            let ifaces = std::sync::Arc::clone(&client.ifaces);
            if !logout(client, ifaces.as_slice()) {
                return Err("logout iface missing (side icons still tutorial-locked?)".into());
            }
            self.relog_logout_sent = true;
            // The driver posts the operator Login, a real one-shot
            // command that covers this relog; an unlatched slot with
            // auto-login would also reconnect by itself.
            self.relog_login_wanted = true;
        }
        Ok(())
    }

    pub(super) fn dispatch_kind(&self) -> &'static str {
        match self.current_step().kind {
            StepKind::Perform { .. } | StepKind::Repeat { .. } => "legacy-closure",
            StepKind::RepeatInteraction { .. }
            | StepKind::MakeProduct { .. }
            | StepKind::EnterAmount { .. }
            | StepKind::KeyGesture { .. } => "interaction",
            StepKind::NativeSeedDeposit { .. } => "fixture-deposit",
            StepKind::DrainDialogs { .. } => "dialogue",
            StepKind::Relog => "relog",
            StepKind::Walk { .. }
            | StepKind::Follow { .. }
            | StepKind::FollowWhen { .. }
            | StepKind::FollowTele { .. } => "route",
            StepKind::ObserveMazeCompletion {
                trigger: Some(_), ..
            }
            | StepKind::ObserveRandomEvent { .. } => "event-trigger",
            StepKind::StartScript | StepKind::StopScript => "host-script",
            _ => "observation",
        }
    }

    pub(super) fn fire_poll_sustains(&mut self, client: &mut Client) {
        let names = self.obj_names.as_deref();
        let cheats: Vec<&'static str> = self
            .scenario
            .settings
            .sustains
            .iter()
            .filter_map(|s| match s.when {
                SustainWhen::Poll(p) if p.check(&self.snapshot, names) => Some(s.cheat),
                _ => None,
            })
            .collect();
        for cmd in cheats {
            self.log_step("sustain", Some(cmd));
            cheat(client, cmd);
        }
    }

    pub(super) fn fire_nav_step_sustains(&mut self, client: &mut Client) {
        if !matches!(
            self.current_step().kind,
            StepKind::Walk { .. }
                | StepKind::Follow { .. }
                | StepKind::FollowWhen { .. }
                | StepKind::FollowTele { .. }
        ) {
            return;
        }
        for index in 0..self.scenario.settings.sustains.len() {
            let s = &self.scenario.settings.sustains[index];
            if matches!(s.when, SustainWhen::EachNavStep) {
                let cmd = s.cheat;
                self.log_step("sustain", Some(cmd));
                cheat(client, cmd);
            }
        }
    }

    pub(super) fn trace_seed_deposit(&mut self, result: &'static str) {
        let StepKind::NativeSeedDeposit {
            unnoted_id,
            note_id,
            ..
        } = self.current_step().kind
        else {
            return;
        };
        let inv_id = note_id.unwrap_or(unnoted_id);
        self.seed_deposits.push(SeedDepositEvidence {
            step: self.step,
            tick: self.snapshot.tick(),
            inv_id,
            result,
            proof: self.holds(self.current_step().wait.arm),
            pack: item_count(self.snapshot.inventory(), inv_id),
            side: item_count(self.snapshot.bank_side(), inv_id),
            bank: item_count(self.snapshot.bank(), unnoted_id),
            main_generation: self.snapshot.bank_snapshot_generation(),
            pack_generation: self.snapshot.inventory_packet_generation(),
            side_generation: self.snapshot.bank_side_packet_generation(),
        });
    }
}

/// Sum of `count` over the snapshot rows whose obj `id` matches.
fn item_count(rows: &[api::snapshot::ItemView], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.def.id == id)
        .map(|row| row.count)
        .sum::<i32>()
}
