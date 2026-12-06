use super::super::pack_cached_reach;
use super::frame::{ObserveFrame, PackWilderness, SlotTickInput};
use super::observe::ObserveWake;
#[cfg(any(feature = "js", feature = "luau"))]
use super::surface::{note_seat_page, post_surface_page, SurfacePageDelivery};
use crate::play_login::SlotArm;
use api::interact::Driver;
use api::snapshot::GameSnapshot;
#[cfg(any(feature = "js", feature = "luau"))]
use script::surface::{InputDelivery, SurfaceWake};
use script::{ScriptCtx, SlotScript};

#[cfg(feature = "memory-profile")]
pub(super) type WorkOracleTickConsumed = bool;

#[cfg(not(feature = "memory-profile"))]
pub(super) type WorkOracleTickConsumed = ();

/// The borrowed inputs one running tick hands its compiled context: the game
/// data and reach pack, the bank read, the seat gate, the walk-danger and
/// wilderness views, and the condition facts. Built once per tick.
struct TickBorrows<'a> {
    selected: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
    world_members: api::selected::Truth,
    packed: Option<super::super::script_snapshot::PackedReach>,
    bank_memory: Option<parking_lot::RwLockReadGuard<'a, api::bank_memory::BankMemory>>,
    service_gate_guard: Option<parking_lot::MappedMutexGuard<'a, api::lifecycle::SessionGate>>,
    walk_danger: Option<crate::walk_permissions::SelectionDangerQuery<'a>>,
    wilderness: Option<PackWilderness<'a>>,
    condition: Option<api::condition::BotCondition>,
    poison_unknown_pulse: Option<u8>,
    pvp_globals: Option<script::native::PvpGlobals>,
}

impl<'a> TickBorrows<'a> {
    fn new(
        frame: &'a ObserveFrame<'_>,
        snapshot: Option<&'a GameSnapshot>,
        slot: &mut SlotScript,
        tick_input: &SlotTickInput<'_>,
    ) -> Self {
        let selected = slot.compiled_game_data();
        let world_members = slot.world_members();
        let packed = selected.as_ref().map(|_| {
            pack_cached_reach(
                slot.reach_pack_cache(),
                snapshot,
                frame.here,
                frame.world.as_deref(),
                frame.canlight,
            )
        });
        // The compiled tick borrows the account's bank memory through this read
        // guard and nothing after it does (design-bank-snapshot §1.2): the guard
        // ends with this function, before effect dispatch, logging and queued cheats.
        let bank_memory = frame.bank_memory.map(parking_lot::RwLock::read);
        // Keep the real lifecycle gate stable through this callback.
        // Its guard drops when this function returns, before the caller
        // dispatches host effects.
        let service_gate_guard = if slot.native_run().is_some() || slot.surface_active() {
            frame.service_arm.map(SlotArm::session_gate)
        } else {
            None
        };
        let walk_danger = frame.world.as_deref().map(|world| {
            crate::walk_permissions::SelectionDangerQuery::new(
                frame.navs,
                frame.name,
                world,
                snapshot,
                tick_input.walk_permissions,
            )
        });
        let wilderness = frame
            .world
            .as_deref()
            .and_then(|world| nav_planner::producer::wilderness_view(world).ok())
            .map(PackWilderness);
        let (condition, poison_unknown_pulse, pvp_globals) = tick_condition_facts(frame);
        Self {
            selected,
            world_members,
            packed,
            bank_memory,
            service_gate_guard,
            walk_danger,
            wilderness,
            condition,
            poison_unknown_pulse,
            pvp_globals,
        }
    }
}

/// The condition, unknown-pulse and pvp-globals facts the bot's navigation record
/// holds, copied out so the slot's owner and tables are not borrowed.
fn tick_condition_facts(
    frame: &ObserveFrame<'_>,
) -> (
    Option<api::condition::BotCondition>,
    Option<u8>,
    Option<script::native::PvpGlobals>,
) {
    let navs = frame.navs.lock().expect("navs mutex poisoned");
    let bot = navs.get(frame.name);
    (
        bot.and_then(|bot| bot.condition.current().copied()),
        bot.map(|bot| bot.condition.unknown_pulse()),
        // The cached, worker-built projection of the shared
        // preferences; a cold or refused store reads as no
        // setting, which a combat request then treats as off.
        bot.and_then(|bot| bot.walk_globals_store.as_ref())
            .and_then(|preferences| preferences.pvp_globals().ok()),
    )
}

