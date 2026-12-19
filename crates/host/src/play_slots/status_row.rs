use std::sync::Arc;

use client_adapter::Client;

use crate::play_status::{apply_startup_phase, copy_stream_bytes, lock_statuses, StartupSample};
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use crate::script_runtime::script_slot;
use crate::script_runtime::{
    publish_script_paint, publish_script_survival, script_paint_of, script_survival_of,
};
use crate::RandomStatus;

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use super::catalog::{bounded_guardian_fact, observe_slot_catalog_and_paired, SlotObserve};
use super::runner::SlotFrameRunner;

/// Frame-level inputs needed to publish one slot status row.
pub(super) struct FrameStatusInput<'a> {
    pub(super) ready: bool,
    pub(super) run_sends: u32,
    pub(super) status: &'a RandomStatus,
    pub(super) session_boundary: bool,
    pub(super) condition: api::condition::BotCondition,
    pub(super) welcome_step: &'a crate::login_readiness::WelcomeStep,
}

/// Snapshot metadata returned from publishing one frame status row.
pub(super) struct PublishedFrameStatus {
    pub(super) up: bool,
    pub(super) here: Option<(i32, i32, i32)>,
    #[cfg(feature = "js")]
    pub(super) active_world: Option<u16>,
}

/// One status row's frame inputs, read before the row is rewritten.
struct StatusRowInput<'a> {
    c: &'a Client,
    frame: &'a FrameStatusInput<'a>,
    name: &'a str,
    paint: &'a Option<Arc<script::paint::ScriptPaint>>,
    survival: script::survival::SurvivalReport,
    login_latch_reason: Option<crate::play_login::LoginLatchReason>,
}

impl<'a> SlotFrameRunner<'a> {
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub(super) fn publish_catalog_and_paired(&self, status: &RandomStatus, session_boundary: bool) {
        let name = self.ctx.username;
        let copies_inspect = self.ctx.args.slot_catalog_core.copies_route_inspect();
        let inspect = if copies_inspect {
            let navs = self
                .ctx
                .args
                .slot_navs
                .lock()
                .expect("slot_navs mutex poisoned");
            navs.get(name)
                .map(|bot| bot.aux.inspect.published_core_facts())
        } else {
            None
        };
        observe_slot_catalog_and_paired(
            &self.ctx.args.slot_catalog_core,
            &self.ctx.args.slot_paired_core,
            SlotObserve {
                account: name,
                snapshot: &self.nav_snapshot,
                names: self.ctx.args.slot_obj_names.as_ref(),
                session_boundary,
            },
            || self.slot_lifecycle_receipt(name),
            || bounded_guardian_fact(status),
            inspect,
        );
    }

    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    /// This slot's bounded lifecycle receipt, if its script slot is live.
    fn slot_lifecycle_receipt(&self, name: &str) -> Option<script::ScriptLifecycleReceipt> {
        let slot = script_slot(&self.ctx.args.slot_scripts, name)?;
        let guard = slot.lock().ok()?;
        guard.lifecycle_receipt()
    }

    pub(super) fn publish_frame_status(
        &self,
        c: &Client,
        input: &FrameStatusInput<'_>,
    ) -> PublishedFrameStatus {
        let name = self.ctx.username;
        let paint = script_paint_of(&self.ctx.args.slot_scripts, name);
        let survival =
            script_survival_of(&self.ctx.args.slot_scripts, &self.ctx.args.slot_navs, name);
        let login_latch_reason = self.ctx.args.arm.login_latch_reason();
        let row = StatusRowInput {
            c,
            frame: input,
            name,
            paint: &paint,
            survival,
            login_latch_reason,
        };
        let mut all = lock_statuses(&self.ctx.args.slot_statuses);
        let mut up = false;
        let mut here = None;
        #[cfg(feature = "js")]
        let mut active_world = None;
        let hint = self.status_row_hint.get();
        let idx = if all.get(hint).is_some_and(|s| s.username == name) {
            Some(hint)
        } else {
            let found = all.iter().position(|s| s.username == name);
            if let Some(i) = found {
                self.status_row_hint.set(i);
            }
            found
        };
        if let Some(s) = idx.and_then(|i| all.get_mut(i)) {
            up = self.update_status_row(s, &row);
            here = self.nav_snapshot.tile();
            #[cfg(feature = "js")]
            {
                active_world = s.world;
            }
        }
        PublishedFrameStatus {
            up,
            here,
            #[cfg(feature = "js")]
            active_world,
        }
    }

