//! `api.combat.neural` end to end against the real `NeuralCombatHub`: a Luau
//! script awaits a session that the hub starts and steps on a real `GruPolicy`
//! file, resumes with the session's outcome, and loses the session the moment
//! its own run is Stopped or Paused.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use api::game_data::SelectedGameData;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;
use script::neural_combat::NeuralSeatState;
use script::team::TeamHub;
use script::SlotScript;

use super::{running_slot, slot_tick};
use crate::friendly::FriendlyRegistry;
use crate::neural_combat::tests::{
    make_npc, offline_client, r289_game_data, seed_wildy_combat_snapshot, write_temp_rlg2,
};
use crate::neural_combat::{NeuralCombatHub, NeuralSlotTickEnv};
use crate::script_neural::ScriptNeural;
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
            world: None,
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
        self.client.out.finish_packet();
        self.client.out.committed_packet_count()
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