/// The isolate-hold path of a running tick: the lent or posted isolate gets its
/// hold tick, and a seat with no surface is held in place.
fn tick_held_isolate(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    wrote: &mut bool,
) -> WorkOracleTickConsumed {
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = (driver, snapshot, tick_input, wrote);
    #[cfg(any(feature = "js", feature = "luau"))]
    if slot.surface_active() && matches!(slot.surface_input_delivery(), InputDelivery::Lent) {
        let mut ctx = ScriptCtx {
            driver,
            tick: frame.tick,
            here: frame.here,
            walk: None,
            walk_with: None,
            inv: frame.inv,
            snapshot,
            obj_names: frame.obj_names,
            compiled: script::CompiledTick {
                hold: tick_input.isolate_hold,
                ..Default::default()
            },
        };
        let _accepted = post_surface_page(
            frame,
            snapshot,
            slot,
            tick_input,
            SurfacePageDelivery::Lent {
                wake: SurfaceWake::Tick {
                    held: tick_input.isolate_hold,
                },
                ctx: &mut ctx,
            },
        );
        *wrote = true;
    }
    if !frame.guardian_hold && !slot.surface_active() {
        slot.seat_held_tick();
    }
    // Isolate: tick for onPaint only (hold gate inside V8 via
    // snapshot.hold). Recovery hold is distinct from guardian hold:
    // nav follow of the owned recovery route continues, but script
    // walk arms are not provided. Compiled: skip on guardian hold.
    #[cfg(feature = "js")]
    if slot.surface_active() && matches!(slot.surface_input_delivery(), InputDelivery::Posted) {
        slot.on_game_tick(&mut ScriptCtx {
            driver,
            tick: frame.tick,
            here: frame.here,
            walk: None,
            walk_with: None,
            inv: frame.inv,
            snapshot,
            obj_names: frame.obj_names,
            compiled: script::CompiledTick {
                hold: tick_input.isolate_hold,
                ..Default::default()
            },
        });
        *wrote = true;
    }
    #[cfg(feature = "memory-profile")]
    {
        false
    }
    #[cfg(not(feature = "memory-profile"))]
    {}
}

/// Post the posted isolate's snapshot page ahead of the tick, unless this
/// wake is a seat answer (its page posts after its poll).
#[cfg(feature = "js")]
fn post_posted_tick_page(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
) {
    if tick_input.wake != ObserveWake::SeatAnswer
        && slot.surface_active()
        && matches!(slot.surface_input_delivery(), InputDelivery::Posted)
    {
        let wake_waits = tick_input.wake == ObserveWake::Evidence;
        post_surface_page(
            frame,
            snapshot,
            slot,
            tick_input,
            SurfacePageDelivery::Posted { wake_waits },
        );
    }
}

pub(super) fn tick_running_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    wrote: &mut bool,
) -> WorkOracleTickConsumed {
    #[cfg(feature = "js")]
    post_posted_tick_page(frame, snapshot, slot, tick_input);
    if tick_input.isolate_hold {
        return tick_held_isolate(frame, driver, snapshot, slot, tick_input, wrote);
    }
    let borrows = TickBorrows::new(frame, snapshot, slot, tick_input);
    let service_gate = borrows.service_gate_guard.as_deref();
    let mut ctx = ScriptCtx {
        driver,
        tick: frame.tick,
        here: frame.here,
        walk: None,
        walk_with: None,
        inv: frame.inv,
        snapshot,
        obj_names: frame.obj_names,
        compiled: script::CompiledTick {
            service_gate,
            selected: borrows.selected.as_deref(),
            reach: borrows.packed.as_ref().map(|packed| packed.view.as_ref()),
            reach_flood: borrows
                .packed
                .as_ref()
                .and_then(|packed| packed.flood.as_deref()),
            bank_memory: borrows.bank_memory.as_deref(),
            bank_preferences: slot.bank_preferences(),
            condition: borrows.condition,
            poison_unknown_pulse: borrows.poison_unknown_pulse,
            cure_poison: frame.cure_poison,
            collision: frame
                .world
                .as_deref()
                .and_then(|world| nav_planner::producer::collision_view(world).ok()),
            nav: tick_input.nav,
            wilderness: borrows
                .wilderness
                .as_ref()
                .map(|levels| levels as &dyn script::native::WildernessLevels),
            walk_danger: borrows
                .walk_danger
                .as_ref()
                .map(|query| query as &dyn script::native::WalkDangerQuery),
            shop_keepers: frame
                .world
                .as_deref()
                .and_then(|world| world.shop_keeper_facts()),
            hold: frame.hold || frame.ours,
            world_members: borrows.world_members,
            pvp_globals: borrows.pvp_globals,
            ..Default::default()
        },
    };
    if let Some(gate) = service_gate {
        slot.align_seat_session(gate.ready());
    }
    #[cfg(feature = "memory-profile")]
    let tick_consumed = dispatch_wake(frame, snapshot, slot, tick_input, wrote, &mut ctx);
    #[cfg(not(feature = "memory-profile"))]
    dispatch_wake(frame, snapshot, slot, tick_input, wrote, &mut ctx);
    #[cfg(feature = "memory-profile")]
    {
        tick_consumed
    }
    #[cfg(not(feature = "memory-profile"))]
    {}
}

