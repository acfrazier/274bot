//! Random-event claims and guardian hold surface.

use super::*;
use api::random::{DetectedRandom, FightOffer, FightRead, FightReason, FightToken, RandomClaim};

impl SlotScript {
    pub fn state(&self) -> RunState {
        self.state
    }

    /// The runtime that answers random-event claims: the slot incarnation and
    /// its runtime generation. Start, Stop, slot replacement and watchdog
    /// replacement change it; Pause and Resume keep it. The host compares it
    /// with the runtime a claim was made under.
    pub fn random_claim_runtime(&self) -> (u64, u64) {
        (self.incarnation, self.runtime_generation)
    }

    /// Inactive slots return the event to Host. Running Load scripts publish
    /// current ignore membership; running compiled scripts retain their edge claim.
    pub fn current_random_claim(&self, ev: &DetectedRandom) -> Option<RandomClaim> {
        if self.state != RunState::Running || !self.want_run {
            return Some(RandomClaim::Host);
        }
        let isolate = self.surface.as_ref()?;
        Some(if isolate.ignores_random(&ev.name) {
            RandomClaim::Handle
        } else {
            RandomClaim::Host
        })
    }

    /// The random-event rising-edge knock. Load reads its current cached
    /// ignore membership. Compiled scripts invoke `on_random` once per event.
    /// Idle / Paused / not-want-run slots answer `Host`.
    pub fn on_random(&mut self, ev: &DetectedRandom) -> RandomClaim {
        if self.state != RunState::Running || !self.want_run {
            return RandomClaim::Host;
        }

        if let Some(claim) = self.current_random_claim(ev) {
            return claim;
        }
        let Some(run) = &mut self.compiled else {
            return RandomClaim::Host;
        };
        match catch_unwind(AssertUnwindSafe(|| run.script.on_random(ev))) {
            Ok(claim) => claim,
            Err(payload) => {
                self.fail_compiled(ScriptFailure {
                    code: "random-panic".into(),
                    message: panic_message(&payload).into(),
                });
                RandomClaim::Host
            }
        }
    }

    /// Offer a Guardian Fight to this slot: the shared Combat core against one
    /// event actor. Any prior child is replaced.
    pub fn guardian_offer(
        &mut self,
        offer: FightOffer,
        selected: &Arc<api::game_data::SelectedGameData>,
    ) -> Result<(), FightReason> {
        if self.incarnation == 0 {
            return Err(FightReason::NoService);
        }
        let protected = match self.compiled.as_ref() {
            Some(run) => catch_unwind(AssertUnwindSafe(|| run.script.protected_items()))
                .ok()
                .flatten(),
            None => None,
        };
        let run = crate::combat::guardian::child_run(
            self.incarnation,
            offer.token.serial,
            self.work_epoch,
        );
        let child = crate::combat::guardian::GuardianChild::begin(offer, run, selected, protected)?;
        self.guardian_revoke(FightCancel::Replaced);
        self.guardian = Some(Box::new(child));
        Ok(())
    }

    /// Revoke the held Guardian child before the next dispatch, whatever the
    /// card state: the cancellation is recorded for the Guardian's next read
    /// and the prayers the core raised go to the host's cleanup.
    pub fn guardian_revoke(&mut self, cancel: FightCancel) {
        let Some(child) = self.guardian.as_mut() else {
            return;
        };
        child.revoke(cancel);
        let owed = child.take_prayer_cleanup();
        self.stop_prayer_cleanup.merge(owed);
    }

    /// As [`Self::guardian_revoke`], for the child of `token` only.
    pub fn guardian_revoke_token(&mut self, token: FightToken, cancel: FightCancel) {
        if self.guardian_token() == Some(token) {
            self.guardian_revoke(cancel);
        }
    }

    /// The token of the held child, if any.
    pub fn guardian_token(&self) -> Option<FightToken> {
        self.guardian.as_ref().map(|child| child.token())
    }

    /// What the Guardian reads about the child of `token`; `None` when the
    /// slot holds no such child.
    pub fn guardian_read(&self, token: FightToken) -> Option<FightRead> {
        self.guardian
            .as_ref()
            .filter(|child| child.token() == token)
            .map(|child| child.read())
    }

    /// The Guardian folded the child's end: drop it. A child still alive is
    /// revoked first.
    pub fn guardian_release(&mut self, token: FightToken) {
        if self.guardian_token() != Some(token) {
            return;
        }
        if !self.guardian.as_ref().is_some_and(|child| child.done()) {
            self.guardian_revoke(FightCancel::SettingChanged);
        }
        self.guardian = None;
    }

