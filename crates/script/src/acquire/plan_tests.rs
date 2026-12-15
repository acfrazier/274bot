//! Failure-mode and recipe-DAG integration tests for `acquire::plan`.

use std::collections::HashMap;
use std::sync::Arc;

use api::bank_memory::Origin;
use api::quest_progress::EvidenceStamp;
use api::selected::RunKey;

use super::Counts;
use crate::acquire::test_fixture::{
    fixture_world, stats_with, FixtureWorld, BRONZE_PICKAXE, COINS, HAMMER, IRON_ORE, NAILS,
    YEW_SHORTBOW,
};
use crate::acquire::{
    AcquirePlan, AcquireRequest, AcquireVerdict, BankChoice, BankSeen, BankStage, BlockReason,
    CloseBank, CoinPolicy, FetchOptions, Need, NeedKind, Presence, SourceSet, VendorChoice,
    WorldFacts,
};
use crate::native::WalkOptions;

#[derive(Default)]
struct FakeCounts {
    held: HashMap<i32, i32>,
    worn: HashMap<i32, i32>,
    banked: Option<HashMap<i32, i32>>,
    origin: Origin,
}

impl FakeCounts {
    fn session_bank(items: &[(i32, i32)]) -> Self {
        Self {
            held: HashMap::new(),
            worn: HashMap::new(),
            banked: Some(items.iter().copied().collect()),
            origin: Origin::Session,
        }
    }

    fn hint_bank(items: &[(i32, i32)]) -> Self {
        Self {
            origin: Origin::Hint,
            ..Self::session_bank(items)
        }
    }

    fn unknown_bank() -> Self {
        Self {
            held: HashMap::new(),
            worn: HashMap::new(),
            banked: None,
            origin: Origin::Unknown,
        }
    }

    fn with_held(mut self, id: i32, qty: i32) -> Self {
        self.held.insert(id, qty);
        self
    }
}

impl Counts for FakeCounts {
    fn held(&self, id: i32) -> Option<i32> {
        Some(self.held.get(&id).copied().unwrap_or(0))
    }

    fn worn(&self, id: i32) -> Option<i32> {
        Some(self.worn.get(&id).copied().unwrap_or(0))
    }

    fn banked(&self, id: i32) -> Option<i32> {
        self.banked
            .as_ref()
            .map(|map| map.get(&id).copied().unwrap_or(0))
    }

    fn banked_origin(&self) -> Origin {
        self.origin
    }

    fn bank_seen(&self) -> Option<BankSeen> {
        self.banked.as_ref().map(|map| BankSeen {
            origin: self.origin,
            observed_at_unix: 1_700_000_000,
            rows: map.len() as u16,
            count: 0,
        })
    }

    fn free_slots(&self) -> Option<i32> {
        Some(28)
    }
}

fn single_request(item: i32, name: &str, target: i32, sources: SourceSet) -> AcquireRequest {
    let need = Need {
        item,
        name: Arc::from(name),
        target,
        minimum: target,
        presence: Presence::Carried,
        kind: NeedKind::Required,
        sources,
        alternatives: Arc::from([]),
        fetch: FetchOptions::default(),
    };
    AcquireRequest {
        needs: Arc::from([need]),
        deposit: None,
        bank: BankChoice {
            bank: None,
            explicit: None,
            required: false,
        },
        stage: BankStage::Planned,
        partial_ok: false,
        close: CloseBank::Close,
        vendor: VendorChoice::Nearest,
        coins: CoinPolicy::ForPurchase {
            sources: SourceSet::PACK | SourceSet::BANK,
        },
        walk: WalkOptions::default(),
        required_after: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        },
    }
}

fn world_for<'a>(
    fw: &'a FixtureWorld,
    stats: &'a [api::snapshot::StatView],
    members: bool,
    protected_slots: u8,
) -> WorldFacts<'a> {
    WorldFacts {
        data: Some(&fw.data),
        owned_data: Some(&fw.data),
        recipes: Some(&fw.recipes),
        gather: Some(&fw.gather),
        members,
        allow_wilderness: false,
        wilderness: None,
        stats,
        quests: None,
        protected_slots,
    }
}

fn expect_plan(verdict: AcquireVerdict) -> AcquirePlan {
    match verdict {
        AcquireVerdict::Plan(plan) => plan,
        AcquireVerdict::Satisfied => panic!("expected plan, got Satisfied"),
        AcquireVerdict::Blocked(block) => panic!("expected plan, got Blocked({block:?})"),
    }
}

