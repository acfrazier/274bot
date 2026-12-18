//! `api.combat.neural` end to end against the real `NeuralCombatHub`: a Luau
//! script awaits a session that the hub starts and steps on a real `GruPolicy`
//! file, resumes with the session's outcome, and loses the session the moment
//! its own run is Stopped or Paused.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use api::game_data::SelectedGameData;
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::Client;
use script::neural_combat::NeuralSeatState;
use script::team::TeamHub;
use script::SlotScript;

use super::{running_slot, running_slot_with_game_data, slot_tick};
use crate::combat_engine::{CombatEngineMode, CombatEnginePreference, CombatEngineRegistry};
use crate::friendly::FriendlyRegistry;
use crate::neural_combat::tests::{
    make_npc, offline_client, r289_game_data, seed_wildy_combat_snapshot, write_temp_rlg2,
};
use crate::neural_combat::{NeuralCombatHub, NeuralSlotTickEnv};
use crate::script_neural::{GuardianNeural, ScriptNeural};
use crate::script_runtime::{ScriptSlot, ScriptWall};

const ACCOUNT: &str = "alice";
/// Gives each rig its own policy directory: the tests run in parallel in one process.
static NEXT_POLICY: AtomicUsize = AtomicUsize::new(0);

/// The script awaits one session and logs how it ended.
fn neural_script(policy: &str, request_extra: &str) -> String {
    format!(
        r#"
        local finished = false
        return {{
            tick = function(api)
                if finished then return end
                local result = api.combat.neural({{ policy = {policy:?}, {request_extra} }})
                finished = true
                api.log("neural", result.outcome, result.ticks, result.error)
            end,
        }}
        "#
    )
}

/// A slot with the script, the hub that serves it, and an offline client that
/// fights a live Kalphite Queen on the hub's behalf.
struct Rig {
    wall: ScriptWall,
    cell: ScriptSlot,
    hub: NeuralCombatHub,
    registry: FriendlyRegistry,
    teams: TeamHub,
    combat_engine: CombatEngineRegistry,
    data: Option<Arc<SelectedGameData>>,
    client: Client,
    fight: GameSnapshot,
    policy_dir: Option<PathBuf>,
    tick: u64,
}

impl Rig {
    fn new(source_for: impl FnOnce(&str) -> String) -> Option<Self> {
        Some(Self::with_data(Some(r289_game_data()?), source_for))
    }

    /// A rig with no selected game data: it can start a request and settle a
    /// start failure, but its hub never steps a session.
    fn without_game_data(source_for: impl FnOnce(&str) -> String) -> Self {
        Self::with_data(None, source_for)
    }

    fn with_data(
        data: Option<Arc<SelectedGameData>>,
        source_for: impl FnOnce(&str) -> String,
    ) -> Self {
        let label = format!(
            "script-neural-{}",
            NEXT_POLICY.fetch_add(1, Ordering::Relaxed)
        );
        let policy = write_temp_rlg2(&label, 16);
        let policy_path = policy.to_string_lossy().into_owned();
        let wall = ScriptWall::default();
        let cell = running_slot(&wall, ACCOUNT, &source_for(&policy_path));
        let ego = WorldTile::new(3133, 3560, 0);
        let queen = make_npc(10, 1158, WorldTile::new(3135, 3560, 0), 120, 255);
        Self {
            wall,
            cell,
            hub: NeuralCombatHub::default(),
            registry: FriendlyRegistry::default(),
            teams: TeamHub::default(),
            combat_engine: CombatEngineRegistry::default(),
            data,
            client: offline_client(5),
            fight: seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![queen]),
            policy_dir: policy.parent().map(PathBuf::from),
            tick: 0,
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, SlotScript> {
        self.cell.lock().expect("slot lock")
    }

    fn bridge(&self, has_game_data: bool) -> ScriptNeural<'_> {
        ScriptNeural {
            hub: &self.hub,
            scripts: &self.wall,
            account: ACCOUNT,
            combat_engine: &self.combat_engine,
            world: None,
            snapshot: Some(&self.fight),
            has_game_data,
        }
    }

