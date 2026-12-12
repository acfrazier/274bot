//! `api.combat.neural` through product runs (feature `neural-combat`): its
//! strict request, the typed seat start it queues, and the `{ outcome, ticks,
//! error? }` table that each way of ending resumes the waiting script with.
#![cfg(feature = "neural-combat")]

pub mod support;

use std::sync::Arc;

use api::identity::RequestId;
use api::script_contract::AbortReason;
use script::api_combat::{CombatEnd, InterruptCause};
use script::interact::InteractReq;
use script::native::request::NativeKind;
use script::native::seat::{SeatResult, SeatTerminal};
use script::native::seat_rows::{SeatPageInput, SeatStartArgs};
use script::native::snapshot_source::NativeFactsInput;
use script::neural_combat::{
    NeuralCombatConfig, NeuralOutcome, NeuralRipcord, NeuralRipcordReason,
};
use script::surface::{LentOutcome, SurfaceRun};
use support::{snapshot, spawn, tick, tick_with};

fn queued_neural(run: &dyn SurfaceRun) -> (RequestId, NeuralCombatConfig) {
    let batches = run.drain_seat_batches();
    assert_eq!(batches.len(), 1, "one seat batch");
    assert_eq!(batches[0].batch.starts.len(), 1, "one typed start");
    let reqs = batches[0]
        .batch
        .reqs
        .iter()
        .map(|row| row.request.clone())
        .collect::<Vec<_>>();
    assert!(
        reqs == [InteractReq::WaitEnqueued]
            || reqs == [InteractReq::WaitSettled, InteractReq::WaitEnqueued],
        "an awaited start queues only wait facts, got {reqs:?}"
    );
    let start = &batches[0].batch.starts[0];
    assert_eq!(start.kind, NativeKind::Combat);
    let SeatStartArgs::Neural(config) = start.args.clone() else {
        panic!("expected neural args: {:?}", start.args);
    };
    (start.id, config)
}

fn seat_result(id: RequestId, seq: u64, outcome: SeatTerminal) -> SeatResult {
    SeatResult {
        id,
        seq,
        outcome,
        prior_parent: None,
        session: None,
        authority_revoked: false,
    }
}

/// Settle the one live request with `outcome` and the family end the slot publishes.
fn settle(
    run: &mut dyn SurfaceRun,
    tick_number: u64,
    id: RequestId,
    outcome: SeatTerminal,
    end: Option<&CombatEnd>,
) {
    let results = [seat_result(id, 1, outcome)];
    assert_eq!(
        tick_with(
            run,
            &snapshot(tick_number),
            NativeFactsInput {
                seat_page: Some(SeatPageInput::new(&[], &results, &[], 0).expect("seat page")),
                api_combat_outcome: end,
                ..Default::default()
            }
        ),
        LentOutcome::Accepted
    );
}