    /// Update this slot's status row from the frame's facts; returns whether
    /// the row counts as up.
    fn update_status_row(
        &self,
        s: &mut crate::play_status::SlotStatus,
        input: &StatusRowInput<'_>,
    ) -> bool {
        let c = input.c;
        let name = input.name;
        let paint = input.paint;
        let survival = input.survival;
        let login_latch_reason = input.login_latch_reason;
        let input = input.frame;
        s.ingame = input.ready;
        s.scene_state = self.nav_snapshot.scene_state();
        s.login_latched = login_latch_reason.is_some();
        s.login_latch_reason = login_latch_reason;
        apply_startup_phase(
            s,
            name,
            StartupSample {
                ready: input.ready,
                client_ingame: c.ingame(),
            },
        );
        s.runenergy = if input.ready { c.runenergy() } else { 0 };
        s.run_sends = input.run_sends;
        s.main_modal_id = self.nav_snapshot.modals().main;
        s.welcome_hold = input.welcome_step.hold;
        s.welcome_failure.clone_from(&input.welcome_step.failure);
        if input.welcome_step.notice.is_some() {
            s.welcome_notice.clone_from(&input.welcome_step.notice);
        }
        apply_status_stream_facts(c, s, input.ready);
        self.apply_status_snapshot_facts(s, input);
        s.condition = input.condition;
        publish_script_survival(s, survival, input.session_boundary);
        publish_script_paint(s, paint.clone());
        s.is_up()
    }

    /// Apply the snapshot-derived facts to the status row: the tutorial box,
    /// this frame's random status, the tile and the local player name.
    fn apply_status_snapshot_facts(
        &self,
        s: &mut crate::play_status::SlotStatus,
        input: &FrameStatusInput<'_>,
    ) {
        s.tutorial_pending = self.nav_snapshot.tutorial_pending();
        s.random = if input.session_boundary {
            RandomStatus::default()
        } else {
            input.status.clone()
        };
        let (tx, tz, level) = self.nav_snapshot.tile().unwrap_or((-1, -1, -1));
        s.tile_x = tx;
        s.tile_z = tz;
        s.tile_level = level;
        let next_player = self
            .nav_snapshot
            .local_player()
            .and_then(|p| p.player.actor.name.as_deref())
            .unwrap_or("");
        if s.player != next_player {
            s.player.clear();
            s.player.push_str(next_player);
        }
    }
}

/// Apply the stream/chat facts to the status row: the copied stream bytes,
/// the chat head (gated on readiness) and the chat sequence.
fn apply_status_stream_facts(c: &Client, s: &mut crate::play_status::SlotStatus, ready: bool) {
    copy_stream_bytes(c, s);
    let next_seq = if ready { c.chat_seq() } else { 0 };
    if !ready {
        s.chat_head.clear();
        s.chat_seq = 0;
        return;
    }
    if s.chat_seq != next_seq {
        let latest = c.latest_chat_text();
        if s.chat_head != latest {
            s.chat_head.clear();
            s.chat_head.push_str(latest);
        }
        s.chat_seq = next_seq;
    } else {
        let latest = c.latest_chat_text();
        if s.chat_head != latest {
            s.chat_head.clear();
            s.chat_head.push_str(latest);
        }
    }
}
