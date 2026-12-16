//! The host half of the posted Stop request (ADR 0023 item 29): a control
//! thread reaches the live run of a slot through the cell beside the slot
//! lock, while the slot thread holds that lock inside a tick.

use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use script::ctx::test_support::NullDriver;
use script::native::snapshot_source::{NativeFactsInput, ReachViewInput, SnapshotInput};
use script::native::WalkCancelReason;
use script::surface::{LentOutcome, SurfaceStart};
use script::{CompiledTick, RunState, ScriptCtx, SlotScript, StartOutcome, StartPoll};
use script_luau::{LuauStartCard, LuauSurfaceRun};

use super::{post_script_stop, post_script_stop_if, stop_script_slot, StopWorld};
use crate::script_runtime::{script_slot_or_insert, NavBot, ScriptSlot, ScriptWall};

/// A tick that only a Stop request or its deadline can end.
const SPINNING: &str = r#"
    return {
        tick = function()
            api.log("tick")
            while true do
                local sum = 0
                for step = 1, 64 do sum = sum + step end
            end
        end,
        onStop = function() api.log("hook") end,
    }
"#;

fn snapshot(tick: u64) -> SnapshotInput<'static> {
    SnapshotInput {
        tick,
        here: None,
        ingame: true,
        inv: &[],
        inv_size: 28,
        stats: &[],
        booths: &[],
        nearest_booth: None,
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: false,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: false,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: false,
        ours: false,
        npcs: &[],
        locs: &[],
        players: &[],
        ground: &[],
        equipment: &[],
        chat_open: false,
        chat_continue: false,
        chat_text: None,
        chat_options: &[],
        side_tab: -1,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: None,
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: &[],
        bank_note_on: -1,
        bank_note_off: -1,
        scene_state: 0,
        weight: 0,
        combat_level: 0,
        camera_yaw: 0,
        camera_pitch: 0,
        teleports_enabled: false,
        self_slot: 0,
        trade_offer_open: false,
        trade_confirm_open: false,
        trade_partner: None,
        trade_mine: &[],
        trade_theirs: &[],
        trade_side: &[],
        trade_accept_id: -1,
        trade_decline_id: -1,
        shop_open: false,
        shop_stock: &[],
        reach: ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: WalkCancelReason::default(),
    }
}

/// One wall slot with a running Luau script whose deadline is an hour away.
fn running_slot(wall: &ScriptWall, name: &str, source: &str) -> ScriptSlot {
    running_slot_with_game_data(wall, name, source, None)
}

fn running_slot_with_game_data(
    wall: &ScriptWall,
    name: &str,
    source: &str,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
) -> ScriptSlot {
    let cell = script_slot_or_insert(wall, name);
    {
        let mut slot = cell.lock().expect("slot lock");
        slot.start_surface(SurfaceStart {
            card: Arc::new(LuauStartCard::new(name, source)),
            settings_bag: None,
            game_data,
            named_banks: Arc::default(),
            wilderness_rules: script::surface::no_wilderness(),
            loadouts: Arc::default(),
        })
        .expect("Luau Start");
        assert_eq!(slot.poll_start(), StartPoll::Settled(StartOutcome::Ready));
        slot.on_is_up(true);
        slot.with_surface_run_for_test(|run| {
            run.as_any_mut()
                .downcast_mut::<LuauSurfaceRun>()
                .expect("a Luau run")
                .set_dispatch_budget_for_test(Duration::from_secs(3600));
        })
        .expect("the slot holds its run");
    }
    cell
}

fn slot_tick(slot: &mut SlotScript, tick: u64) -> LentOutcome {
    let input = snapshot(tick);
    let mut driver = NullDriver::default();
    let mut ctx = ScriptCtx {
        driver: &mut driver,
        tick,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: CompiledTick::default(),
    };
    slot.on_game_tick_lent(&mut ctx, false, &input, NativeFactsInput::default())
}

