use super::*;

impl Run {
    /// Start a slot that has no foreign catalog card: the native gatherer, or
    /// the Luau gatherer arm.
    pub(super) fn start_without_catalog(
        &self,
        play: &Play,
        name: &str,
        card_bag: &Arc<script::native::SettingsBag>,
    ) -> Result<bool, String> {
        // Avoid cloning the settings bag while a settings copy holds
        // admission; the dispatcher rechecks the lock, so a racing hold
        // stays fail-closed.
        let start_hold = play
            .scripting
            .script_start_hold
            .lock()
            .map_err(|_| "script start hold unavailable".to_string())?;
        if start_hold.upgrade().is_some() {
            return Ok(false);
        }
        drop(start_hold);
        #[cfg(feature = "luau")]
        if self.luau_arm == Some(LuauGathererArm::Luau) {
            return match play.script_start_luau_typed(
                name,
                LUAU_GATHERER_SOURCE.to_owned(),
                Some(card_bag.as_ref().clone()),
            ) {
                Ok(()) => Ok(true),
                Err(script::StartLoadError::Waiting(_)) => Ok(false),
                Err(error) => Err(format!("luau_gatherer_start_failed:{name}:{error}")),
            };
        }
        match play.script_start_typed(name, script::gatherer::CARD.id, card_bag.as_ref().clone()) {
            Ok(()) => Ok(true),
            Err(script::StartLoadError::Waiting(_)) => Ok(false),
            Err(error) => Err(format!("gatherer_native_start_failed:{name}:{error}")),
        }
    }

    /// Start a slot with its foreign catalog card.
    pub(super) fn start_with_catalog(
        &self,
        play: &Play,
        name: &str,
        card: &Arc<script_js::surface::JsStartCard>,
        card_bag: &Arc<script::native::SettingsBag>,
        loadouts: &Arc<[api::loadout::Loadout]>,
    ) -> Result<bool, String> {
        // This fixture-owned loadout path starts the slot directly; take the
        // same hold lock as dispatch_start through the slot call, so publishing
        // a copy cannot race admission.
        let start_hold = play
            .scripting
            .script_start_hold
            .lock()
            .map_err(|_| "script start hold unavailable".to_string())?;
        if start_hold.upgrade().is_some() {
            return Ok(false);
        }
        if self.scenario_name.as_deref() == Some("thiever")
            && std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1")
        {
            return self.start_sustained_thiever(play, name, card, card_bag);
        }
        // Fixtures must not read the operator's saved loadouts.
        let slot = crate::script_slot_or_insert(&play.scripting.scripts, name);
        let mut slot = slot.lock().expect("slot mutex poisoned");
        let start = crate::script_runtime::js_surface_start_for_account(
            Arc::clone(card),
            name,
            crate::script_runtime::JsSurfaceInputs {
                settings_bag: Some(Arc::clone(card_bag)),
                game_data: play.game_data(),
                named_banks: play.named_banks(),
                loadouts: Arc::clone(loadouts),
                wilderness_rules: Arc::clone(&play.nav.wilderness_rules),
            },
        );
        slot.start_surface(start)
            .map_err(|error| error.to_string())?;
        drop(slot);
        play.wake(name);
        Ok(true)
    }

    /// The sustained thiever fixture: food-withdraw settings and a fixed
    /// loadout, started directly on the slot.
    fn start_sustained_thiever(
        &self,
        play: &Play,
        name: &str,
        card: &Arc<script_js::surface::JsStartCard>,
        card_bag: &Arc<script::native::SettingsBag>,
    ) -> Result<bool, String> {
        let mut bag = card_bag.as_ref().clone();
        bag.insert("banking".into(), serde_json::json!("Auto"));
        bag.insert("loadout".into(), serde_json::json!("Memory food"));
        bag.insert("foodWithdraw".into(), serde_json::json!(22));
        bag.insert("bankAtFood".into(), serde_json::json!(3));
        let slot = crate::script_slot_or_insert(&play.scripting.scripts, name);
        let mut slot = slot.lock().expect("slot mutex poisoned");
        let loadouts: Arc<[api::loadout::Loadout]> =
            vec![api::loadout::Loadout::new("Memory food").with_carry("Lobster", 1)].into();
        let start = crate::script_runtime::js_surface_start_for_account(
            Arc::clone(card),
            name,
            crate::script_runtime::JsSurfaceInputs {
                settings_bag: Some(Arc::new(bag)),
                game_data: play.game_data(),
                named_banks: play.named_banks(),
                loadouts,
                wilderness_rules: Arc::clone(&play.nav.wilderness_rules),
            },
        );
        slot.start_surface(start)
            .map_err(|error| error.to_string())?;
        drop(slot);
        play.wake(name);
        Ok(true)
    }
}