    /// One host frame of the slot: its script tick, then the host's drain of
    /// what the script queued (where a seat start reaches the slot's seat).
    fn tick_script(&mut self) {
        self.tick += 1;
        let mut slot = self.slot();
        slot_tick(&mut slot, self.tick);
        slot.drain_host_interacts(None);
    }

    /// Tick the script until its request waits for the host.
    fn until_pending(&mut self) -> u64 {
        for _ in 0..6 {
            self.tick_script();
            let seat = self.slot().neural_seat();
            if let NeuralSeatState::Pending(token) = seat {
                return token;
            }
        }
        panic!("the script never queued a neural request");
    }

    /// One game tick of the hub's session on the fight snapshot.
    fn step_hub(&mut self) -> bool {
        self.hub.step_slot_tick(NeuralSlotTickEnv {
            account: ACCOUNT,
            client: &mut self.client,
            snapshot: &self.fight,
            game_data: self.data.as_ref(),
            registry: &self.registry,
            preferences: None,
            teams: &self.teams,
        })
    }

    fn committed_packets(&mut self) -> Option<u64> {
        self.client.as_raw_mut().out.finish_packet();
        self.client.as_raw().out.committed_packet_count()
    }

    /// Script log lines after the resumed script's very next tick: a settled
    /// request needs no extra tick to reach it.
    fn logs_after_resume(&mut self) -> Vec<String> {
        self.tick_script();
        self.slot().drain_logs()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(dir) = &self.policy_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[test]
fn a_script_awaits_a_real_hub_session_and_resumes_with_its_outcome() {
    let Some(mut rig) =
        Rig::new(|policy| neural_script(policy, "maxTicks = 2, stopOnNpcDead = 1160"))
    else {
        return;
    };
    let token = rig.until_pending();
    assert_eq!(
        rig.hub.script_token(ACCOUNT),
        None,
        "no session before the host takes the request"
    );

    rig.bridge(true).begin();
    assert_eq!(rig.hub.script_token(ACCOUNT), Some(token));
    assert!(rig.hub.is_running(ACCOUNT));
    assert_eq!(rig.slot().neural_seat(), NeuralSeatState::Running(token));
    assert!(
        rig.slot()
            .drain_logs()
            .iter()
            .all(|line| !line.contains("neural\t")),
        "the script stays yielded while the session runs"
    );

    assert!(rig.step_hub(), "tick 1 of the policy acts");
    assert!(rig.step_hub(), "tick 2 of the policy acts");
    assert!(
        !rig.bridge(true).settle(),
        "a running session reports nothing"
    );
    assert!(!rig.step_hub(), "the third tick ends the two-tick budget");
    assert!(
        rig.bridge(true).settle(),
        "the end reaches the script's seat"
    );
    assert_eq!(rig.slot().neural_seat(), NeuralSeatState::Idle);

    let logs = rig.logs_after_resume();
    assert!(
        logs.iter().any(|line| line == "neural\tmax_ticks\t2\tnil"),
        "the script resumes with its outcome: {logs:?}"
    );
    assert_eq!(
        rig.hub.script_token(ACCOUNT),
        None,
        "a session reports once"
    );
}

#[test]
fn a_target_npc_death_ends_the_session_with_target_npc_dead() {
    let Some(mut rig) =
        Rig::new(|policy| neural_script(policy, "stopOnNpcDead = 1158, maxTicks = 50"))
    else {
        return;
    };
    rig.until_pending();
    rig.bridge(true).begin();
    assert!(rig.step_hub());
    let ego = WorldTile::new(3133, 3560, 0);
    let dead_queen = make_npc(10, 1158, WorldTile::new(3135, 3560, 0), 0, 255);
    rig.fight = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![dead_queen]);
    assert!(!rig.step_hub());
    assert!(rig.bridge(true).settle());

    let logs = rig.logs_after_resume();
    assert!(
        logs.iter()
            .any(|line| line == "neural\ttarget_npc_dead\t1\tnil"),
        "{logs:?}"
    );
}

#[test]
fn stopping_the_script_stops_its_session_before_the_driver_acts_again() {
    let Some(mut rig) = Rig::new(|policy| neural_script(policy, "maxTicks = 100")) else {
        return;
    };
    rig.until_pending();
    rig.bridge(true).begin();
    assert!(rig.step_hub());
    let before = rig.committed_packets();

    rig.slot().stop();
    rig.bridge(true).begin();
    assert!(
        !rig.hub.is_running(ACCOUNT),
        "the session ends with its script"
    );
    assert!(!rig.step_hub(), "a stopped session does not step");
    assert_eq!(
        rig.committed_packets(),
        before,
        "the driver sent nothing after the Stop"
    );
}

#[test]
fn pausing_the_script_stops_its_session_and_the_script_resumes_stopped() {
    let Some(mut rig) = Rig::new(|policy| neural_script(policy, "maxTicks = 100")) else {
        return;
    };
    rig.until_pending();
    rig.bridge(true).begin();
    assert!(rig.step_hub());

    rig.slot().pause();
    assert_eq!(
        rig.slot().neural_seat(),
        NeuralSeatState::Idle,
        "the seat ends at the Pause"
    );
    rig.bridge(true).begin();
    assert!(!rig.hub.is_running(ACCOUNT));
    assert!(!rig.step_hub());
    assert!(
        !rig.bridge(true).settle() || rig.slot().neural_seat() == NeuralSeatState::Idle,
        "a Pause leaves no live seat to report to"
    );

    rig.slot().resume();
    let logs = rig.logs_after_resume();
    assert!(
        logs.iter()
            .any(|line| line == "neural\tstopped\t0\tinterrupted: pause"),
        "the resumed script learns why the wait ended: {logs:?}"
    );
}

#[test]
fn an_unreadable_policy_or_missing_game_data_fails_the_request_with_its_reason() {
    let mut rig =
        Rig::without_game_data(|_| neural_script("/nonexistent/policy.rlg", "maxTicks = 5"));
    rig.until_pending();
    assert!(
        rig.bridge(true).begin(),
        "a start failure settles the seat, so the host wakes the slot"
    );
    assert!(!rig.hub.is_running(ACCOUNT));
    let logs = rig.logs_after_resume();
    assert!(
        logs.iter()
            .any(|line| line.starts_with("neural\tfailed\t0\t") && line.contains("policy")),
        "{logs:?}"
    );

    let mut rig = Rig::without_game_data(|policy| neural_script(policy, "maxTicks = 5"));
    rig.until_pending();
    assert!(rig.bridge(false).begin());
    let logs = rig.logs_after_resume();
    assert!(
        logs.iter()
            .any(|line| line.starts_with("neural\tfailed\t0\t") && line.contains("game data")),
        "{logs:?}"
    );
}

#[test]
fn neural_policy_preference_delegates_guardian_fight_and_falls_back_on_ripcord_or_bad_policy() {
    use api::random::{
        FightActor, FightEscape, FightEvent, FightOffer, FightOutcome, FightPhase, FightReason,
        FightToken,
    };

    let Some(data) = r289_game_data() else {
        return;
    };
    let label = format!(
        "guardian-neural-{}",
        NEXT_POLICY.fetch_add(1, Ordering::Relaxed)
    );
    let policy = write_temp_rlg2(&label, 16);
    let policy_path = policy.to_string_lossy().into_owned();
    let wall = ScriptWall::default();
    let cell = running_slot_with_game_data(
        &wall,
        ACCOUNT,
        "return { tick = function(api) api.wait() end }",
        Some(Arc::clone(&data)),
    );
    let hub = NeuralCombatHub::default();
    let registry = FriendlyRegistry::default();
    let teams = TeamHub::default();
    let combat_engine = CombatEngineRegistry::default();
    let mut client = offline_client(7);
    let ego = WorldTile::new(3133, 3560, 0);
    let attacker_type = 391usize;
    let offer = FightOffer {
        token: FightToken {
            session: 1,
            serial: 1,
        },
        event: FightEvent::RiverTroll,
        actor: FightActor {
            index: 10,
            npc_type: attacker_type as u16,
        },
        escape: FightEscape {
            anchor: (ego.x, ego.z),
            radius: 16,
        },
        budget_ticks: 40,
    };

    let alive_attacker = make_npc(10, attacker_type, WorldTile::new(3135, 3560, 0), 80, 120);
    let healthy_snap =
        seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![alive_attacker.clone()]);
    let guardian_bridge = || GuardianNeural {
        hub: &hub,
        scripts: &wall,
        combat_engine: &combat_engine,
        account: ACCOUNT,
        world: None,
        snapshot: Some(&healthy_snap),
        has_game_data: true,
    };