/// The order of "Stop all": the request of every named slot, then each Stop
/// in turn. Every slot thread is inside a tick that never returns, so a Stop
/// that waited for the tick of its own slot would wait for an hour.
#[test]
fn stop_requests_reach_every_run_while_its_slot_thread_holds_the_slot() {
    let wall = ScriptWall::default();
    let navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>> = Arc::default();
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let names = ["alice", "bob", "carol", "dave"];
    let cells: Vec<ScriptSlot> = names
        .iter()
        .map(|name| running_slot(&wall, name, SPINNING))
        .collect();

    let outcomes = std::thread::scope(|scope| {
        let (entered_tx, entered_rx) = mpsc::channel();
        let mut workers = Vec::with_capacity(cells.len());
        for cell in &cells {
            let entered = entered_tx.clone();
            workers.push(scope.spawn(move || {
                let mut slot = cell.lock().expect("slot lock");
                entered.send(()).expect("the control thread waits");
                slot_tick(&mut slot, 1)
            }));
        }
        for _ in &names {
            entered_rx.recv().expect("each slot thread holds its slot");
        }
        for name in &names {
            assert!(
                post_script_stop(&wall, name),
                "{name}: the live run gets the request with no slot lock"
            );
        }
        let teams = script::team::TeamHub::default();
        for name in &names {
            assert!(
                matches!(
                    stop_script_slot(
                        StopWorld {
                            scripts: &wall,
                            teams: &teams,
                            navs: &navs,
                            statuses: &statuses,
                        },
                        name,
                        |_| true,
                        || {}
                    ),
                    Ok(true)
                ),
                "{name}: the Stop takes the slot after the tick ended"
            );
        }
        workers
            .into_iter()
            .map(|worker| worker.join().expect("slot thread"))
            .collect::<Vec<_>>()
    });

    for ((name, cell), outcome) in names.iter().zip(&cells).zip(outcomes) {
        let mut slot = cell.lock().expect("slot lock");
        assert!(
            matches!(outcome, LentOutcome::Accepted | LentOutcome::Refused),
            "{name}: the tick ends at the request, not at a verdict: {outcome:?}"
        );
        assert_eq!(slot.last_error(), None, "{name}");
        let logs = slot.take_pending_logs();
        assert_eq!(
            logs.iter().filter(|line| line.as_str() == "hook").count(),
            1,
            "{name}: onStop runs once: {logs:?}"
        );
        assert_eq!(slot.state(), RunState::Idle, "{name}");
        assert!(
            !post_script_stop(&wall, name),
            "{name}: a stopped slot has no run to ask"
        );
    }
}

/// A conditional Stop posts only to the run that its prompt named. A request
/// for another source or another generation must not end this run's tick:
/// the Stop under the slot lock would refuse, and nothing would stop the run.
#[test]
fn a_conditional_stop_request_reaches_only_the_run_of_its_prompt() {
    let wall = ScriptWall::default();
    let cell = running_slot(
        &wall,
        "alice",
        r#"return { tick = function() api.log("tick") end }"#,
    );
    let generation = {
        let mut slot = cell.lock().expect("slot lock");
        slot.attach_source_identity("file:mine.luau");
        slot.runtime_generation()
    };

    assert!(!post_script_stop_if(
        &wall,
        "alice",
        "file:other.luau",
        generation
    ));
    assert!(!post_script_stop_if(
        &wall,
        "alice",
        "file:mine.luau",
        generation + 1
    ));
    assert!(!post_script_stop_if(
        &wall,
        "bob",
        "file:mine.luau",
        generation
    ));
    {
        let mut slot = cell.lock().expect("slot lock");
        assert_eq!(slot_tick(&mut slot, 1), LentOutcome::Accepted);
        assert_eq!(slot.drain_logs(), ["tick"], "the run still takes its tick");
    }

    assert!(post_script_stop_if(
        &wall,
        "alice",
        "file:mine.luau",
        generation
    ));
    let mut slot = cell.lock().expect("slot lock");
    assert_eq!(slot_tick(&mut slot, 2), LentOutcome::Refused);
    assert!(
        slot.drain_logs().is_empty(),
        "the asked run runs no more ticks"
    );
}

#[cfg(feature = "neural-combat")]
#[path = "script_neural_tests.rs"]
mod neural_combat;
