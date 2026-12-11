//! Regression tests for Legends' Guild native bank selection & journal proof (#40):
//! - Route-verified native `BankSelector` / `Select` (`allow_air_fallback: false`,
//!   used by Gatherer `AcquireRun`) admits `Legends Guild` when `Legends Quest` is
//!   `InProgress` (yellow, stages 50..70 where the main doors open) or `Complete`,
//!   while rejecting `NotStarted` and keeping `Canifis`/`Shilo Village`/`Zanaris`
//!   at `Complete`.
//! - Air-only `BankSelector` (`allow_air_fallback: true` / JS `BANK_LOCATIONS`
//!   queries) stays conservative (`Complete` only) so unrouted callers never
//!   short-circuit onto Legends' Guild at stages 1..49.
//! - `PrereqCatalog::for_journal` resolves `Window(legends, legendsquest, 50..=75)`
//!   and matches real 289 `legends_journal.rs2` pages for stages 50 and 55..70.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::game_data::{for_revision, SelectedGameData};
use api::identity::Deadline;
use api::interact::Driver;
use api::named_banks::{bank_catalog, BankPreferences, NamedBank, NamedBankFacts};
use api::prereq_steps::PrereqCatalog;
use api::selected::{FactKey, FamilyPreparation, InclusiveRange, QuestGate, StageWindow, Truth};
use api::snapshot::{GameSnapshot, QuestListStatus, QuestStatusView, WorldTile};
use api::test_support::{embedded_game_data_available, local_asset_path};
use api::work::{PreparationPhase, SharedCancellation, SliceBudget, StepContext, SystemClock};
use client::io::ClientRevision;
use script::native::{
    ActionHandle, HostAction, HostEffect, NativeTick, Script, ScriptFailure, ScriptFlow,
    WalkOptions,
};
use script::native_bank::{BankSelector, PickKind, Select, SelectArgs, SelectedBank};
use script::{CompiledTick, ScriptCtx, SlotScript};

const OUTSIDE_GUILD: WorldTile = WorldTile {
    x: 2700,
    z: 3332,
    level: 0,
};

struct NoopDriver;

impl Driver for NoopDriver {
    fn set_menu(&mut self, _: i32, _: i32, _: i32, _: i32, _: i32) {}
    fn do_action(&mut self, _: i32) -> bool {
        false
    }
    fn dispatch_native_menu(
        &mut self,
        _: &GameSnapshot,
        _: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), api::interact::SendReason> {
        Ok(())
    }
    fn try_move(&mut self, _: api::interact::TryMoveRequest) -> bool {
        false
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        None
    }
    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }
    fn loc_typecode(&self, _: i32, _: i32) -> Option<i32> {
        None
    }
    fn send_packet(&mut self, _: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        Ok(())
    }
    fn login(&mut self, _: &str, _: &str, _: bool) -> bool {
        false
    }
}

fn quest_row(name: &str, colour: i32) -> QuestStatusView {
    QuestStatusView {
        component_id: 1,
        name: name.to_owned(),
        colour,
    }
}

fn status_colour(status: QuestListStatus) -> i32 {
    match status {
        QuestListStatus::NotStarted => 0xF80000,
        QuestListStatus::InProgress => 0xF8F800,
        QuestListStatus::Complete => 0x00F800,
        QuestListStatus::Unknown => 0xFFFFFF,
    }
}

fn catalog_facts() -> Arc<NamedBankFacts> {
    let defs = bank_catalog().expect("generated bank catalog");
    let banks = defs
        .iter()
        .map(|def| NamedBank {
            name: def.name,
            tile: def.tile,
            definition: Some(def),
            routable: true,
        })
        .collect();
    Arc::new(NamedBankFacts::from_banks(banks))
}

struct SelectProbe {
    args: Option<SelectArgs>,
    handle: Option<ActionHandle<Select>>,
    settled: Arc<std::sync::Mutex<Option<SelectedBank>>>,
}

impl Script for SelectProbe {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if let Some(args) = self.args.take() {
            self.handle = Some(
                tick.actions
                    .begin::<Select>(args, &mut tick.cx)
                    .expect("begin Select"),
            );
        }
        if let std::task::Poll::Ready(res) = tick
            .actions
            .poll(self.handle.as_ref().expect("Select handle"), &mut tick.cx)
        {
            *self.settled.lock().expect("settled mutex") = Some(res.expect("Select poll"));
        }
        Ok(ScriptFlow::Continue)
    }
}

