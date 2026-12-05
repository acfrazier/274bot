//! The isolate side of [`script::travel`]: a stepping row's [`Cx`] as the
//! travel cores' [`Host`] — its op batch, deadline clock and hooks — and
//! the isolate's walk-wait, inspect-wait, reach, event-signal and selected
//! content stores. The cores read the posted scene through
//! [`script::hunt::scene`]'s zero-copy lens ([`crate::compat::hunt_host`]);
//! nothing here knows a travel policy.
//!
//! Frozen `openDialogue`'s `Reach.entityOp` stays the isolate's
//! [`NpcReach`]: the boat-fare core holds it as an [`NpcLeg`] and steps it
//! through the row that holds the core.

use crate::compat::reach_entity::{talk_row, NpcReach, NpcReachOpts, TalkExpect};
use crate::machine::Cx;
use crate::materialize::reach_query;
use crate::scene::{event_signal, inspect_wait, selected_data, walk_wait};
use api::game_data::SelectedGameData;
use api::query::ReachQueryView;
use api::snapshot::WorldTile;
use script::economy::dialog::DIALOGUE_OPEN_MS;
use script::hunt::InstantTaskClock;
use script::interact::InteractReq;
use script::reach_rules::Target;
use script::travel::{Host, NpcLeg};
use serde_json::Value;
use std::any::Any;
use std::sync::Arc;

impl NpcLeg for NpcReach {
    fn pop_log(&mut self) -> Option<String> {
        NpcReach::pop_log(self)
    }

    fn release(&self) -> Option<InteractReq> {
        NpcReach::release(self)
    }
}

impl Host for Cx<'_> {
    fn emit(&mut self, op: InteractReq) {
        Cx::emit(self, op);
    }

    fn clock(&mut self) -> &mut InstantTaskClock {
        Cx::clock(self)
    }

    fn has(&self, hook: usize) -> bool {
        Cx::has(self, hook)
    }

    fn user_move_intent_baseline(&self) -> u64 {
        Cx::user_move_intent_baseline(self)
    }

    fn user_move_intent_interrupted(&self) -> bool {
        Cx::user_move_intent_interrupted(self)
    }

    fn event_pending(&self) -> bool {
        event_signal::pending()
    }

    fn arrived(&self, dest: WorldTile, radius: i32) -> bool {
        reach_query::arrived(dest, radius)
    }

    fn reach_view(&self, read: &mut dyn FnMut(&ReachQueryView)) {
        reach_query::with_view(|view| read(view));
    }

    fn walk_wait(&self, input: &Value) -> Value {
        walk_wait::dispatch(input)
    }

    fn walk_wait_update_baseline(&self, token: u64, baseline: u64) {
        walk_wait::update_baseline(token, baseline);
    }

    fn walk_wait_owns(&self, token: u64) -> bool {
        walk_wait::owns(token)
    }

    fn walk_wait_take_rearm(&self, token: u64) -> bool {
        walk_wait::take_rearm(token)
    }

    fn take_repath(&self) -> bool {
        walk_wait::take_repath()
    }

    fn request_repath(&self) {
        walk_wait::request_repath();
    }

    fn inspect_wait(&self, input: &Value) -> Value {
        inspect_wait::dispatch(input)
    }

    fn selected_data(&self) -> Result<Arc<SelectedGameData>, &'static str> {
        selected_data::selected_data().ok_or(selected_data::GAME_DATA_UNAVAILABLE)
    }

    fn talk_target(&self, npc: &str) -> Option<Target<'static>> {
        talk_row(npc).map(|row| row.target())
    }

    fn open_dialogue(&mut self, npc: &str) -> Box<dyn NpcLeg> {
        Box::new(NpcReach::new(
            npc,
            NpcReachOpts {
                expect: TalkExpect::DialogReady,
                expect_ms: DIALOGUE_OPEN_MS,
                retry_after_timeout: false,
                probe_unreachable: true,
                skip_click_when_expected: true,
            },
        ))
    }

    fn step_npc_leg(&mut self, leg: &mut dyn NpcLeg) -> Option<&'static str> {
        let leg: &mut dyn Any = leg;
        leg.downcast_mut::<NpcReach>()
            .expect("travel NPC legs are the isolate's NpcReach")
            .step(self)
    }
}