#[test]
fn non_dag_sources_preserve_supply_missing_and_no_vendor_blocks() {
    let fw = fixture_world();
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let counts = FakeCounts::session_bank(&[(COINS, 500)]);

    let bank_only = single_request(
        NAILS,
        "Steel nails",
        12,
        SourceSet::PACK | SourceSet::WORN | SourceSet::BANK,
    );
    let verdict = super::plan(&bank_only, &counts, world_for(&fw, &stats, true, 0)).expect("plan");
    match verdict {
        AcquireVerdict::Blocked(block) => assert_eq!(block.reason, BlockReason::SupplyMissing),
        _ => panic!("bank-only request without nails must stay SupplyMissing"),
    }

    let shop_only = single_request(
        NAILS,
        "Steel nails",
        12,
        SourceSet::PACK | SourceSet::WORN | SourceSet::BANK | SourceSet::SHOP,
    );
    let verdict = super::plan(&shop_only, &counts, world_for(&fw, &stats, true, 0)).expect("plan");
    match verdict {
        AcquireVerdict::Blocked(block) => assert_eq!(block.reason, BlockReason::NoVendor),
        _ => panic!("shop-only request without GROUND|GATHER|CRAFT must stay NoVendor"),
    }
}

#[test]
fn self_sufficient_need_defers_to_bank_scan_under_unknown_or_hint_bank() {
    let fw = fixture_world();
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = single_request(NAILS, "Steel nails", 12, SourceSet::SELF_SUFFICIENT);

    let unknown = super::plan(
        &req,
        &FakeCounts::unknown_bank(),
        world_for(&fw, &stats, true, 0),
    )
    .expect("unknown bank plan");
    let unknown_plan = expect_plan(unknown);
    assert!(unknown_plan.scan);
    assert!(
        unknown_plan.dag.is_none(),
        "must never compile a world DAG before scanning an unknown bank"
    );

    let hint = super::plan(
        &req,
        &FakeCounts::hint_bank(&[(COINS, 500)]),
        world_for(&fw, &stats, true, 0),
    )
    .expect("hint bank plan");
    let hint_plan = expect_plan(hint);
    assert!(hint_plan.scan);
    assert!(
        hint_plan.dag.is_none(),
        "must verify a saved bank hint before committing to gathering and smithing"
    );
}

#[test]
fn self_sufficient_need_fails_fast_with_missing_skill_after_session_scan() {
    let fw = fixture_world();
    let low_stats = stats_with(&[("mining", 40), ("smithing", 20)]);
    let counts = FakeCounts::session_bank(&[(COINS, 500)]);
    let req = single_request(NAILS, "Steel nails", 12, SourceSet::SELF_SUFFICIENT);

    let verdict = super::plan(&req, &counts, world_for(&fw, &low_stats, true, 0)).expect("plan");
    match verdict {
        AcquireVerdict::Blocked(block) => {
            assert_eq!(block.code(), "missing-skill");
            assert!(matches!(
                block.reason,
                BlockReason::MissingSkill {
                    skill: "smithing",
                    have: 20,
                    need: 34,
                    ..
                }
            ));
        }
        _ => panic!("expected MissingSkill block for nails at Smithing 20"),
    }
}

#[test]
fn self_sufficient_need_fails_fast_with_members_only_item_on_free_world() {
    let fw = fixture_world();
    let stats = stats_with(&[("woodcutting", 70), ("fletching", 70), ("crafting", 20)]);
    let counts = FakeCounts::session_bank(&[(COINS, 500)]);
    let req = single_request(YEW_SHORTBOW, "Yew shortbow", 1, SourceSet::SELF_SUFFICIENT);

    let verdict = super::plan(&req, &counts, world_for(&fw, &stats, false, 0)).expect("plan");
    match verdict {
        AcquireVerdict::Blocked(block) => {
            assert_eq!(block.code(), "members-only-item");
            assert!(matches!(block.reason, BlockReason::MembersOnlyItem { .. }));
        }
        _ => panic!("expected MembersOnlyItem block on a free world"),
    }
}

#[test]
fn self_sufficient_need_fails_fast_with_no_space_when_pack_is_protected() {
    let fw = fixture_world();
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let counts = FakeCounts::session_bank(&[(COINS, 500)]);
    let req = single_request(NAILS, "Steel nails", 12, SourceSet::SELF_SUFFICIENT);

    let verdict = super::plan(&req, &counts, world_for(&fw, &stats, true, 28)).expect("plan");
    match verdict {
        AcquireVerdict::Blocked(block) => {
            assert_eq!(block.code(), "no-space");
            assert!(matches!(block.reason, BlockReason::NoSpace { .. }));
        }
        _ => panic!("expected NoSpace block when all 28 pack slots are protected"),
    }
}