    cell.lock()
        .expect("slot")
        .guardian_offer(offer, &data)
        .expect("guardian offer");
    guardian_bridge().prepare();
    assert_eq!(hub.guardian_token(ACCOUNT), None);
    assert_eq!(cell.lock().expect("slot").guardian_neural_token(), None);

    combat_engine.set(CombatEnginePreference {
        mode: CombatEngineMode::NeuralPolicy,
        neural_policy_path: "/nonexistent/guardian.rlg".to_owned(),
    });
    guardian_bridge().prepare();
    assert_eq!(hub.guardian_token(ACCOUNT), None);
    assert_eq!(cell.lock().expect("slot").guardian_neural_token(), None);
    assert_eq!(
        cell.lock().expect("slot").guardian_neural_offer(),
        None,
        "bad policy declines the offer once so it does not retry or re-log"
    );

    let offer2 = FightOffer {
        token: FightToken {
            session: 1,
            serial: 2,
        },
        ..offer
    };
    combat_engine.set(CombatEnginePreference {
        mode: CombatEngineMode::NeuralPolicy,
        neural_policy_path: policy_path,
    });
    cell.lock()
        .expect("slot")
        .guardian_offer(offer2, &data)
        .expect("guardian offer 2");
    guardian_bridge().prepare();
    assert_eq!(hub.guardian_token(ACCOUNT), Some(offer2.token));
    assert_eq!(
        cell.lock().expect("slot").guardian_neural_token(),
        Some(offer2.token)
    );
    assert_eq!(
        cell.lock()
            .expect("slot")
            .guardian_read(offer2.token)
            .expect("read")
            .phase,
        FightPhase::Fighting
    );