    /// One observation of the Guardian child, in a frame the host built.
    /// `online` is the host's word that the session is current and ready
    /// apart from the Guardian's own hold, and that no manual takeover holds
    /// the account.
    pub fn guardian_tick(&mut self, ctx: &mut ScriptCtx<'_>, online: bool) {
        if let Some(child) = self.guardian.as_mut() {
            child.step(ctx, online);
        }
    }

    /// Whether an admitted action of the Guardian child waits for dispatch.
    pub fn guardian_has_actions(&self) -> bool {
        self.guardian
            .as_ref()
            .is_some_and(|child| child.has_actions())
    }

    /// The next admitted action of the Guardian child, custody released to the
    /// host dispatch.
    pub fn take_guardian_action(&mut self) -> Option<crate::native::HostAction> {
        self.guardian.as_mut()?.take_action()
    }

    /// The next admitted row the host dispatch sends. The Guardian child's
    /// rows go first. `child_only` leaves the card's own rows where they are:
    /// the Guardian holds the card, so only its child's rows may go out.
    pub fn take_dispatch_action(&mut self, child_only: bool) -> Option<crate::native::HostAction> {
        if let Some(action) = self.take_guardian_action() {
            return Some(action);
        }
        if child_only {
            return None;
        }
        self.take_native_action()
    }

    /// Run the single upkeep guard of the walk out for the child of `token`
    /// once for this observation (see
    /// [`crate::combat::guardian::GuardianChild::escape_upkeep`]).
    pub fn guardian_escape_upkeep(
        &mut self,
        token: FightToken,
        tick: u16,
        upkeep: impl FnOnce(&mut Option<crate::combat::WalkGuard>),
    ) -> Option<bool> {
        let child = self
            .guardian
            .as_mut()
            .filter(|child| child.token() == token)?;
        child.escape_upkeep(tick, upkeep)
    }

    /// The first click of the walk out of the child of `token` reached the
    /// Driver (see [`crate::combat::guardian::GuardianChild::escape_sent`]).
    pub fn guardian_escape_sent(&mut self, token: FightToken) {
        if let Some(child) = self
            .guardian
            .as_mut()
            .filter(|child| child.token() == token)
        {
            child.escape_sent();
        }
    }

    /// Pending Guardian Fight offer eligible for neural combat delegation.
    #[cfg(feature = "neural-combat")]
    pub fn guardian_neural_offer(&self) -> Option<FightOffer> {
        self.guardian
            .as_ref()
            .and_then(|child| child.neural_offer())
    }

    /// Active Guardian Fight token currently delegated to `NeuralCombatHub`.
    #[cfg(feature = "neural-combat")]
    pub fn guardian_neural_token(&self) -> Option<FightToken> {
        self.guardian
            .as_ref()
            .and_then(|child| child.neural_active())
    }

    /// Mark the pending Guardian Fight offer `token` as delegated to `NeuralCombatHub`.
    #[cfg(feature = "neural-combat")]
    pub fn guardian_begin_neural(&mut self, token: FightToken) -> bool {
        self.guardian
            .as_mut()
            .is_some_and(|child| child.begin_neural(token))
    }

    /// Decline neural delegation for `token` so Guardian falls back cleanly to legacy combat.
    #[cfg(feature = "neural-combat")]
    pub fn guardian_decline_neural(&mut self, token: FightToken) {
        if let Some(child) = self.guardian.as_mut() {
            child.decline_neural(token);
        }
    }

    /// Fold a finished Guardian neural combat session back into the Guardian child.
    #[cfg(feature = "neural-combat")]
    pub fn guardian_finish_neural(
        &mut self,
        token: FightToken,
        outcome: crate::neural_combat::NeuralOutcome,
        observed_tick: u32,
    ) -> bool {
        self.guardian
            .as_mut()
            .is_some_and(|child| child.finish_neural(token, outcome, observed_tick))
    }

    pub(super) fn guardian_owns(&self, run: api::selected::RunKey) -> bool {
        self.guardian
            .as_ref()
            .is_some_and(|child| child.run() == run)
    }

    /// The ledger that owns `run`'s actions: the Guardian child's own, or the
    /// slot's.
    pub(super) fn ledger_of(
        &mut self,
        run: api::selected::RunKey,
    ) -> Option<&mut Box<crate::native::ledger::Ledger>> {
        match self.guardian.as_mut() {
            Some(child) if child.run() == run => {
                child.ledger_for(run).and_then(|ledger| ledger.as_mut())
            }
            _ => self.native_runtime.ledger.as_mut(),
        }
    }
}
