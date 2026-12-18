use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use api::snapshot::WorldTile;
use script::native::{Interrupt, NativeTick, Script, ScriptFailure, ScriptFlow, WalkCancelReason};
use script::surface::test_support::StubSurfaceFactory;
use script::surface::{SurfaceCard, SurfaceFamily, SurfaceKind, SurfaceReady, SurfaceStart};
use script::{RunState, StartOutcome, StartPoll};

use crate::{script_slot_or_insert, ScriptWall};

use super::super::NavBot;
use super::{pause_script, take_manual_walk_ownership, ManualTakeover, OptionalNeuralHub};

#[derive(Debug)]
struct StubCard(SurfaceKind);

impl SurfaceCard for StubCard {
    fn kind(&self) -> SurfaceKind {
        self.0
    }

    fn family(&self) -> Option<SurfaceFamily> {
        None
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn viewport_click() -> crate::SlotFrameInput {
    crate::SlotFrameInput {
        manual_move_intent: Some(crate::ManualMoveIntent::Viewport),
        ..Default::default()
    }
}

fn synthetic_game_data() -> Arc<api::game_data::SelectedGameData> {
    let easter_egg = serde_json::json!({
        "alias": "easter_egg",
        "id": 1961,
        "name": "Easter egg",
        "cost": 1,
        "stackable": false,
        "members": false,
        "certificate_link": -1,
        "certificate_template": -1,
        "wear_position": -1,
        "wear_position_2": -1,
        "wear_position_3": -1,
        "worn_model": false,
        "tradeable": false,
        "stack_variant": false,
    });
    Arc::new(
        serde_json::from_value(serde_json::json!({
            "schema_version": 5,
            "revision": 289,
            "items": [easter_egg],
            "consumption": [],
            "pickpocket": [],
            "npc_names": {
                "combat_facts_version": api::game_data::NPC_COMBAT_FACTS_VERSION,
                "rows": [],
            },
        }))
        .expect("synthetic SelectedGameData"),
    )
}

fn running_surface_slot(
    wall: &ScriptWall,
    name: &str,
    kind: SurfaceKind,
) -> Arc<StubSurfaceFactory> {
    let factory = Arc::new(StubSurfaceFactory::for_kind(kind));
    let cell = script_slot_or_insert(wall, name);
    let mut slot = cell.lock().expect("slot lock");
    let surface_factory: Arc<dyn script::surface::SurfaceFactory> = factory.clone();
    slot.bind_surface_factory(surface_factory);
    slot.start_surface(SurfaceStart {
        card: Arc::new(StubCard(kind)),
        settings_bag: None,
        game_data: None,
        named_banks: Arc::new(api::named_banks::NamedBankFacts::default()),
        loadouts: Arc::from([]),
        wilderness_rules: script::surface::no_wilderness(),
    })
    .expect("start stub surface");
    factory
        .last_run()
        .expect("spawned stub surface run")
        .set_readiness(SurfaceReady::Ready);
    assert_eq!(slot.poll_start(), StartPoll::Settled(StartOutcome::Ready));
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.want_run);
    factory
}

struct IdleBuiltinScript {
    paused: Arc<AtomicBool>,
}

impl Script for IdleBuiltinScript {
    fn tick(&mut self, _cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        Ok(ScriptFlow::Continue)
    }

    fn interrupt(&mut self, event: Interrupt) {
        if event == Interrupt::Pause {
            self.paused.store(true, Ordering::Release);
        }
    }
}

fn running_builtin_between_actions(wall: &ScriptWall, name: &str) -> Arc<AtomicBool> {
    let paused = Arc::new(AtomicBool::new(false));
    let cell = script_slot_or_insert(wall, name);
    let mut slot = cell.lock().expect("slot lock");
    slot.start_test_script(
        Box::new(IdleBuiltinScript {
            paused: Arc::clone(&paused),
        }),
        Some(synthetic_game_data()),
    )
    .expect("install compiled native run");
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.want_run);
    assert!(
        slot.native_run().is_some(),
        "compiled native run is installed with zero active native actions"
    );
    paused
}

fn armed_navs(name: &str, request_id: u64) -> Arc<crate::SharedMutex<HashMap<String, NavBot>>> {
    let navs = Arc::new(crate::SharedMutex::new(HashMap::new()));
    {
        let mut all = navs.lock().expect("navs lock");
        let mut bot = NavBot::default();
        let dest = WorldTile::new(3222, 3218, 0);
        bot.route_generation = 7;
        bot.walk_request_id = request_id;
        bot.route_request_id = request_id;
        bot.requested_route = Some((
            dest,
            2,
            true,
            false,
            false,
            nav_planner::zones::ZoneExempt::NONE,
        ));
        bot.route = Some(Arc::new(nav_planner::router::Route {
            legs: vec![nav_planner::router::Leg::Walk {
                tiles: vec![WorldTile::new(3220, 3218, 0), dest],
            }],
            dest,
            ticks: 1.0,
        }));
        all.insert(name.to_owned(), bot);
    }
    navs
}