    assert!(hub.step_guardian_slot_tick(NeuralSlotTickEnv {
        account: ACCOUNT,
        client: &mut client,
        snapshot: &healthy_snap,
        game_data: Some(&data),
        registry: &registry,
        preferences: None,
        teams: &teams,
    }));

    let mut low_hp_snap = seed_wildy_combat_snapshot(ego, 20, Vec::new(), vec![alive_attacker]);
    low_hp_snap.seed_inventory(Vec::new(), 28);
    assert!(!hub.step_guardian_slot_tick(NeuralSlotTickEnv {
        account: ACCOUNT,
        client: &mut client,
        snapshot: &low_hp_snap,
        game_data: Some(&data),
        registry: &registry,
        preferences: None,
        teams: &teams,
    }));
    assert!(guardian_bridge().settle(42));
    let read = cell
        .lock()
        .expect("slot")
        .guardian_read(offer2.token)
        .expect("read after ripcord");
    assert_eq!(
        read.outcome,
        FightOutcome::FleeRequired(FightReason::EscapeReserve)
    );
    assert_eq!(hub.guardian_token(ACCOUNT), None);

    let _ = std::fs::remove_dir_all(policy.parent().expect("temp dir"));
}

#[test]
fn neural_policy_preference_delegates_native_combat_seat_handles_fallback_and_stops_on_pause() {
    let Some(data) = r289_game_data() else {
        return;
    };
    let label = format!(
        "native-combat-neural-{}",
        NEXT_POLICY.fetch_add(1, Ordering::Relaxed)
    );
    let policy = write_temp_rlg2(&label, 16);
    let policy_path = policy.to_string_lossy().into_owned();
    let fight_script = r#"
        return {
            tick = function(api)
                local res = api.combat.fight({ target = { npcId = 1158 }, budgetTicks = 20 })
                local reportEnd = if res.value and res.value.report then res.value.report["end"] else nil
                local reason = if res.value and res.value.report then res.value.report.reason else nil
                local valueEnd = if res.value then res.value["end"] else nil
                api.log("fight", res.kind, valueEnd, reportEnd, reason)
            end,
        }
    "#;

    {
        let wall = ScriptWall::default();
        let cell =
            running_slot_with_game_data(&wall, ACCOUNT, fight_script, Some(Arc::clone(&data)));
        let hub = NeuralCombatHub::default();
        let combat_engine = CombatEngineRegistry::default();
        combat_engine.set(CombatEnginePreference {
            mode: CombatEngineMode::NeuralPolicy,
            neural_policy_path: "/nonexistent/native.rlg".to_owned(),
        });
        let bridge = ScriptNeural {
            hub: &hub,
            scripts: &wall,
            combat_engine: &combat_engine,
            account: ACCOUNT,
            world: None,
            snapshot: None,
            has_game_data: true,
        };
        for t in 1..=4 {
            let mut slot = cell.lock().expect("slot");
            slot_tick(&mut slot, t);
            slot.drain_host_interacts(None);
            if slot.native_combat_neural_offer().is_some() {
                break;
            }
        }
        assert!(cell
            .lock()
            .expect("slot")
            .native_combat_neural_offer()
            .is_some());
        assert!(!bridge.begin());
        assert!(!hub.is_running(ACCOUNT));
        assert_eq!(
            cell.lock().expect("slot").neural_seat(),
            NeuralSeatState::Idle
        );
        assert_eq!(
            cell.lock().expect("slot").native_combat_neural_offer(),
            None,
            "failed policy load declines once so legacy continues cleanly"
        );
    }

    {
        let wall = ScriptWall::default();
        let cell =
            running_slot_with_game_data(&wall, ACCOUNT, fight_script, Some(Arc::clone(&data)));
        let hub = NeuralCombatHub::default();
        let registry = FriendlyRegistry::default();
        let teams = TeamHub::default();
        let combat_engine = CombatEngineRegistry::default();
        combat_engine.set(CombatEnginePreference {
            mode: CombatEngineMode::NeuralPolicy,
            neural_policy_path: policy_path.clone(),
        });
        let bridge = ScriptNeural {
            hub: &hub,
            scripts: &wall,
            combat_engine: &combat_engine,
            account: ACCOUNT,
            world: None,
            snapshot: None,
            has_game_data: true,
        };
        let mut tick = 0u64;
        for _ in 0..6 {
            tick += 1;
            let mut slot = cell.lock().expect("slot");
            slot_tick(&mut slot, tick);
            slot.drain_host_interacts(None);
            if slot.native_combat_neural_offer().is_some() {
                break;
            }
        }
        assert!(!bridge.begin());
        assert!(hub.is_running(ACCOUNT));
        assert!(matches!(
            cell.lock().expect("slot").neural_seat(),
            NeuralSeatState::Running(_)
        ));

        let ego = WorldTile::new(3133, 3560, 0);
        let alive = make_npc(10, 1158, WorldTile::new(3135, 3560, 0), 120, 255);
        let dead = make_npc(10, 1158, WorldTile::new(3135, 3560, 0), 0, 255);
        let alive_snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![alive]);
        let dead_snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), vec![dead]);
        let mut client = offline_client(9);
        assert!(hub.step_slot_tick(NeuralSlotTickEnv {
            account: ACCOUNT,
            client: &mut client,
            snapshot: &alive_snap,
            game_data: Some(&data),
            registry: &registry,
            preferences: None,
            teams: &teams,
        }));
        assert!(!hub.step_slot_tick(NeuralSlotTickEnv {
            account: ACCOUNT,
            client: &mut client,
            snapshot: &dead_snap,
            game_data: Some(&data),
            registry: &registry,
            preferences: None,
            teams: &teams,
        }));
        assert!(bridge.settle());
        tick += 1;
        let logs = {
            let mut slot = cell.lock().expect("slot");
            slot_tick(&mut slot, tick);
            slot.drain_logs()
        };
        assert!(
            logs.iter()
                .any(|line| line == "fight\tdone\tfought\tkilled\tnil"),
            "expected delegated native combat kill report, got {logs:?}"
        );
    }

    {
        let wall = ScriptWall::default();
        let cell =
            running_slot_with_game_data(&wall, ACCOUNT, fight_script, Some(Arc::clone(&data)));
        let hub = NeuralCombatHub::default();
        let combat_engine = CombatEngineRegistry::default();
        combat_engine.set(CombatEnginePreference {
            mode: CombatEngineMode::NeuralPolicy,
            neural_policy_path: policy_path,
        });
        let bridge = ScriptNeural {
            hub: &hub,
            scripts: &wall,
            combat_engine: &combat_engine,
            account: ACCOUNT,
            world: None,
            snapshot: None,
            has_game_data: true,
        };
        for t in 1..=6 {
            let mut slot = cell.lock().expect("slot");
            slot_tick(&mut slot, t);
            slot.drain_host_interacts(None);
            if slot.native_combat_neural_offer().is_some() {
                break;
            }
        }
        bridge.begin();
        assert!(hub.is_running(ACCOUNT));
        cell.lock().expect("slot").pause();
        bridge.begin();
        assert!(
            !hub.is_running(ACCOUNT),
            "Pause must stop delegated native CombatSeat neural session immediately"
        );
    }

    let _ = std::fs::remove_dir_all(policy.parent().expect("temp dir"));
}