fn prepare_289() -> Option<(Arc<SelectedGameData>, Arc<PrereqCatalog>)> {
    if local_asset_path(
        "",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../api/data/game-data/289.json"
        ),
        "revision 289 game data for Legends Guild bank admission tests",
    )
    .is_none()
        || !embedded_game_data_available()
    {
        return None;
    }
    let selected = for_revision(ClientRevision::R289).expect("289 game data");
    let clock = SystemClock;
    let cancel = SharedCancellation::new();
    let budget = SliceBudget::new(
        NonZeroU32::MIN,
        Deadline::at(Instant::now() + Duration::from_secs(10)),
    );
    let mut step = StepContext::<PreparationPhase>::new(&clock, budget, &cancel);
    let catalog =
        FamilyPreparation::within(&mut step, |worker| selected.prepare_prereq_steps(worker))
            .expect("289 prereq catalog");
    Some((selected, catalog))
}

fn run_select_tick(
    selected: Arc<SelectedGameData>,
    facts: Arc<NamedBankFacts>,
    status: QuestListStatus,
    explicit: Option<&str>,
    allow_air_fallback: bool,
) -> (Option<SelectedBank>, Vec<HostAction>) {
    let mut slot = SlotScript::new();
    slot.bind_incarnation(1);
    let settled = Arc::new(std::sync::Mutex::new(None));
    let probe = Box::new(SelectProbe {
        args: Some(SelectArgs {
            facts,
            from: OUTSIDE_GUILD,
            preferences: BankPreferences::default(),
            options: WalkOptions::default(),
            explicit: explicit.map(Arc::from),
            allow_air_fallback,
            return_to: None,
        }),
        handle: None,
        settled: Arc::clone(&settled),
    });
    slot.start_test_script(probe, Some(selected))
        .expect("start SelectProbe");
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_quest_statuses(
        vec![quest_row("Legends Quest", status_colour(status))],
        true,
    );
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut NoopDriver,
        tick: 1,
        here: Some((OUTSIDE_GUILD.x, OUTSIDE_GUILD.z, OUTSIDE_GUILD.level)),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(&snapshot),
        obj_names: None,
        compiled: CompiledTick::default(),
    });
    let outcome = settled.lock().expect("settled mutex").clone();
    let actions: Vec<_> = std::iter::from_fn(|| slot.take_native_action()).collect();
    (outcome, actions)
}

#[test]
fn bank_selector_admits_in_progress_legends_quest_only_for_routed_selection() {
    let Some((selected, _)) = prepare_289() else {
        return;
    };
    let facts = catalog_facts();
    let selector = BankSelector::new(Arc::clone(&facts), BankPreferences::default())
        .with_game_data(Some(selected.as_ref()));
    let yellow_all = [
        quest_row("Legends Quest", status_colour(QuestListStatus::InProgress)),
        quest_row(
            "Priest in Peril",
            status_colour(QuestListStatus::InProgress),
        ),
        quest_row("Shilo Village", status_colour(QuestListStatus::InProgress)),
        quest_row("Lost City", status_colour(QuestListStatus::InProgress)),
    ];
    let red_legends = [quest_row(
        "Legends Quest",
        status_colour(QuestListStatus::NotStarted),
    )];
    let green_legends = [quest_row(
        "Legends Quest",
        status_colour(QuestListStatus::Complete),
    )];

    assert_eq!(selector.named("Legends Guild", &[], &red_legends), None);
    assert_eq!(selector.named("Legends Guild", &[], &yellow_all), None);
    assert!(selector
        .named("Legends Guild", &[], &green_legends)
        .is_some());

    assert_eq!(
        selector.route_named("Legends Guild", &[], &red_legends),
        None
    );
    let legends_idx = selector
        .route_named("Legends Guild", &[], &yellow_all)
        .expect("route-verified selector must admit InProgress Legends Quest");
    assert_eq!(
        selector.route_named("Legends Guild", &[], &green_legends),
        Some(legends_idx)
    );
    assert!(selector
        .route_eligible_indices(&[], &yellow_all)
        .contains(&legends_idx));

    for other in ["Canifis", "Shilo Village", "Zanaris"] {
        assert_eq!(
            selector.route_named(other, &[], &yellow_all),
            None,
            "{other} still requires quest completion"
        );
    }
}

