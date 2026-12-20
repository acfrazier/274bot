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
    pub(super) dirty: crate::DirtyFamilies,
    pub(super) packet_delta: u64,
}

/// Snapshot metadata returned from publishing one frame status row.
#[derive(Clone)]
pub(super) struct PublishedFrameStatus {
    pub(super) up: bool,
    pub(super) here: Option<(i32, i32, i32)>,
    #[cfg(feature = "js")]
    pub(super) active_world: Option<u16>,
}

/// The last published frame's non-snapshot inputs. A frame may skip the row
/// rewrite only when every one of these is unchanged and no snapshot family
/// moved.
pub(super) struct FrameStatusCache {
    published: PublishedFrameStatus,
    ready: bool,
    run_sends: u32,
    condition: api::condition::BotCondition,
    welcome_step: crate::login_readiness::WelcomeStep,
    random: RandomStatus,
    client_ingame: bool,
    runenergy: i32,
    scene_state: i32,
    main_modal_id: i32,
    tutorial_pending: bool,
    tile: Option<(i32, i32, i32)>,
    player: String,
    traffic: (u64, u64),
    chat_seq: u64,
    chat_head: String,
    login_latch_reason: Option<crate::play_login::LoginLatchReason>,
    paint: Option<Arc<script::paint::ScriptPaint>>,
    survival: script::survival::SurvivalReport,
}

