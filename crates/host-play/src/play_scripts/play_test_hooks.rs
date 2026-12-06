//! Test-support Play hooks: the integration-test surface probe, the offline
//! data/world fixtures and the post-frame observers. Every item here is
//! gated on `test-support` (or `test`) like the hooks it replaces.
use std::sync::Arc;

use crate::script_runtime::script_slot;
use crate::Play;

impl Play {
    /// Evaluate an integration-test expression through the existing surface probe.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn script_probe_for_test(
        &self,
        name: &str,
        expression: &str,
    ) -> Result<serde_json::Value, String> {
        let slot = script_slot(&self.scripting.scripts, name).ok_or("missing script slot")?;
        let slot = slot.lock().map_err(|_| "script slot retiring")?;
        slot.probe(expression).map_err(|error| error.to_string())
    }

    /// Offline configuration fixtures use real generated facts without loading
    /// a client cache. Production only receives facts through ServerProfile.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_script_test_data(&mut self, data: Arc<api::game_data::SelectedGameData>) {
        assert!(self
            .scripting
            .scripts
            .lock()
            .expect("scripts mutex poisoned")
            .is_empty());
        self.assets.game_data = Some(data);
    }
    /// Bind a synthetic navigation world and selected bank facts to a test Play.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_script_test_world(&mut self, world: Arc<nav_planner::world::NavWorld>) {
        assert!(self
            .scripting
            .scripts
            .lock()
            .expect("scripts mutex poisoned")
            .is_empty());
        let data = Arc::clone(
            self.assets
                .game_data
                .as_ref()
                .expect("bind selected script test data first"),
        );
        world
            .bind_named_bank_facts(&data)
            .expect("bind selected script test bank facts");
        self.assets.named_banks = Arc::clone(
            world
                .named_bank_facts()
                .expect("selected script test bank facts"),
        );
        self.nav.world = Some(world);
    }
    /// Clear the selected navigation world and its bank facts in a test Play.
    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_script_test_world(&mut self) {
        assert!(self
            .scripting
            .scripts
            .lock()
            .expect("scripts mutex poisoned")
            .is_empty());
        self.nav.world = None;
        self.assets.named_banks = Arc::new(api::named_banks::NamedBankFacts::empty());
    }

    /// Install a read-only harness observer before spawning slots. It runs once
    /// after native execution and same-frame walk completion for each received
    /// PLAYER_INFO edge. Its storage and call are absent from product builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_post_native_player_info_observer(
        &mut self,
        observer: impl Fn(&client::client::Client, &str) + Send + Sync + 'static,
    ) {
        self.post_native_player_info = Some(Arc::new(observer));
    }

    /// Install a read-only harness observer before spawning slots. It runs each
    /// client frame after the real host policy copy and native observation.
    /// Its storage and call exist only with the test-support feature.
    #[cfg(feature = "test-support")]
    pub fn set_post_host_frame_observer(
        &mut self,
        observer: impl Fn(&client::client::Client, &str) + Send + Sync + 'static,
    ) {
        self.post_host_frame = Some(Arc::new(observer));
    }
}