#[test]
fn native_select_dispatches_legends_guild_when_in_progress_and_refuses_not_started() {
    let Some((selected, _)) = prepare_289() else {
        return;
    };
    let facts = catalog_facts();

    let (settled_red, actions_red) = run_select_tick(
        Arc::clone(&selected),
        Arc::clone(&facts),
        QuestListStatus::NotStarted,
        Some("Legends Guild"),
        false,
    );
    assert_eq!(
        settled_red.map(|s| s.kind),
        Some(PickKind::NoCandidate),
        "NotStarted Legends Quest must immediately refuse Legends Guild"
    );
    assert!(actions_red.is_empty());

    let (settled_air, actions_air) = run_select_tick(
        Arc::clone(&selected),
        Arc::clone(&facts),
        QuestListStatus::InProgress,
        Some("Legends Guild"),
        true,
    );
    assert_eq!(
        settled_air.map(|s| s.kind),
        Some(PickKind::NoCandidate),
        "air-fallback Select must not admit unproven InProgress Legends Guild"
    );
    assert!(actions_air.is_empty());

    let (settled_yellow, actions_yellow) = run_select_tick(
        selected,
        Arc::clone(&facts),
        QuestListStatus::InProgress,
        Some("Legends Guild"),
        false,
    );
    assert!(
        settled_yellow.is_none(),
        "routed Select with InProgress Legends Quest must dispatch to host router, not settle NoCandidate"
    );
    assert_eq!(actions_yellow.len(), 1);
    assert!(matches!(
        &actions_yellow[0].effect,
        HostEffect::BankPick(req) if req.explicit_bank.is_some()
    ));
}

#[test]
fn legends_guild_journal_rules_prove_stage_50_and_training_stages_and_reject_earlier() {
    let Some((_, catalog)) = prepare_289() else {
        return;
    };
    let door_window = StageWindow {
        quest: FactKey::new("legends"),
        signal: FactKey::new("legendsquest"),
        values: InclusiveRange {
            min: Some(50),
            max: Some(75),
        },
    };
    let (_, journal) = catalog
        .for_journal(&QuestGate::Window(door_window.clone()))
        .expect("PrereqCatalog must provide a journal entry for Window(legends, 50..=75)");
    assert_eq!(journal.id.as_ref(), "legends:guild-access");

    let stage_50_lines = [
        Arc::<str>::from("@str@I've handed the totem pole and map over to Radimus."),
        Arc::<str>::from("@dre@Radimus@dbl@ asked me to join him inside the @dre@Legends Guild@dbl@ to discuss my reward."),
    ];
    let stage_50_norm = script::quester::progress::normalize_journal(&stage_50_lines);
    let matched_50: Vec<_> = journal
        .rules
        .iter()
        .filter(|r| r.matches(&stage_50_norm))
        .collect();
    assert_eq!(matched_50.len(), 1);
    assert_eq!(door_window.values.test(&matched_50[0].proves), Truth::True);

    let stage_60_lines = [
        Arc::<str>::from("@str@The gilded totem pole is on display in the Legends Guild @str@for all to see."),
        Arc::<str>::from("@str@Radimus has given me two training sessions as reward."),
        Arc::<str>::from("@dre@Radimus Erkle@dbl@, the @dre@Grand Vizier@dbl@ of the @dre@Legends Guild@dbl@ has offered me some @dre@training@dbl@ for completing the @dre@quest@dbl@."),
        Arc::<str>::from("@dbl@I still have @dre@two@dbl@ training sessions with @dre@Radimus@dbl@."),
    ];
    let stage_60_norm = script::quester::progress::normalize_journal(&stage_60_lines);
    let matched_60: Vec<_> = journal
        .rules
        .iter()
        .filter(|r| r.matches(&stage_60_norm))
        .collect();
    assert_eq!(matched_60.len(), 1);
    assert_eq!(door_window.values.test(&matched_60[0].proves), Truth::True);

    let stage_45_lines = [
        Arc::<str>::from("@str@Gujuo gave me a fine gilded totem pole for freeing the"),
        Arc::<str>::from("@dbl@The @dre@gilded totem pole@dbl@ will make a find addition to the @dre@Legends Guild@dbl@."),
    ];
    let stage_45_norm = script::quester::progress::normalize_journal(&stage_45_lines);
    assert!(journal
        .rules
        .iter()
        .filter(|r| r.matches(&stage_45_norm))
        .all(|r| door_window.values.test(&r.proves) != Truth::True));
}
