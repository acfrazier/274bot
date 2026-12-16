//! The Luau scripts that ship in `docs/examples/`, loaded as a product would:
//! the zero-VM manifest reader, the Luau compiler and sandbox, and the first
//! tick with synthetic game input. They need no game data.

pub mod support;

#[cfg(feature = "neural-combat")]
use script::interact::InteractReq;
use script::manifest::DeclaredHostCapabilities;
#[cfg(feature = "neural-combat")]
use script::native::request::NativeKind;
use script::native::snapshot_source::{StatInput, TileInput};
use script::native::SettingsBag;
use script::surface::LentOutcome;
#[cfg(feature = "neural-combat")]
use script::team::TeamOp;
use script_luau::read_manifest;
use support::{snapshot, spawn_with, tick};

const KALPHITE_QUEEN: &str = include_str!("../../../docs/examples/kalphite_queen.luau");
const WILDY_PVP_DUEL: &str = include_str!("../../../docs/examples/wildy_pvp_duel.luau");

fn settings(values: &[(&str, serde_json::Value)]) -> SettingsBag {
    let mut bag = SettingsBag::new();
    for (key, value) in values {
        bag.insert((*key).to_owned(), value.clone());
    }
    bag
}

#[test]
fn the_kalphite_queen_example_has_a_manifest_the_reader_accepts_and_no_operator_paths() {
    let read = read_manifest(KALPHITE_QUEEN).expect("the manifest is accepted");
    let manifest = read.manifest();
    assert_eq!(manifest.api_version(), 2);
    assert_eq!(manifest.name(), "Kalphite Queen team");
    assert_eq!(manifest.capabilities(), DeclaredHostCapabilities::EMPTY);
    for operator_path in ["/Volumes/", "/Users/", "/home/", ".274bot", "dev-scratch"] {
        assert!(
            !KALPHITE_QUEEN.contains(operator_path),
            "the example names {operator_path}: a script takes its policy path from a setting"
        );
    }
}

/// The first tick on a real Luau run: the team is joined, the account checked,
/// the bank stage published, and the script waits on its first bank request.
#[test]
fn the_kalphite_queen_example_joins_the_team_and_reaches_its_first_bank_request() {
    let bag = settings(&[
        ("team", serde_json::json!("alice, bob, carol, dave")),
        ("policy_path", serde_json::json!("policy.rlg")),
    ]);
    let mut run = spawn_with(KALPHITE_QUEEN, Some(bag)).expect("the script loads in the sandbox");
    let stats = [
        StatInput {
            index: 5,
            name: "Prayer",
            xp: 0,
            base: 70,
            effective: 70,
        },
        StatInput {
            index: 3,
            name: "Hitpoints",
            xp: 0,
            base: 99,
            effective: 99,
        },
    ];
    let mut input = snapshot(1);
    input.my_name = Some("alice");
    input.stats = &stats;
    input.here = Some(TileInput {
        x: 3308,
        z: 3120,
        level: 0,
    });
    let outcome = tick(&mut *run, &input);
    let batches = run.drain_seat_batches();

    #[cfg(feature = "neural-combat")]
    {
        assert_eq!(outcome, LentOutcome::Accepted);
        assert_eq!(run.drain_logs(), Vec::<String>::new(), "a clean first tick");
        let rows: Vec<_> = batches
            .iter()
            .flat_map(|batch| batch.batch.reqs.iter().map(|row| &row.request))
            .collect();
        assert!(
            rows.iter()
                .any(|row| matches!(row, InteractReq::Team(TeamOp::Join { .. }))),
            "the script joins its team: {rows:?}"
        );
        let starts: Vec<_> = batches
            .iter()
            .flat_map(|batch| batch.batch.starts.iter().map(|start| start.kind))
            .collect();
        assert_eq!(
            starts,
            [NativeKind::BankPlan],
            "the script waits on opening the bank"
        );
    }

    #[cfg(not(feature = "neural-combat"))]
    {
        assert_eq!(outcome, LentOutcome::Accepted);
        assert!(run.stopped(), "non-neural build stops on first tick");
        let receipt = run
            .script_stop_receipt()
            .expect("non-neural build records a stop receipt");
        assert!(
            receipt.reason.contains("neural-combat"),
            "unexpected stop reason: {}",
            receipt.reason
        );
        assert!(
            batches.is_empty(),
            "no team or bank work emitted: {batches:?}"
        );
    }
}

#[test]
fn the_wildy_pvp_duel_example_has_a_valid_manifest_and_no_operator_paths() {
    let read = read_manifest(WILDY_PVP_DUEL).expect("the manifest is accepted");
    let manifest = read.manifest();
    assert_eq!(manifest.api_version(), 2);
    assert_eq!(manifest.name(), "Wilderness PvP Duel");
    assert_eq!(manifest.capabilities(), DeclaredHostCapabilities::EMPTY);
    for operator_path in ["/Volumes/", "/Users/", "/home/", ".274bot", "dev-scratch"] {
        assert!(
            !WILDY_PVP_DUEL.contains(operator_path),
            "the example names {operator_path}: a script takes its policy path from a setting"
        );
    }
}

#[test]
fn the_wildy_pvp_duel_example_reaches_its_first_bank_request() {
    let bag = settings(&[("policy_path", serde_json::json!("pvp"))]);
    let mut run = spawn_with(WILDY_PVP_DUEL, Some(bag)).expect("the script loads in the sandbox");
    let stats = [
        StatInput {
            index: 5,
            name: "Prayer",
            xp: 0,
            base: 52,
            effective: 52,
        },
        StatInput {
            index: 3,
            name: "Hitpoints",
            xp: 0,
            base: 88,
            effective: 88,
        },
    ];
    let mut input = snapshot(1);
    input.my_name = Some("alice");
    input.stats = &stats;
    input.here = Some(TileInput {
        x: 3094,
        z: 3493,
        level: 0,
    });
    let outcome = tick(&mut *run, &input);
    let batches = run.drain_seat_batches();

    #[cfg(feature = "neural-combat")]
    {
        assert_eq!(outcome, LentOutcome::Accepted);
        assert_eq!(run.drain_logs(), Vec::<String>::new(), "a clean first tick");
        let starts: Vec<_> = batches
            .iter()
            .flat_map(|batch| batch.batch.starts.iter().map(|start| start.kind))
            .collect();
        assert_eq!(
            starts,
            [NativeKind::BankPlan],
            "the script opens Edgeville bank on its first tick"
        );
    }

    #[cfg(not(feature = "neural-combat"))]
    {
        assert_eq!(outcome, LentOutcome::Accepted);
        assert!(run.stopped(), "non-neural build stops on first tick");
        let receipt = run
            .script_stop_receipt()
            .expect("non-neural build records a stop receipt");
        assert!(
            receipt.reason.contains("neural-combat"),
            "unexpected stop reason: {}",
            receipt.reason
        );
        assert!(batches.is_empty(), "no bank work emitted: {batches:?}");
    }
}