fn same_paint(
    a: &Option<Arc<script::paint::ScriptPaint>>,
    b: &Option<Arc<script::paint::ScriptPaint>>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn chat_view(c: &Client, ready: bool) -> (u64, &str) {
    if ready {
        (c.chat_seq(), c.latest_chat_text())
    } else {
        (0, "")
    }
}

impl FrameStatusCache {
    fn unchanged(&self, row: &StatusRowInput<'_>) -> bool {
        let input = row.frame;
        let c = row.c;
        let (chat_seq, chat_head) = chat_view(c, input.ready);
        let traffic = c.stream_traffic().unwrap_or((0, 0));
        self.ready == input.ready
            && self.run_sends == input.run_sends
            && self.condition == input.condition
            && self.welcome_step == *input.welcome_step
            && self.random == *input.status
            && self.client_ingame == c.ingame()
            && self.runenergy == if input.ready { c.runenergy() } else { 0 }
            && self.scene_state == row.scene_state
            && self.main_modal_id == row.main_modal_id
            && self.tutorial_pending == row.tutorial_pending
            && self.tile == row.tile
            && self.player == row.player
            && self.traffic == traffic
            && self.chat_seq == chat_seq
            && self.chat_head == chat_head
            && self.login_latch_reason == row.login_latch_reason
            && self.survival == row.survival
            && same_paint(&self.paint, row.paint)
    }

    fn refresh(&mut self, row: &StatusRowInput<'_>, published: PublishedFrameStatus) {
        let input = row.frame;
        let c = row.c;
        let (chat_seq, chat_head) = chat_view(c, input.ready);
        self.published = published;
        self.ready = input.ready;
        self.run_sends = input.run_sends;
        self.condition = input.condition;
        self.welcome_step.clone_from(input.welcome_step);
        self.random.clone_from(input.status);
        self.client_ingame = c.ingame();
        self.runenergy = if input.ready { c.runenergy() } else { 0 };
        self.scene_state = row.scene_state;
        self.main_modal_id = row.main_modal_id;
        self.tutorial_pending = row.tutorial_pending;
        self.tile = row.tile;
        self.player.clone_from(&row.player);
        self.traffic = c.stream_traffic().unwrap_or((0, 0));
        self.chat_seq = chat_seq;
        self.chat_head.clear();
        self.chat_head.push_str(chat_head);
        self.login_latch_reason = row.login_latch_reason;
        self.survival = row.survival;
        self.paint.clone_from(row.paint);
    }

    fn first(row: &StatusRowInput<'_>, published: PublishedFrameStatus) -> Self {
        let input = row.frame;
        let c = row.c;
        let (chat_seq, chat_head) = chat_view(c, input.ready);
        Self {
            published,
            ready: input.ready,
            run_sends: input.run_sends,
            condition: input.condition,
            welcome_step: input.welcome_step.clone(),
            random: input.status.clone(),
            client_ingame: c.ingame(),
            runenergy: if input.ready { c.runenergy() } else { 0 },
            scene_state: row.scene_state,
            main_modal_id: row.main_modal_id,
            tutorial_pending: row.tutorial_pending,
            tile: row.tile,
            player: row.player.clone(),
            traffic: c.stream_traffic().unwrap_or((0, 0)),
            chat_seq,
            chat_head: chat_head.to_owned(),
            login_latch_reason: row.login_latch_reason,
            paint: row.paint.clone(),
            survival: row.survival,
        }
    }
}

/// One status row's frame inputs, read before the row is rewritten.
struct StatusRowInput<'a> {
    c: &'a Client,
    frame: &'a FrameStatusInput<'a>,
    name: &'a str,
    paint: &'a Option<Arc<script::paint::ScriptPaint>>,
    survival: script::survival::SurvivalReport,
    login_latch_reason: Option<crate::play_login::LoginLatchReason>,
    scene_state: i32,
    main_modal_id: i32,
    tutorial_pending: bool,
    tile: Option<(i32, i32, i32)>,
    player: String,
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
            let bot = self
                .ctx
                .args
                .slot_nav
                .lock()
                .expect("slot_nav mutex poisoned");
            Some(bot.aux.inspect.published_core_facts())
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
        let row = self.build_status_row_input(c, input, name, &paint);
        let skippable = !input.dirty.any() && input.packet_delta == 0 && !input.session_boundary;
        if skippable {
            if let Some(cached) = self.status_cache.borrow().as_ref() {
                if cached.unchanged(&row) {
                    return cached.published.clone();
                }
            }
        }
        self.write_frame_status(&row)
    }

    fn build_status_row_input<'b>(
        &self,
        c: &'b Client,
        input: &'b FrameStatusInput<'b>,
        name: &'b str,
        paint: &'b Option<Arc<script::paint::ScriptPaint>>,
    ) -> StatusRowInput<'b> {
        let survival =
            script_survival_of(&self.ctx.args.slot_scripts, &self.ctx.args.slot_nav, name);
        let login_latch_reason = self.ctx.args.arm.login_latch_reason();
        let player = self
            .nav_snapshot
            .local_player()
            .and_then(|p| p.player.actor.name.as_deref())
            .unwrap_or("")
            .to_owned();
        StatusRowInput {
            c,
            frame: input,
            name,
            paint,
            survival,
            login_latch_reason,
            scene_state: self.nav_snapshot.scene_state(),
            main_modal_id: self.nav_snapshot.modals().main,
            tutorial_pending: self.nav_snapshot.tutorial_pending(),
            tile: self.nav_snapshot.tile(),
            player,
        }
    }

    fn write_frame_status(&self, row: &StatusRowInput<'_>) -> PublishedFrameStatus {
        let mut all = lock_statuses(&self.ctx.args.slot_statuses);
        let Some(s) = self.status_row_mut(&mut all, row.name) else {
            *self.status_cache.borrow_mut() = None;
            return PublishedFrameStatus {
                up: false,
                here: None,
                #[cfg(feature = "js")]
                active_world: None,
            };
        };
        let up = self.update_status_row(s, row);
        let published = PublishedFrameStatus {
            up,
            here: self.nav_snapshot.tile(),
            #[cfg(feature = "js")]
            active_world: s.world,
        };
        let mut cache = self.status_cache.borrow_mut();
        match cache.as_mut() {
            Some(cached) => cached.refresh(row, published.clone()),
            None => *cache = Some(FrameStatusCache::first(row, published.clone())),
        }
        published
    }

    fn status_row_mut<'b>(
        &self,
        all: &'b mut [crate::play_status::SlotStatus],
        name: &str,
    ) -> Option<&'b mut crate::play_status::SlotStatus> {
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
        idx.and_then(|i| all.get_mut(i))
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