#[test]
fn resolved_rechecks_missing_skill_and_members_only_world_changes() {
    let fw = fixture_world();
    let counts = FakeCounts::session_bank(&[(COINS, 500)]);
    let nails_req = single_request(NAILS, "Steel nails", 12, SourceSet::SELF_SUFFICIENT);
    let low_stats = stats_with(&[("mining", 40), ("smithing", 20)]);
    let trained_stats = stats_with(&[("mining", 40), ("smithing", 34)]);

    let AcquireVerdict::Blocked(skill_block) =
        super::plan(&nails_req, &counts, world_for(&fw, &low_stats, true, 0)).expect("plan")
    else {
        panic!("expected MissingSkill block");
    };
    assert!(!super::resolved(
        &skill_block,
        &nails_req,
        &counts,
        world_for(&fw, &low_stats, true, 0),
        10
    ));
    assert!(super::resolved(
        &skill_block,
        &nails_req,
        &counts,
        world_for(&fw, &trained_stats, true, 0),
        10
    ));

    let bow_stats = stats_with(&[("woodcutting", 70), ("fletching", 70), ("crafting", 20)]);
    let bow_req = single_request(YEW_SHORTBOW, "Yew shortbow", 1, SourceSet::SELF_SUFFICIENT);
    let AcquireVerdict::Blocked(f2p_block) =
        super::plan(&bow_req, &counts, world_for(&fw, &bow_stats, false, 0)).expect("plan")
    else {
        panic!("expected MembersOnlyItem block");
    };
    assert!(!super::resolved(
        &f2p_block,
        &bow_req,
        &counts,
        world_for(&fw, &bow_stats, false, 0),
        10
    ));
    assert!(super::resolved(
        &f2p_block,
        &bow_req,
        &counts,
        world_for(&fw, &bow_stats, true, 0),
        10
    ));
}

#[test]
fn self_sufficient_nails_attaches_dag_and_merges_initial_withdrawals() {
    let fw = fixture_world();
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let counts = FakeCounts::session_bank(&[(COINS, 200), (IRON_ORE, 2)]).with_held(IRON_ORE, 1);
    let req = single_request(NAILS, "Steel nails", 12, SourceSet::SELF_SUFFICIENT);

    let plan = expect_plan(
        super::plan(&req, &counts, world_for(&fw, &stats, true, 0)).expect("nails dag plan"),
    );
    assert!(!plan.scan);
    assert_eq!(plan.purchase_count, 0, "DAG owns its tool shop purchases");
    let planned = plan.dag.as_ref().expect("attached DAG plan");
    assert!(planned.plan.steps.iter().any(|s| s.item_id == HAMMER));
    assert!(planned
        .plan
        .steps
        .iter()
        .any(|s| s.item_id == BRONZE_PICKAXE));
    assert!(planned.plan.steps.iter().any(|s| s.item_id == NAILS));

    let withdrawals: Vec<(i32, i32)> = plan.withdrawals[..plan.withdrawal_count]
        .iter()
        .flatten()
        .map(|w| (w.id, w.target))
        .collect();
    assert!(
        withdrawals.contains(&(IRON_ORE, 3)),
        "1 held + 2 banked iron ore must merge into initial withdrawals: {withdrawals:?}"
    );
    assert!(
        withdrawals
            .iter()
            .any(|(id, qty)| *id == COINS && *qty >= 2),
        "shop coin reserve must merge into initial withdrawals: {withdrawals:?}"
    );
}

#[test]
fn real_289_catalog_plans_dragon_slayer_and_ikov_self_sufficient_kits() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../api/data/game-data/289/recipes.json");
    if api::test_support::local_asset_path("", &path.to_string_lossy(), "R289 recipes").is_none()
        || !api::test_support::embedded_game_data_available()
    {
        return;
    }
    let data = api::game_data::for_revision(api::selected::ClientRevision::R289)
        .expect("289 selected data");
    let recipes = crate::quester::compile::prepare_for_test({
        let data = std::sync::Arc::clone(&data);
        move |worker| data.prepare_recipes(worker)
    })
    .expect("289 recipes");
    let gather = crate::quester::compile::prepare_for_test({
        let data = std::sync::Arc::clone(&data);
        move |worker| data.prepare_gathering(worker)
    })
    .expect("289 gathering");

    let stats = stats_with(&[
        ("mining", 40),
        ("smithing", 40),
        ("woodcutting", 65),
        ("fletching", 65),
        ("crafting", 20),
    ]);
    let counts = FakeCounts::session_bank(&[(COINS, 1_000)]);
    let world = WorldFacts {
        data: Some(&data),
        owned_data: Some(&data),
        recipes: Some(&recipes),
        gather: Some(&gather),
        members: true,
        allow_wilderness: false,
        wilderness: None,
        stats: &stats,
        quests: None,
        protected_slots: 0,
    };

    for (alias, qty) in [
        ("nails", 12),
        ("woodplank", 3),
        ("yew_shortbow", 1),
        ("iron_bar", 2),
    ] {
        let id = data.item_by_alias(alias).expect("289 item alias").id;
        let req = single_request(id, alias, qty, SourceSet::SELF_SUFFICIENT);
        let plan = expect_plan(super::plan(&req, &counts, world).expect("289 plan"));
        assert!(
            plan.dag.is_some(),
            "expected attached DAG plan on empty bank for 289 {alias} x{qty}"
        );
    }
}
