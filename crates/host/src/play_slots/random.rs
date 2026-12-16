use std::sync::Arc;

use crate::DetectedRandom;

use crate::play_login::SlotArm;
use crate::script_runtime::{script_slot, script_slot_or_insert, ScriptWall};
use crate::RandomClaim;

/// The Fight service of a slot (design V11D 4.1): the slot's arm, where the
/// Guardian and the observation share their one frame's port, and the
/// selected content the child prices its escape from.
pub(crate) struct FightService {
    arm: Arc<SlotArm>,
    game_data: Arc<api::game_data::SelectedGameData>,
}

impl FightService {
    pub(crate) fn new(arm: Arc<SlotArm>, game_data: Arc<api::game_data::SelectedGameData>) -> Self {
        Self { arm, game_data }
    }
}

/// The script callback is edge-triggered. Load's cached ignore membership
/// can change independently while the Guardian keeps the same solver. The
/// same adapter carries the Guardian's Fight to the slot's child.
pub(crate) struct ScriptRandomClaims {
    scripts: ScriptWall,
    name: String,
    fight: Option<FightService>,
}

impl ScriptRandomClaims {
    pub(crate) fn new(scripts: ScriptWall, name: String) -> Self {
        Self {
            scripts,
            name,
            fight: None,
        }
    }

    /// The adapter with a Fight service. Without one every offer is refused,
    /// and the Guardian flees as it always did.
    pub(crate) fn with_fight(mut self, fight: FightService) -> Self {
        self.fight = Some(fight);
        self
    }
}

impl crate::RandomClaimSource for ScriptRandomClaims {
    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim {
        let Some(slot) = script_slot(&self.scripts, &self.name) else {
            return RandomClaim::Host;
        };
        let Ok(mut slot) = slot.lock() else {
            return RandomClaim::Host;
        };
        slot.on_random(event)
    }

    fn current_claim(&mut self, event: &DetectedRandom) -> Option<RandomClaim> {
        let slot = script_slot(&self.scripts, &self.name)?;
        let slot = slot.lock().ok()?;
        slot.current_random_claim(event)
    }

    /// A missing slot is no runtime: a claim made under one returns to Host.
    fn runtime(&mut self) -> Option<crate::ClaimRuntime> {
        let slot = script_slot(&self.scripts, &self.name)?;
        let slot = slot.lock().ok()?;
        let (incarnation, run) = slot.random_claim_runtime();
        Some(crate::ClaimRuntime::new(incarnation, run))
    }

    /// The child lives in the slot, whatever card it holds: a slot that never
    /// loaded one gets its cell here.
    fn fight_offer(
        &mut self,
        offer: &api::random::FightOffer,
    ) -> Result<(), api::random::FightReason> {
        let service = self
            .fight
            .as_ref()
            .ok_or(api::random::FightReason::NoService)?;
        let slot = script_slot_or_insert(&self.scripts, &self.name);
        let mut slot = slot
            .lock()
            .map_err(|_| api::random::FightReason::NoService)?;
        slot.guardian_offer(*offer, &service.game_data)
    }

    fn fight_revoke(&mut self, token: api::random::FightToken, cancel: api::random::FightCancel) {
        let Some(slot) = script_slot(&self.scripts, &self.name) else {
            return;
        };
        let Ok(mut slot) = slot.lock() else {
            return;
        };
        slot.guardian_revoke_token(token, cancel);
    }

    fn fight_read(&mut self, token: api::random::FightToken) -> Option<api::random::FightRead> {
        let slot = script_slot(&self.scripts, &self.name)?;
        let slot = slot.lock().ok()?;
        slot.guardian_read(token)
    }

    fn fight_release(&mut self, token: api::random::FightToken) {
        if let Some(service) = &self.fight {
            service.arm.fight.release(token);
        }
        let Some(slot) = script_slot(&self.scripts, &self.name) else {
            return;
        };
        let Ok(mut slot) = slot.lock() else {
            return;
        };
        slot.guardian_release(token);
    }

    fn fight_stage_escape(&mut self, intent: crate::EscapeIntent) {
        if let Some(service) = &self.fight {
            service.arm.fight.stage(intent);
        }
    }

    fn fight_take_sent(&mut self, token: api::random::FightToken) -> Option<crate::SentEscape> {
        self.fight.as_ref()?.arm.fight.take_sent(token)
    }
}