fn no_neural<'a>() -> OptionalNeuralHub<'a> {
    None
}

#[test]
fn pause_owner_on_pauses_js_and_luau_surface_scripts_without_active_walk() {
    for (name, kind) in [("alice", SurfaceKind::Js), ("bob", SurfaceKind::Luau)] {
        let wall = ScriptWall::default();
        let navs = Arc::new(crate::SharedMutex::new(HashMap::new()));
        let _factory = running_surface_slot(&wall, name, kind);

        let paused = take_manual_walk_ownership(
            &wall,
            &navs,
            no_neural(),
            name,
            viewport_click(),
            ManualTakeover {
                client_active: true,
                tick: 12,
                pause_owner: true,
            },
        );
        assert!(paused, "{kind:?} running slot must pause on manual move");
        let slot = script_slot_or_insert(&wall, name);
        let slot = slot.lock().expect("slot lock");
        assert_eq!(slot.state(), RunState::Paused);
        assert!(!slot.want_run);
    }
}

#[test]
fn pause_owner_on_pauses_builtin_compiled_script_between_actions() {
    let wall = ScriptWall::default();
    let navs = Arc::new(crate::SharedMutex::new(HashMap::new()));
    let builtin_paused = running_builtin_between_actions(&wall, "alice");

    let paused = take_manual_walk_ownership(
        &wall,
        &navs,
        no_neural(),
        "alice",
        viewport_click(),
        ManualTakeover {
            client_active: true,
            tick: 25,
            pause_owner: true,
        },
    );
    assert!(
        paused,
        "built-in native script between actions must pause on manual move (#14)"
    );
    assert!(
        builtin_paused.load(Ordering::Acquire),
        "compiled native script received Interrupt::Pause"
    );
    let cell = script_slot_or_insert(&wall, "alice");
    let slot = cell.lock().expect("slot lock");
    assert_eq!(slot.state(), RunState::Paused);
    assert!(!slot.want_run);
    assert!(slot.native_run().is_some());
}

#[test]
fn pause_owner_on_cancels_active_walk_without_carrying_it_and_preserves_already_paused_carry() {
    let wall = ScriptWall::default();
    let _factory = running_surface_slot(&wall, "alice", SurfaceKind::Js);
    let navs = armed_navs("alice", 42);

    let paused = take_manual_walk_ownership(
        &wall,
        &navs,
        no_neural(),
        "alice",
        viewport_click(),
        ManualTakeover {
            client_active: true,
            tick: 30,
            pause_owner: true,
        },
    );
    assert!(paused);
    {
        let cell = script_slot_or_insert(&wall, "alice");
        let slot = cell.lock().expect("slot lock");
        assert_eq!(slot.state(), RunState::Paused);
        assert!(!slot.want_run);
    }
    {
        let all = navs.lock().expect("navs lock");
        let bot = all.get("alice").expect("nav bot");
        assert!(!bot.has_route(), "active route cancelled");
        assert!(bot.requested_route.is_none(), "requested route cleared");
        assert!(
            bot.carried_walk.is_none(),
            "click-cancelled walk must not be carried to Resume"
        );
        assert_eq!(bot.walk_outcome_request_id, 42);
        assert!(bot.outcome.failed);
        assert_eq!(bot.outcome.cancel_reason, WalkCancelReason::UserInput);
        assert_eq!(bot.outcome.user_move_intent_seq, 1);
    }

    let wall_carry = ScriptWall::default();
    let _factory_carry = running_surface_slot(&wall_carry, "bob", SurfaceKind::Js);
    let navs_carry = armed_navs("bob", 99);
    {
        let cell = script_slot_or_insert(&wall_carry, "bob");
        let mut slot = cell.lock().expect("slot lock");
        pause_script(&mut slot, &navs_carry, "bob");
        assert_eq!(slot.state(), RunState::Paused);
    }
    assert!(
        navs_carry
            .lock()
            .expect("navs lock")
            .get("bob")
            .expect("bob nav")
            .carried_walk
            .is_some(),
        "UI Pause carries the armed walk"
    );
    let took_over_while_paused = take_manual_walk_ownership(
        &wall_carry,
        &navs_carry,
        no_neural(),
        "bob",
        viewport_click(),
        ManualTakeover {
            client_active: true,
            tick: 31,
            pause_owner: true,
        },
    );
    assert!(!took_over_while_paused);
    let all = navs_carry.lock().expect("navs lock");
    let bob = all.get("bob").expect("bob nav");
    assert!(
        bob.carried_walk.is_some(),
        "manual movement while already Paused must preserve carried_walk"
    );
    assert_eq!(
        bob.outcome.user_move_intent_seq, 0,
        "manual movement while already Paused must not bump script intent seq"
    );
}