#[test]
fn neural_requests_refuse_bad_keys_types_numbers_and_strings_for_numbers() {
    let mut run = spawn(
        r#"
        return {
            tick = function(api)
                local cases = {
                    function() return api.combat.neural() end,
                    function() return api.combat.neural("policy.rlg") end,
                    function() return api.combat.neural({}) end,
                    function() return api.combat.neural({ policy = "" }) end,
                    function() return api.combat.neural({ policy = 7 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", bogus = 1 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", [1] = 1 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", stochastic = "yes" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", temperature = "1.0" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", temperature = 0 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", temperature = -0.5 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", temperature = math.huge }) end,
                    function() return api.combat.neural({ policy = "p.rlg", temperature = 0 / 0 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", temperature = 1e300 * 1e300 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", stopOnNpcDead = "1160" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", stopOnNpcDead = -1 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", stopOnNpcDead = 1160.5 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", maxTicks = 0 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", maxTicks = "240" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", maxTicks = 2.5 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeHpPct = "55" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeHpPct = 0 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeHpPct = -5 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeHpPct = 101 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeHpPct = 55.5 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeHpPct = true }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeOutOfPrayer = "true" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", fleeOutOfPrayer = 1 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", emergencyHp = "25" }) end,
                    function() return api.combat.neural({ policy = "p.rlg", emergencyHp = 0 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", emergencyHp = -1 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", emergencyHp = 256 }) end,
                    function() return api.combat.neural({ policy = "p.rlg", emergencyHp = 25.5 }) end,
                }
                for _, case in ipairs(cases) do
                    api.log(pcall(case))
                end
            end,
        }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let expected = [
        "request must be a table",
        "request must be a table",
        "policy must be a string",
        "policy must be a non-empty path",
        "policy must be a string",
        "bogus",
        "request must be a table with only known string keys",
        "stochastic must be a boolean or nil",
        "temperature must be a number above 0",
        "temperature must be a finite number above 0",
        "temperature must be a finite number above 0",
        "temperature must be a finite number above 0",
        "temperature must be a finite number above 0",
        "temperature must be a finite number above 0",
        "stopOnNpcDead must be an integer from 0",
        "stopOnNpcDead must be an integer from 0",
        "stopOnNpcDead must be an integer from 0",
        "maxTicks must be an integer above 0",
        "maxTicks must be a 32-bit integer",
        "maxTicks must be a 32-bit integer",
        "fleeHpPct must be a 32-bit integer",
        "fleeHpPct must be an integer from 1 to 100",
        "fleeHpPct must be an integer from 1 to 100",
        "fleeHpPct must be an integer from 1 to 100",
        "fleeHpPct must be a 32-bit integer",
        "fleeHpPct must be a 32-bit integer",
        "fleeOutOfPrayer must be a boolean or nil",
        "fleeOutOfPrayer must be a boolean or nil",
        "emergencyHp must be a 32-bit integer",
        "emergencyHp must be an integer from 1 to 255",
        "emergencyHp must be an integer from 1 to 255",
        "emergencyHp must be an integer from 1 to 255",
        "emergencyHp must be a 32-bit integer",
    ];
    let logs = run.drain_logs();
    assert_eq!(logs.len(), expected.len(), "logs: {logs:#?}");
    for (line, text) in logs.iter().zip(expected) {
        assert!(
            line.starts_with("false\t")
                && line.contains("api.combat.neural")
                && line.contains(text),
            "expected a refusal naming {text:?}, got {line:?}"
        );
    }
    let batches = run.drain_seat_batches();
    assert!(
        batches.iter().all(|batch| batch.batch.starts.is_empty()),
        "refused calls queue no start"
    );
}

#[test]
fn neural_outside_the_tick_entry_is_refused() {
    let mut run = spawn(
        r#"
        return {
            tick = function(api) end,
            onPaint = function()
                api.log(pcall(api.combat.neural, { policy = "p.rlg" }))
            end,
        }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let logs = run.drain_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("api.combat.neural: is only available during tick")),
        "logs: {logs:?}"
    );
}

#[test]
fn neural_queues_a_typed_start_with_defaults_and_stop_conditions() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.combat.neural({
                policy = "kq_team_gru.rlg",
                stopOnNpcDead = 1160,
                maxTicks = 240,
                fleeHpPct = 55,
                fleeOutOfPrayer = true,
                emergencyHp = 25,
            })
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let (_, config) = queued_neural(&*run);
    assert_eq!(config.policy_path, "kq_team_gru.rlg");
    assert!(
        config.stochastic,
        "sampling is stochastic unless turned off"
    );
    assert_eq!(config.temperature, 1.0);
    assert_eq!(config.stop_on_npc_dead, Some(1160));
    assert_eq!(config.max_ticks, Some(240));
    assert_eq!(
        config.ripcord,
        NeuralRipcord {
            flee_out_of_food_hp_pct: Some(55),
            flee_out_of_prayer: true,
            emergency_hp: Some(25),
        }
    );

    let mut run = spawn(
        r#"
        return { tick = function(api)
            api.combat.neural({ policy = "p.rlg", stochastic = false, temperature = 0.35 })
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let (_, config) = queued_neural(&*run);
    assert!(!config.stochastic);
    assert_eq!(config.temperature, 0.35);
    assert_eq!(config.stop_on_npc_dead, None);
    assert_eq!(config.max_ticks, None);
    assert_eq!(config.ripcord, NeuralRipcord::default());
}

#[test]
fn neural_resumes_with_the_outcome_ticks_and_error_of_each_ending() {
    let mut run = spawn(
        r#"
        return { tick = function(api)
            for _ = 1, 9 do
                local result = api.combat.neural({ policy = "p.rlg" })
                api.log(result.outcome, result.ticks, result.error, result.reason)
            end
        end }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let ended = |id: RequestId| CombatEnd::Neural {
        token: id.get(),
        outcome: NeuralOutcome::TargetNpcDead,
        ticks: 118,
        error: None,
    };
    let (id, _) = queued_neural(&*run);
    settle(&mut *run, 2, id, SeatTerminal::Done, Some(&ended(id)));
    assert_eq!(run.drain_logs(), ["target_npc_dead\t118\tnil\tnil"]);

    let failed = |id: RequestId| CombatEnd::Neural {
        token: id.get(),
        outcome: NeuralOutcome::Failed,
        ticks: 0,
        error: Some(Arc::from("policy file not found")),
    };
    let (id, _) = queued_neural(&*run);
    settle(&mut *run, 3, id, SeatTerminal::Failed, Some(&failed(id)));
    assert_eq!(run.drain_logs(), ["failed\t0\tpolicy file not found\tnil"]);

    let (id, _) = queued_neural(&*run);
    let interrupted = CombatEnd::Interrupted {
        token: id.get(),
        cause: InterruptCause::Pause,
    };
    settle(&mut *run, 4, id, SeatTerminal::Done, Some(&interrupted));
    assert_eq!(run.drain_logs(), ["stopped\t0\tinterrupted: pause\tnil"]);

    let (id, _) = queued_neural(&*run);
    settle(
        &mut *run,
        5,
        id,
        SeatTerminal::Aborted(AbortReason::UserInput),
        None,
    );
    assert_eq!(run.drain_logs(), ["stopped\t0\taborted: user-input\tnil"]);

    let (id, _) = queued_neural(&*run);
    let max_ticks = CombatEnd::Neural {
        token: id.get(),
        outcome: NeuralOutcome::MaxTicks,
        ticks: 240,
        error: None,
    };
    settle(&mut *run, 6, id, SeatTerminal::Done, Some(&max_ticks));
    assert_eq!(run.drain_logs(), ["max_ticks\t240\tnil\tnil"]);

    for (tick_num, reason, expected_reason) in [
        (7u64, NeuralRipcordReason::OutOfFood, "out_of_food"),
        (8u64, NeuralRipcordReason::OutOfPrayer, "out_of_prayer"),
        (9u64, NeuralRipcordReason::EmergencyHp, "emergency_hp"),
    ] {
        let (id, _) = queued_neural(&*run);
        let flee = CombatEnd::Neural {
            token: id.get(),
            outcome: NeuralOutcome::Flee(reason),
            ticks: 14,
            error: None,
        };
        settle(&mut *run, tick_num, id, SeatTerminal::Done, Some(&flee));
        assert_eq!(
            run.drain_logs(),
            [format!("flee\t14\tnil\t{expected_reason}")]
        );
    }

    let (id, _) = queued_neural(&*run);
    run.reset_session_work(None);
    assert_eq!(tick(&mut *run, &snapshot(10)), LentOutcome::Accepted);
    assert_eq!(
        run.drain_logs(),
        ["stopped\t0\taborted: reset\tnil"],
        "a reset ends the wait with a stopped outcome, not a fight outcome (request {id:?})"
    );
}