/// Run the tick's wake through the surface (lent or posted) or the native seat,
/// with the compiled context the caller built.
fn dispatch_wake(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    wrote: &mut bool,
    ctx: &mut ScriptCtx<'_>,
) -> WorkOracleTickConsumed {
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = (frame, snapshot);
    #[cfg(feature = "memory-profile")]
    let mut tick_consumed = false;
    match tick_input.wake {
        ObserveWake::Tick => {
            #[cfg(any(feature = "js", feature = "luau"))]
            {
                if slot.surface_active()
                    && matches!(slot.surface_input_delivery(), InputDelivery::Lent)
                {
                    let _accepted = post_surface_page(
                        frame,
                        snapshot,
                        slot,
                        tick_input,
                        SurfacePageDelivery::Lent {
                            wake: SurfaceWake::Tick {
                                held: tick_input.isolate_hold,
                            },
                            ctx,
                        },
                    );
                    #[cfg(feature = "memory-profile")]
                    {
                        tick_consumed = _accepted;
                    }
                } else {
                    #[cfg(feature = "memory-profile")]
                    let native_dispatch = !slot.surface_active() && slot.native_run().is_some();
                    slot.on_game_tick(ctx);
                    #[cfg(feature = "memory-profile")]
                    {
                        tick_consumed = native_dispatch;
                    }
                }
            }
            #[cfg(all(feature = "memory-profile", not(any(feature = "js", feature = "luau"))))]
            let native_dispatch = slot.native_run().is_some();
            #[cfg(not(any(feature = "js", feature = "luau")))]
            slot.on_game_tick(ctx);
            #[cfg(all(feature = "memory-profile", not(any(feature = "js", feature = "luau"))))]
            {
                tick_consumed = native_dispatch;
            }
        }
        ObserveWake::Evidence => {
            #[cfg(any(feature = "js", feature = "luau"))]
            {
                if slot.surface_active()
                    && matches!(slot.surface_input_delivery(), InputDelivery::Lent)
                {
                    let _accepted = post_surface_page(
                        frame,
                        snapshot,
                        slot,
                        tick_input,
                        SurfacePageDelivery::Lent {
                            wake: SurfaceWake::Evidence,
                            ctx,
                        },
                    );
                } else {
                    slot.on_snapshot_change(ctx);
                }
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            slot.on_snapshot_change(ctx);
        }
        ObserveWake::SeatAnswer => {
            #[cfg(any(feature = "js", feature = "luau"))]
            dispatch_seat_answer(frame, snapshot, slot, tick_input, wrote, ctx);
        }
        ObserveWake::None => {}
    }
    if tick_input.wake != ObserveWake::SeatAnswer {
        *wrote = true;
    }
    #[cfg(feature = "memory-profile")]
    {
        tick_consumed
    }
    #[cfg(not(feature = "memory-profile"))]
    {}
}

/// Answer the seat's pending consumers. A lent surface publishes the answer as
/// its page; a posted isolate gets one page and one seat dispatch.
#[cfg(any(feature = "js", feature = "luau"))]
fn dispatch_seat_answer(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    wrote: &mut bool,
    ctx: &mut ScriptCtx<'_>,
) {
    if slot.surface_active() && matches!(slot.surface_input_delivery(), InputDelivery::Lent) {
        if slot.on_seat_answer(ctx) {
            let carried = slot.seat_answer_seq();
            let carried_terminal = slot.seat_result_seq();
            let floor = slot.seat_terminal_dispatched();
            let accepted = post_surface_page(
                frame,
                snapshot,
                slot,
                tick_input,
                SurfacePageDelivery::Lent {
                    wake: SurfaceWake::SeatPage {
                        release_floor: floor,
                    },
                    ctx,
                },
            );
            if accepted {
                slot.mark_seat_answer_dispatched(carried, carried_terminal);
            }
            note_seat_page(
                slot,
                frame.name,
                frame.tick,
                (carried, carried_terminal, floor),
                (accepted, accepted),
            );
            *wrote = true;
        }
    } else {
        // Poll only the answered consumers, then publish what
        // the poll produced as one page and one seat dispatch.
        #[cfg(feature = "js")]
        if slot.on_seat_answer(ctx) {
            let carried = slot.seat_answer_seq();
            let carried_terminal = slot.seat_result_seq();
            let floor = slot.seat_terminal_dispatched();
            let page_accepted = post_surface_page(
                frame,
                snapshot,
                slot,
                tick_input,
                SurfacePageDelivery::Posted { wake_waits: true },
            );
            let dispatch_accepted = slot.on_seat_page_at(frame.tick, floor);
            if page_accepted && dispatch_accepted {
                slot.mark_seat_answer_dispatched(carried, carried_terminal);
            }
            note_seat_page(
                slot,
                frame.name,
                frame.tick,
                (carried, carried_terminal, floor),
                (page_accepted, dispatch_accepted),
            );
            *wrote = true;
        }
    }
}

pub(super) fn step_guardian_fight_child(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    host_results_dirty: bool,
    wrote: &mut bool,
) -> bool {
    // The Guardian's Fight child (design V11D 4.2, step 5). It steps on the
    // fresh snapshot under the Guardian's own hold, only for the token the
    // Guardian published this frame, and never inside a card's tick. Its
    // rows go out through the one dispatch below, and the walk out of a
    // fight that handed over goes through its upkeep guard first.
    let Some((token, online)) = frame.service_arm.and_then(|arm| arm.fight.open()) else {
        return false;
    };
    let (true, Some(snap)) = (slot.guardian_token() == Some(token), snapshot) else {
        return false;
    };
    let facts = guardian_condition(frame);
    if online && (frame.tick_edge || frame.wait_families_dirty || host_results_dirty) {
        guardian_child_tick(frame, driver, snap, slot, online, facts);
    }
    if let (true, Some(arm)) = (online, frame.service_arm) {
        let fact = facts.0.filter(|fact| fact.tick == snap.tick());
        let blocked = slot.guardian_escape_upkeep(token, snap.tick() as u16, |guard| {
            super::super::script_walk::tick_walk_guard(
                &mut *driver,
                snap,
                guard,
                fact.as_ref(),
                Some(frame.name),
                frame.cure_poison,
            );
        });
        if blocked == Some(false) {
            if let Some(intent) = arm.fight.take_staged(token) {
                let sent = intent.send(&mut *driver, snap);
                if sent.fled() {
                    slot.guardian_escape_sent(token);
                }
                arm.fight.record_sent(sent);
                *wrote = true;
            }
        }
    }
    online && slot.guardian_has_actions()
}

/// The walk condition and unknown-pulse facts of the Guardian's bot, read under one navs lock.
fn guardian_condition(
    frame: &ObserveFrame<'_>,
) -> (Option<api::condition::BotCondition>, Option<u8>) {
    let navs = frame.navs.lock().expect("navs mutex poisoned");
    let bot = navs.get(frame.name);
    let facts = (
        bot.and_then(|bot| bot.condition.current().copied()),
        bot.map(|bot| bot.condition.unknown_pulse()),
    );
    facts
}

/// The Guardian's tick on the fresh snapshot: its compiled context with the reach
/// pack and wilderness, offered to the Guardian's Fight child.
fn guardian_child_tick(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snap: &GameSnapshot,
    slot: &mut SlotScript,
    online: bool,
    facts: (Option<api::condition::BotCondition>, Option<u8>),
) {
    let packed = pack_cached_reach(
        slot.reach_pack_cache(),
        Some(snap),
        frame.here,
        frame.world.as_deref(),
        frame.canlight,
    );
    let wilderness = frame
        .world
        .as_deref()
        .and_then(|world| nav_planner::producer::wilderness_view(world).ok())
        .map(PackWilderness);
    let mut ctx = ScriptCtx {
        driver: &mut *driver,
        tick: frame.tick,
        here: frame.here,
        walk: None,
        walk_with: None,
        inv: frame.inv,
        snapshot: Some(snap),
        obj_names: frame.obj_names,
        compiled: script::CompiledTick {
            reach: Some(packed.view.as_ref()),
            reach_flood: packed.flood.as_deref(),
            condition: facts.0,
            poison_unknown_pulse: facts.1,
            cure_poison: frame.cure_poison,
            wilderness: wilderness
                .as_ref()
                .map(|levels| levels as &dyn script::native::WildernessLevels),
            ..Default::default()
        },
    };
    slot.guardian_tick(&mut ctx, online);
}