#[test]
fn pause_owner_off_leaves_running_scripts_and_walks_untouched() {
    let wall = ScriptWall::default();
    let _js = running_surface_slot(&wall, "alice", SurfaceKind::Js);
    let builtin_paused = running_builtin_between_actions(&wall, "bob");
    let navs = armed_navs("alice", 17);

    for name in ["alice", "bob"] {
        let took_over = take_manual_walk_ownership(
            &wall,
            &navs,
            no_neural(),
            name,
            viewport_click(),
            ManualTakeover {
                client_active: true,
                tick: 50,
                pause_owner: false,
            },
        );
        assert!(
            !took_over,
            "pause_owner=false must never take over {name}'s running script"
        );
        let cell = script_slot_or_insert(&wall, name);
        let slot = cell.lock().expect("slot lock");
        assert_eq!(slot.state(), RunState::Running);
        assert!(slot.want_run);
    }
    assert!(!builtin_paused.load(Ordering::Acquire));

    let all = navs.lock().expect("navs lock");
    let alice = all.get("alice").expect("alice nav");
    assert!(
        alice.has_route(),
        "active script route stays untouched when pause_owner=false"
    );
    assert_eq!(alice.walk_request_id, 17);
    assert_eq!(
        alice.outcome.user_move_intent_seq, 0,
        "intent seq stays 0 so running JS/Luau walks do not self-cancel when pause_owner=false"
    );
    assert_eq!(alice.outcome.cancel_reason, WalkCancelReason::None);
}

#[test]
fn inactive_client_or_non_movement_frame_never_pauses_running_slot() {
    let wall = ScriptWall::default();
    let _js = running_surface_slot(&wall, "alice", SurfaceKind::Js);
    let navs = armed_navs("alice", 77);

    assert!(!take_manual_walk_ownership(
        &wall,
        &navs,
        no_neural(),
        "alice",
        crate::SlotFrameInput::default(),
        ManualTakeover {
            client_active: true,
            tick: 10,
            pause_owner: true,
        },
    ));
    assert!(!take_manual_walk_ownership(
        &wall,
        &navs,
        no_neural(),
        "alice",
        viewport_click(),
        ManualTakeover {
            client_active: false,
            tick: 10,
            pause_owner: true,
        },
    ));

    let cell = script_slot_or_insert(&wall, "alice");
    assert_eq!(cell.lock().expect("slot lock").state(), RunState::Running);
    assert!(navs
        .lock()
        .expect("navs lock")
        .get("alice")
        .expect("alice nav")
        .has_route());
}

#[cfg(feature = "neural-combat")]
#[test]
fn pause_owner_on_stops_neural_combat_session_and_off_leaves_it_running() {
    use crate::neural_combat::tests::write_temp_rlg2;
    use crate::neural_combat::NeuralCombatHub;
    use script::neural_combat::{NeuralCombatConfig, NeuralCombatStopReason};

    let policy = write_temp_rlg2("walk-ownership-neural", 16);
    let config = NeuralCombatConfig::new(policy.to_string_lossy().into_owned());
    let hub = NeuralCombatHub::default();
    let wall = ScriptWall::default();
    let navs = Arc::new(crate::SharedMutex::new(HashMap::new()));
    let _luau = running_surface_slot(&wall, "alice", SurfaceKind::Luau);

    hub.start_slot("alice", config.clone(), None)
        .expect("start neural combat on alice");
    hub.start_slot("standalone", config, None)
        .expect("start standalone neural combat");
    assert!(hub.is_running("alice"));
    assert!(hub.is_running("standalone"));

    assert!(!take_manual_walk_ownership(
        &wall,
        &navs,
        Some(&hub),
        "alice",
        viewport_click(),
        ManualTakeover {
            client_active: true,
            tick: 60,
            pause_owner: false,
        },
    ));
    assert!(hub.is_running("alice"));

    assert!(take_manual_walk_ownership(
        &wall,
        &navs,
        Some(&hub),
        "alice",
        viewport_click(),
        ManualTakeover {
            client_active: true,
            tick: 61,
            pause_owner: true,
        },
    ));
    assert!(!hub.is_running("alice"));
    assert_eq!(
        hub.slot_status("alice").and_then(|s| s.stop_reason),
        Some(NeuralCombatStopReason::ExplicitStop)
    );
    assert_eq!(
        script_slot_or_insert(&wall, "alice")
            .lock()
            .expect("slot lock")
            .state(),
        RunState::Paused
    );

    assert!(take_manual_walk_ownership(
        &wall,
        &navs,
        Some(&hub),
        "standalone",
        viewport_click(),
        ManualTakeover {
            client_active: true,
            tick: 62,
            pause_owner: true,
        },
    ));
    assert!(!hub.is_running("standalone"));

    if let Some(dir) = policy.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}