#[test]
fn non_single_id_or_pvp_or_restricted_native_combat_seat_is_not_delegated_to_neural() {
    let Some(data) = r289_game_data() else {
        return;
    };
    let label = format!(
        "native-narrow-{}",
        NEXT_POLICY.fetch_add(1, Ordering::Relaxed)
    );
    let policy = write_temp_rlg2(&label, 16);
    let policy_path = policy.to_string_lossy().into_owned();
    let ego = WorldTile::new(3133, 3560, 0);
    let snap = seed_wildy_combat_snapshot(ego, 99, Vec::new(), Vec::new());
    let cases = [
        ("names", r#"{ target = { npc = "Cow" } }"#),
        ("player", r#"{ target = { player = "bob" } }"#),
        ("multi-id", r#"{ target = { npcId = { 1158, 1160 } } }"#),
        ("attackers", r#"{ target = { attackers = "npcs" } }"#),
        ("unknown-id", r#"{ target = { npcId = 999999 } }"#),
        (
            "area",
            r#"{ target = { npcId = 1158 }, area = { min_x = 3100, min_z = 3500, max_x = 3150, max_z = 3580, level = 0 } }"#,
        ),
        ("radius", r#"{ target = { npcId = 1158 }, radius = 4 }"#),
        ("pvp", r#"{ target = { npcId = 1158 }, pvp = true }"#),
    ];
    for (name, request_expr) in cases {
        let source =
            format!("return {{ tick = function(api) api.combat.fight({request_expr}) end }}");
        let wall = ScriptWall::default();
        let cell = running_slot_with_game_data(&wall, ACCOUNT, &source, Some(Arc::clone(&data)));
        let hub = NeuralCombatHub::default();
        let combat_engine = CombatEngineRegistry::default();
        combat_engine.set(CombatEnginePreference {
            mode: CombatEngineMode::NeuralPolicy,
            neural_policy_path: policy_path.clone(),
        });
        let bridge = ScriptNeural {
            hub: &hub,
            scripts: &wall,
            combat_engine: &combat_engine,
            account: ACCOUNT,
            world: None,
            snapshot: Some(&snap),
            has_game_data: true,
        };
        for t in 1..=4 {
            let mut slot = cell.lock().expect("slot");
            slot_tick(&mut slot, t);
            slot.drain_host_interacts(None);
        }
        assert_eq!(
            cell.lock().expect("slot").native_combat_neural_offer(),
            None,
            "case {name} must not offer neural delegation"
        );
        assert!(!bridge.begin());
        assert!(
            !hub.is_running(ACCOUNT),
            "case {name} must stay on legacy/pvp-checked resolution"
        );
    }
    let _ = std::fs::remove_dir_all(policy.parent().expect("temp dir"));
}

fn low_hp_zero_food_snapshot(
    ego: WorldTile,
    hp: i32,
    max_hp: i32,
    npc_type: usize,
) -> GameSnapshot {
    use api::snapshot::StatView;
    let npc = make_npc(10, npc_type, WorldTile::new(3135, 3560, 0), 50, 50);
    let mut snap = seed_wildy_combat_snapshot(ego, hp, Vec::new(), vec![npc]);
    let mut stats: Vec<StatView> = snap.stats().to_vec();
    for stat in &mut stats {
        if stat.index == 3 {
            stat.effective = hp;
            stat.base = max_hp;
        }
    }
    snap.seed_stats(stats);
    snap.seed_inventory(Vec::new(), 28);
    snap
}

#[test]
fn low_hp_account_with_zero_food_does_not_trip_tick_zero_emergency_flee() {
    use api::random::{
        FightActor, FightEscape, FightEvent, FightOffer, FightOutcome, FightReason, FightToken,
    };

    let Some(data) = r289_game_data() else {
        return;
    };
    let label = format!(
        "low-hp-ripcord-{}",
        NEXT_POLICY.fetch_add(1, Ordering::Relaxed)
    );
    let policy = write_temp_rlg2(&label, 16);
    let policy_path = policy.to_string_lossy().into_owned();
    let ego = WorldTile::new(3133, 3560, 0);
    let full_15_guardian = low_hp_zero_food_snapshot(ego, 15, 15, 391);
    let low_7_guardian = low_hp_zero_food_snapshot(ego, 7, 15, 391);
    let wall = ScriptWall::default();
    let cell = running_slot_with_game_data(
        &wall,
        ACCOUNT,
        "return { tick = function(api) api.wait() end }",
        Some(Arc::clone(&data)),
    );
    let hub = NeuralCombatHub::default();
    let registry = FriendlyRegistry::default();
    let teams = TeamHub::default();
    let combat_engine = CombatEngineRegistry::default();
    combat_engine.set(CombatEnginePreference {
        mode: CombatEngineMode::NeuralPolicy,
        neural_policy_path: policy_path,
    });
    let mut client = offline_client(13);
    let offer = FightOffer {
        token: FightToken {
            session: 2,
            serial: 1,
        },
        event: FightEvent::RiverTroll,
        actor: FightActor {
            index: 10,
            npc_type: 391,
        },
        escape: FightEscape {
            anchor: (ego.x, ego.z),
            radius: 16,
        },
        budget_ticks: 2,
    };
    cell.lock()
        .expect("slot")
        .guardian_offer(offer, &data)
        .expect("offer");
    let guardian_bridge = GuardianNeural {
        hub: &hub,
        scripts: &wall,
        combat_engine: &combat_engine,
        account: ACCOUNT,
        world: None,
        snapshot: Some(&full_15_guardian),
        has_game_data: true,
    };
    guardian_bridge.prepare();
    assert!(
        hub.step_guardian_slot_tick(NeuralSlotTickEnv {
            account: ACCOUNT,
            client: &mut client,
            snapshot: &full_15_guardian,
            game_data: Some(&data),
            registry: &registry,
            preferences: None,
            teams: &teams,
        }),
        "level-15 HP account with 0 food must not flee on tick 0"
    );
    assert!(!hub.step_guardian_slot_tick(NeuralSlotTickEnv {
        account: ACCOUNT,
        client: &mut client,
        snapshot: &low_7_guardian,
        game_data: Some(&data),
        registry: &registry,
        preferences: None,
        teams: &teams,
    }));
    assert!(guardian_bridge.settle(10));
    assert_eq!(
        cell.lock()
            .expect("slot")
            .guardian_read(offer.token)
            .expect("read")
            .outcome,
        FightOutcome::FleeRequired(FightReason::NoFood)
    );

    let budget_offer = FightOffer {
        token: FightToken {
            session: 2,
            serial: 2,
        },
        budget_ticks: 1,
        ..offer
    };
    cell.lock()
        .expect("slot")
        .guardian_offer(budget_offer, &data)
        .expect("budget offer");
    guardian_bridge.prepare();
    assert!(hub.step_guardian_slot_tick(NeuralSlotTickEnv {
        account: ACCOUNT,
        client: &mut client,
        snapshot: &full_15_guardian,
        game_data: Some(&data),
        registry: &registry,
        preferences: None,
        teams: &teams,
    }));
    assert!(!hub.step_guardian_slot_tick(NeuralSlotTickEnv {
        account: ACCOUNT,
        client: &mut client,
        snapshot: &full_15_guardian,
        game_data: Some(&data),
        registry: &registry,
        preferences: None,
        teams: &teams,
    }));
    assert!(guardian_bridge.settle(11));
    assert_eq!(
        cell.lock()
            .expect("slot")
            .guardian_read(budget_offer.token)
            .expect("budget read")
            .outcome,
        FightOutcome::Failed(FightReason::EpisodeBudget)
    );

    verify_low_hp_native_combat_seat_no_tick_zero_flee(
        &data,
        &combat_engine,
        &registry,
        &teams,
        ego,
        &mut client,
    );
    let _ = std::fs::remove_dir_all(policy.parent().expect("temp dir"));
}

fn verify_low_hp_native_combat_seat_no_tick_zero_flee(
    data: &Arc<SelectedGameData>,
    combat_engine: &CombatEngineRegistry,
    registry: &FriendlyRegistry,
    teams: &TeamHub,
    ego: WorldTile,
    client: &mut Client,
) {
    let full_15_native = low_hp_zero_food_snapshot(ego, 15, 15, 1158);
    let native_wall = ScriptWall::default();
    let native_cell = running_slot_with_game_data(
        &native_wall,
        ACCOUNT,
        "return { tick = function(api) api.combat.fight({ target = { npcId = 1158 }, budgetTicks = 5 }) end }",
        Some(Arc::clone(data)),
    );
    let native_hub = NeuralCombatHub::default();
    let native_bridge = ScriptNeural {
        hub: &native_hub,
        scripts: &native_wall,
        combat_engine,
        account: ACCOUNT,
        world: None,
        snapshot: Some(&full_15_native),
        has_game_data: true,
    };
    for t in 1..=6 {
        let mut slot = native_cell.lock().expect("slot");
        slot_tick(&mut slot, t);
        slot.drain_host_interacts(None);
        if slot.native_combat_neural_offer().is_some() {
            break;
        }
    }
    assert!(!native_bridge.begin());
    assert!(
        native_hub.step_slot_tick(NeuralSlotTickEnv {
            account: ACCOUNT,
            client,
            snapshot: &full_15_native,
            game_data: Some(data),
            registry,
            preferences: None,
            teams,
        }),
        "level-15 HP native CombatSeat with 0 food must not flee on tick 0"
    );
}
