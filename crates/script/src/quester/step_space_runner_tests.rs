use super::*;
use crate::native::ledger::Ledger;
use crate::quester::families::tests::{def, local_player, with_tick};
use crate::quester::path::{PathDocument, PredicateDocument, SequenceOrder, StepDocument};
use api::selected::ClientRevision;
use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView, WorldTile};
use serde_json::json;

struct Always;
impl super::super::compile::PredicatePlan for Always {
    fn evaluate(&self, _: &PredicateContext<'_, '_>) -> Truth {
        Truth::True
    }
}

fn fact(item: &str) -> PredicateDocument {
    PredicateDocument::Fact {
        kind: "has_item".into(),
        version: 1,
        args: json!({"obj": item}),
    }
}

fn shipped_step(revision: ClientRevision, quest: &str, id: &str) -> StepDocument {
    let bytes: &[u8] = match (revision, quest) {
        (ClientRevision::R289, "demon") => include_bytes!("../../paths/289/demon.json"),
        (ClientRevision::R377, "demon") => include_bytes!("../../paths/377/demon.json"),
        _ => unreachable!(),
    };
    let document: PathDocument = serde_json::from_slice(bytes).unwrap();
    document_step(&document, id)
}

fn document_step(document: &PathDocument, id: &str) -> StepDocument {
    document
        .roles
        .iter()
        .flat_map(|role| {
            role.prelude
                .iter()
                .chain(role.sequences.iter().flat_map(|sequence| &sequence.steps))
        })
        .chain(
            document
                .quest
                .iter()
                .flat_map(|header| header.acquire.values().flatten()),
        )
        .find(|step| step.id.0.as_ref() == id)
        .unwrap()
        .clone()
}
fn fixture(revision: ClientRevision, step: StepDocument) -> (Quester, GameSnapshot) {
    fixture_with_recipes(revision, step, std::collections::BTreeMap::new())
}

fn fixture_with_recipes(
    revision: ClientRevision,
    step: StepDocument,
    recipes: std::collections::BTreeMap<String, Vec<StepDocument>>,
) -> (Quester, GameSnapshot) {
    let document: PathDocument = serde_json::from_slice(match revision {
        ClientRevision::R289 => include_bytes!("../../paths/289/cook.json").as_slice(),
        ClientRevision::R377 => include_bytes!("../../paths/377/cook.json").as_slice(),
        _ => unreachable!(),
    })
    .unwrap();
    fixture_document(revision, document, step, recipes)
}

fn fixture_document(
    revision: ClientRevision,
    mut document: PathDocument,
    mut step: StepDocument,
    recipes: std::collections::BTreeMap<String, Vec<StepDocument>>,
) -> (Quester, GameSnapshot) {
    let selected = api::game_data::for_revision(revision).unwrap();
    let quests = Arc::new(QuestCatalog::from_identity(selected.quest_identity()).unwrap());
    let header = document.quest.as_mut().unwrap();
    header.owns_inventory = true;
    header.items.clear();
    header.tools.clear();
    header.loadouts.clear();
    header.acquire = recipes;
    header.coin_float = 0;
    step.skip_if = PredicateDocument::Any(vec![]);
    step.advances.get_or_insert(false);
    if let Some(index) = document.roles.iter().position(|role| {
        role.sequences.iter().any(|sequence| {
            sequence
                .steps
                .iter()
                .any(|candidate| candidate.id == step.id)
        })
    }) {
        document.roles.swap(0, index);
    }
    // Partner selection is independent of the selected inventory operation.
    document.partner = None;
    document.roles.truncate(1);
    let role = &mut document.roles[0];
    role.prelude.clear();
    // This fixture selects one inventory operation, not a navigation crossing.
    for sequence in &mut role.sequences {
        sequence.cross.clear();
    }
    for sequence in role.sequences.iter_mut().skip(1) {
        sequence.steps.clear();
        sequence.terminal = true;
    }
    role.sequences[0].steps.clear();
    role.sequences[0].order = SequenceOrder::Ordered;
    role.sequences[0].steps.push(step);
    let path =
        super::super::compile::compile_uncached_for_test(&document, &selected, &quests).unwrap();
    let mut script = Quester::new(
        RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        path,
        selected,
        quests,
        Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
            api::named_banks::NamedBank::new(
                "Varrock West",
                WorldTile {
                    x: 3185,
                    z: 3438,
                    level: 0,
                },
            ),
        ])),
    );
    script.stage = Some(script.path.colour_not_started.clone());
    script.seq_index =
        sequence_for_stage(&script.path, script.stage.as_ref().unwrap().0.as_ref()).unwrap();
    script.needs_read = false;
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_local_player(local_player(WorldTile {
        x: 3204,
        z: 3496,
        level: 2,
    }));
    snapshot.seed_inventory(vec![], 28);
    (script, snapshot)
}

fn pack(script: &Quester, aliases: &[&str]) -> Vec<ItemView> {
    aliases
        .iter()
        .enumerate()
        .map(|(slot, alias)| {
            let item = script.selected.item_by_alias(alias).unwrap();
            let mut definition = def(item.id, item.name.as_deref().unwrap());
            definition.stackable = item.stackable;
            ItemView {
                def: definition,
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: slot as i32,
                count: 1,
                actions: vec![],
                component_id: 0,
            }
        })
        .collect()
}

fn prepare(
    script: &mut Quester,
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<Ledger>>,
    tick: u64,
) -> bool {
    with_tick(snapshot, ledger, tick, |native| {
        script.poll_provision(native)
    })
}

#[test]
fn dialogue_reward_reserves_room_before_talking_and_settles_after_receipt() {
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        if !crate::native::has_local_game_data_for_test(revision) {
            continue;
        }
        let (mut script, mut snapshot) =
            fixture(revision, shipped_step(revision, "demon", "rovin-key"));
        let bones = script.selected.item_by_alias("bones").unwrap().id;
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from([bones]);
        let mut aliases = vec!["bones"; 27];
        aliases.push("logs");
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
        assert_eq!(
            script.provisioner.status().phase,
            ProvisionPhase::Spillover,
            "{:?}",
            script.last_error
        );
        assert_eq!(script.provisioner.status().need, 1);
        assert!(
            script.step.is_none(),
            "talk must not start before capacity is prepared"
        );
        let (deposits, _) =
            super::cook_bank_tests::replay_capacity_dialogue(script, snapshot, ledger);
        assert_eq!(deposits, 1);
    }
}

#[test]
fn protected_full_pack_parks_instead_of_repeating_reward_dialogue() {
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    let (mut script, mut snapshot) =
        fixture(revision, shipped_step(revision, "demon", "rovin-key"));
    let logs = script.selected.item_by_alias("logs").unwrap().id;
    Arc::get_mut(&mut script.path)
        .unwrap()
        .provisioning
        .managed_items = Arc::from([logs]);
    snapshot.seed_inventory(pack(&script, &["logs"; 28]), 28);
    let mut ledger = None;
    assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
    assert!(script
        .last_error
        .as_deref()
        .is_some_and(|reason| reason.contains("inventory capacity needs 1 additional safe slots")));
    assert!(script.step.is_none());
}

#[test]
fn ground_take_prepares_one_slot_even_without_an_item_settle() {
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    let mut step = shipped_step(revision, "demon", "take-palace-bucket");
    step.settle = PredicateDocument::All(vec![]);
    let (mut script, mut snapshot) = fixture(revision, step);
    snapshot.seed_inventory(pack(&script, &["logs"; 28]), 28);
    let mut ledger = None;
    assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
    assert_eq!(
        script.provisioner.status().phase,
        ProvisionPhase::Spillover,
        "{:?}",
        script.last_error
    );
    assert_eq!(script.provisioner.status().need, 1);
}

#[test]
fn existing_stack_and_consumed_inputs_do_not_need_a_deposit() {
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    for (kind, args, settle, inputs) in [
        (
            "talk",
            json!({"npc":"captain_rovin"}),
            PredicateDocument::Fact {
                kind: "item_count_at_least".into(),
                version: 1,
                args: json!({"obj":"coins","qty":100}),
            },
            vec!["coins"],
        ),
        (
            "talk",
            json!({"npc":"traiborn"}),
            fact("silverlight_key_1"),
            vec!["bones"; 25],
        ),
        (
            "talk",
            json!({"npc":"traiborn"}),
            fact("silverlight_key_1"),
            vec!["bones"],
        ),
        (
            "talk",
            json!({"npc":"sir_prysin"}),
            fact("silverlight"),
            vec![
                "silverlight_key_1",
                "silverlight_key_2",
                "silverlight_key_3",
            ],
        ),
        (
            "use_on",
            json!({"item":"bucket_empty","target":{"loc":"sink2"},"product":"bucket_water"}),
            fact("bucket_water"),
            vec!["bucket_empty"],
        ),
    ] {
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.kind = kind.into();
        step.args = args;
        step.settle = settle;
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = inputs;
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            "{kind} must run with its full protected pack"
        );
        assert_eq!(script.provisioner.status().phase, ProvisionPhase::Ready);
    }
}

#[test]
fn alternative_stage_settle_and_skipped_steps_do_not_force_banking() {
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    let mut step = shipped_step(revision, "demon", "rovin-key");
    step.settle = PredicateDocument::Any(vec![
        fact("silverlight_key_2"),
        PredicateDocument::All(vec![]),
    ]);
    let (mut script, mut snapshot) = fixture(revision, step);
    snapshot.seed_inventory(pack(&script, &["logs"; 28]), 28);
    let mut ledger = None;
    assert!(prepare(&mut script, &snapshot, &mut ledger, 1));
    let sequence = script.seq_index;
    Arc::get_mut(&mut script.path).unwrap().sequences[sequence].steps[0].skip_if = Arc::new(Always);
    assert!(prepare(&mut script, &snapshot, &mut ledger, 2));
}

fn nested_reward_fixture(revision: ClientRevision) -> (Quester, GameSnapshot) {
    let reward = shipped_step(revision, "demon", "rovin-key");
    let mut inner = reward.clone();
    inner.id = FactKey::new("inner-acquire");
    inner.kind = "acquire".into();
    inner.args = json!({"recipe":"inner"});
    inner.advances = Some(false);
    let mut root = inner.clone();
    root.id = FactKey::new("outer-acquire");
    root.args = json!({"recipe":"outer"});
    let recipes = std::collections::BTreeMap::from([
        ("inner".into(), vec![reward]),
        ("outer".into(), vec![inner]),
    ]);
    fixture_with_recipes(revision, root, recipes)
}

#[test]
fn root_acquire_frees_room_through_tick_then_completes_its_nested_reward() {
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        if !crate::native::has_local_game_data_for_test(revision) {
            continue;
        }
        let (script, mut snapshot) = nested_reward_fixture(revision);
        snapshot.seed_inventory(pack(&script, &["logs"; 28]), 28);
        let (deposits, logs) =
            super::cook_bank_tests::replay_capacity_dialogue(script, snapshot, None);
        assert!(deposits > 0);
        assert_eq!(
            logs.iter()
                .filter(|line| line.contains("recipe inner child rovin-key begin"))
                .count(),
            1
        );
    }
}

#[derive(Default)]
struct CapacityCapture(Vec<String>);
impl NativeOutput for CapacityCapture {
    fn status(&mut self, _: ScriptStatus) {}
    fn paint(&mut self, _: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _: api::hostlog::Level, line: &str) {
        self.0.push(line.to_owned());
    }
    fn settings_applied(&mut self, _: u64) {}
}

fn assert_protected_capacity_parks_through_tick(mut script: Quester, mut snapshot: GameSnapshot) {
    let logs = script.selected.item_by_alias("logs").unwrap().id;
    Arc::get_mut(&mut script.path)
        .unwrap()
        .provisioning
        .managed_items = Arc::from([logs]);
    snapshot.seed_inventory(pack(&script, &["logs"; 28]), 28);
    let mut ledger = None;
    let mut output = CapacityCapture::default();
    for tick in 1..=64 {
        super::super::families::tests::with_tick_output(
            &snapshot,
            &mut ledger,
            tick,
            &mut output,
            |native| {
                script.tick(native).unwrap();
            },
        );
        if script.parked {
            break;
        }
    }
    assert!(script.parked, "{:?}", output.0);
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
    assert!(script
        .last_error
        .as_deref()
        .is_some_and(|reason| reason.contains("inventory capacity needs 1 additional safe slots")));
    assert!(
        !output
            .0
            .iter()
            .any(|line| line.contains("rovin-key") && line.contains("begin")),
        "the reward action must not begin: {:?}",
        output.0
    );
}

#[test]
fn root_acquire_with_a_protected_full_pack_parks_through_tick_before_its_child() {
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        if !crate::native::has_local_game_data_for_test(revision) {
            continue;
        }
        let (script, snapshot) = nested_reward_fixture(revision);
        assert_protected_capacity_parks_through_tick(script, snapshot);
    }
}

#[test]
fn root_talk_with_a_protected_full_pack_parks_through_tick_before_talking() {
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        if !crate::native::has_local_game_data_for_test(revision) {
            continue;
        }
        let (script, snapshot) = fixture(revision, shipped_step(revision, "demon", "rovin-key"));
        assert_protected_capacity_parks_through_tick(script, snapshot);
    }
}

#[test]
fn leela_stage_only_advice_reserves_her_possible_key_without_coin_credit() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    let document: PathDocument =
        serde_json::from_slice(include_bytes!("../../paths/289/prince.json")).unwrap();
    let step = document_step(&document, "key-leela-advice-or-replacement");
    let (mut script, mut snapshot) =
        fixture_document(revision, document, step, std::collections::BTreeMap::new());
    let mut aliases = vec!["logs"; 28];
    aliases[0] = "coins";
    let ids: Vec<_> = aliases
        .iter()
        .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
        .collect();
    Arc::get_mut(&mut script.path)
        .unwrap()
        .provisioning
        .managed_items = Arc::from(ids);
    let mut inventory = pack(&script, &aliases);
    inventory[0].count = 15;
    snapshot.seed_inventory(inventory, 28);
    let mut ledger = None;
    assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
    assert_eq!(script.provisioner.status().need, 1);
}

#[test]
fn full_protected_pack_allows_complete_dialogue_exchanges() {
    for (revision, npc, output, inputs) in [
        (
            ClientRevision::R377,
            "doric",
            "coins",
            vec!["clay"; 6]
                .into_iter()
                .chain(vec!["copper_ore"; 4])
                .chain(vec!["iron_ore"; 2])
                .collect(),
        ),
        (
            ClientRevision::R377,
            "thurgo",
            "faladian_sword",
            vec!["blurite_ore", "iron_bar", "iron_bar"],
        ),
        (
            ClientRevision::R377,
            "apothecary",
            "cadava",
            vec!["cadavaberries"],
        ),
        (
            ClientRevision::R289,
            "redbeard_frank",
            "chest_key",
            vec!["karamja_rum"],
        ),
        (
            ClientRevision::R289,
            "alrena",
            "gasmask",
            vec!["dwellberries"],
        ),
    ] {
        if !crate::native::has_local_game_data_for_test(revision) {
            continue;
        }
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.args = json!({"npc":npc});
        step.settle = fact(output);
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = inputs;
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            "{npc}: {:?}",
            script.last_error
        );
    }
}

#[test]
fn stage_only_completion_rewards_distinguish_the_hand_in_from_the_later_queue() {
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    for (quest, id, input) in [
        ("sheep", "hand-in-enough", Some("ball_of_wool")),
        ("gobdip", "hand-brown", Some("goblin_armour")),
        ("gobdip", "finish-queue", None),
    ] {
        let document: PathDocument = serde_json::from_slice(match quest {
            "sheep" => include_bytes!("../../paths/377/sheep.json").as_slice(),
            "gobdip" => include_bytes!("../../paths/377/gobdip.json").as_slice(),
            _ => unreachable!(),
        })
        .unwrap();
        let step = document_step(&document, id);
        let (mut script, mut snapshot) =
            fixture_document(revision, document, step, std::collections::BTreeMap::new());
        let mut aliases = vec!["logs"; 28];
        if let Some(input) = input {
            aliases[0] = input;
        }
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            input.is_some(),
            "{id}: {:?}",
            script.last_error
        );
        if input.is_none() {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn bulk_container_replacements_do_not_reserve_each_output_as_a_new_slot() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    let mut step = shipped_step(revision, "demon", "rovin-key");
    step.kind = "use_on".into();
    step.args = json!({"item":"bucket_empty","target":{"loc":"well"},"until":{"obj":"bucket_water","qty":4}});
    step.settle = PredicateDocument::Fact {
        kind: "item_count_at_least".into(),
        version: 1,
        args: json!({"obj":"bucket_water","qty":4}),
    };
    let (mut script, mut snapshot) = fixture(revision, step);
    let mut aliases = vec!["bucket_empty"; 4];
    aliases.resize(28, "logs");
    let ids: Vec<_> = aliases
        .iter()
        .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
        .collect();
    Arc::get_mut(&mut script.path)
        .unwrap()
        .provisioning
        .managed_items = Arc::from(ids);
    snapshot.seed_inventory(pack(&script, &aliases), 28);
    let mut ledger = None;
    assert!(
        prepare(&mut script, &snapshot, &mut ledger, 1),
        "{:?}",
        script.last_error
    );
}

#[test]
fn dough_accounts_for_returned_containers_and_pre_delete_space_guard() {
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    let mut step = shipped_step(revision, "demon", "rovin-key");
    step.kind = "use_on".into();
    step.args = json!({"item":"pot_flour","target":{"item":"bucket_water"},"product":"pastry_dough",
        "dialogue":{"prefer":["Pastry dough."],"strict":true}});
    step.settle = fact("pastry_dough");
    let (mut script, mut snapshot) = fixture(revision, step);
    // Existing empty containers do not satisfy the additional containers
    // returned by this exchange: two inputs become three non-stackable items.
    let mut aliases = vec!["pot_flour", "bucket_water", "pot_empty", "bucket_empty"];
    aliases.resize(28, "logs");
    snapshot.seed_inventory(pack(&script, &aliases), 28);
    let mut ledger = None;
    assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Spillover);
    assert_eq!(script.provisioner.status().need, 1);
}

#[test]
fn automatic_recipe_reaches_its_in_place_child_with_a_full_protected_pack() {
    use super::super::compile::{CompiledItemKind, CompiledQuestItem};
    let revision = ClientRevision::R377;
    crate::require_local_game_data_for_test!(revision);
    let root = shipped_step(revision, "demon", "rovin-key");
    let mut fill = shipped_step(revision, "demon", "fill-bucket");
    fill.skip_if = PredicateDocument::Any(vec![]);
    let (mut script, mut snapshot) = fixture_with_recipes(
        revision,
        root,
        std::collections::BTreeMap::from([("water".into(), vec![fill])]),
    );
    let bucket = script.selected.item_by_alias("bucket_empty").unwrap().id;
    let water = script.selected.item_by_alias("bucket_water").unwrap().id;
    let logs = script.selected.item_by_alias("logs").unwrap().id;
    let plan = &mut Arc::get_mut(&mut script.path).unwrap().provisioning;
    plan.owns_inventory = false;
    plan.items = Arc::from([CompiledQuestItem {
        id: water,
        name: Arc::from("Bucket of water"),
        qty: 1,
        kind: CompiledItemKind::Acquirable,
        acquire: Some(Arc::from("water")),
        stackable: false,
        from_stage: None,
        from_stage_index: None,
    }]);
    plan.tools = Arc::from([crate::native_bank::BankItem {
        id: bucket,
        name: Arc::from("Bucket"),
    }]);
    plan.managed_items = Arc::from([bucket, water, logs]);
    plan.base_spillover_keep = Arc::from([bucket, water, logs]);
    let mut aliases = vec!["bucket_empty"];
    aliases.resize(28, "logs");
    snapshot.seed_inventory(pack(&script, &aliases), 28);
    let bank = api::bank_memory::BankMemory::seeded(&[], api::bank_memory::Origin::Session);
    let mut ledger = None;
    super::super::families::tests::with_tick_bank(&snapshot, Some(&bank), &mut ledger, 1, |tick| {
        assert!(!script.poll_provision(tick));
    });
    assert!(!script.parked, "{:?}", script.last_error);
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Acquiring);
    assert_eq!(script.provisioner.bank_starts(), 0);
}

#[test]
fn shipped_tool_recipes_replace_materials_not_the_retained_tool() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (kind, args, output, qty, inputs) in [
        (
            "use_on",
            json!({"item":"knife","target":{"item":"dramen_branch"},"product":"dramen_staff"}),
            "dramen_staff",
            1,
            vec!["knife", "dramen_branch"],
        ),
        (
            "use_on",
            json!({"item":"broken_glass","target":{"item":"damp_sticks"},"product":"dry_sticks"}),
            "dry_sticks",
            1,
            vec!["broken_glass", "damp_sticks"],
        ),
        (
            "use_on",
            json!({"item":"raw_bear_meat","target":{"loc":"cauldron_of_thunder"},"product":"enchanted_bear_meat"}),
            "enchanted_bear_meat",
            1,
            vec!["raw_bear_meat"],
        ),
        (
            "use_on",
            json!({"item":"chocolate_dust","target":{"item":"bucket_milk"},"product":"chocolaty_milk"}),
            "chocolaty_milk",
            1,
            vec!["chocolate_dust", "bucket_milk"],
        ),
        (
            "use_on",
            json!({"item":"bronzecraftwire","target":{"item":"zqbonebeads"},"product":"zqdeadbeads"}),
            "zqdeadbeads",
            1,
            vec!["bronzecraftwire", "zqbonebeads"],
        ),
        (
            "use_on",
            json!({"item":"chest_key","target":{"loc":"piratechest"},"product":"piratemessage"}),
            "piratemessage",
            1,
            vec!["chest_key"],
        ),
        (
            "use_on",
            json!({"item":"trollromance_wax","target":{"item":"trollromance_toboggon"},"product":"trollromance_toboggon_waxed"}),
            "trollromance_toboggon_waxed",
            1,
            vec!["trollromance_wax", "trollromance_toboggon"],
        ),
        (
            "use_on",
            json!({"item":"clay","target":{"item":"jug_water"},"product":"softclay"}),
            "softclay",
            1,
            vec!["clay", "jug_water"],
        ),
        (
            "use_on",
            json!({"item":"bucket_sand","target":{"loc":"furnace1"},"product":"molten_glass"}),
            "molten_glass",
            1,
            vec!["bucket_sand", "soda_ash"],
        ),
        (
            "use_on",
            json!({"item":"blamish_oil","target":{"item":"fishing_rod"},"product":"oily_fishing_rod"}),
            "oily_fishing_rod",
            1,
            vec!["blamish_oil", "fishing_rod"],
        ),
        (
            "use_on",
            json!({"item":"pot_flour","target":{"item":"murderweapon"},"product":"murderweapondust"}),
            "murderweapondust",
            1,
            vec!["pot_flour", "murderweapon"],
        ),
        (
            "make",
            json!({"loc":{"name":"furnace1","op":"Smelt"},"product":"bronze_bar",
            "anchor":{"tile":[3225,3255,0],"source":"furnace approach"},
            "menu":{"obj":"bronze_bar","source":"bronze bar menu"},"qty":1,"make_x":false}),
            "bronze_bar",
            1,
            vec!["copper_ore", "tin_ore"],
        ),
        (
            "make",
            json!({"loc":{"name":"spinningwheel","op":"Spin"},"product":"ball_of_wool",
            "anchor":{"tile":[2982,3315,0],"source":"spinning wheel approach"},
            "menu":{"obj":"wool","source":"spinning input menu"},"qty":20,"make_x":true}),
            "ball_of_wool",
            20,
            vec!["wool"; 20],
        ),
    ] {
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.kind = kind.into();
        step.args = args;
        step.settle = PredicateDocument::Fact {
            kind: "item_count_at_least".into(),
            version: 1,
            args: json!({"obj":output,"qty":qty}),
        };
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = inputs;
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            "{output}: {:?}",
            script.last_error
        );
    }
}

#[test]
fn sinister_chest_reserves_the_whole_nine_herb_receipt_after_consuming_its_key() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    let mut step = shipped_step(revision, "demon", "rovin-key");
    step.kind = "use_on".into();
    step.args = json!({"item":"sinister_key","target":{"loc":"shuttwistedchest"}});
    step.settle = PredicateDocument::Fact {
        kind: "item_count_at_least".into(),
        version: 1,
        args: json!({"obj":"unidentified_ranarr","qty":3}),
    };
    let (mut script, mut snapshot) = fixture(revision, step);
    let mut aliases = vec!["sinister_key"];
    aliases.resize(28, "logs");
    snapshot.seed_inventory(pack(&script, &aliases), 28);
    let mut ledger = None;
    assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Spillover);
    assert_eq!(script.provisioner.status().need, 8);
}

#[test]
fn headless_arrow_guard_distinguishes_exact_inputs_from_excess_materials() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (feathers, fits) in [(4, true), (5, false)] {
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.kind = "use_on".into();
        step.args = json!({"item":"feather","target":{"item":"ogre_arrow_shaft"},"product":"ogre_headless_arrow"});
        step.settle = fact("ogre_headless_arrow");
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = vec!["feather", "ogre_arrow_shaft"];
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        let mut inventory = pack(&script, &aliases);
        inventory[0].count = feathers;
        snapshot.seed_inventory(inventory, 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            fits,
            "{feathers}: {:?}",
            script.last_error
        );
        if !fits {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn initial_biohazard_samples_preserve_the_engine_final_spare_slot() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    let samples = [
        "liquid_honey",
        "ethenea",
        "sulphuric_broline",
        "plaguesample",
    ];
    for (id, count, occupied, expected) in [
        ("return-distillator", 1, 24, true),
        ("return-distillator", 1, 25, false),
        ("replace-lost-samples", 1, 25, true),
        ("replace-lost-samples", 1, 26, false),
        ("replace-lost-samples", 4, 28, true),
    ] {
        let document: PathDocument =
            serde_json::from_slice(include_bytes!("../../paths/289/biohazard.json")).unwrap();
        let step = document_step(&document, id);
        let (mut script, mut snapshot) =
            fixture_document(revision, document, step, std::collections::BTreeMap::new());
        let mut aliases = samples[..count].to_vec();
        if id == "return-distillator" {
            aliases.push("distillator");
        }
        aliases.resize(occupied, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            expected,
            "{id}/{occupied}: {:?}",
            script.last_error
        );
        if !expected {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn wrapped_arrow_precheck_uses_the_arrow_stack_not_spare_cloths() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (arrows, cloths, expected) in [(1, 1, true), (1, 2, true), (2, 1, false), (2, 2, false)] {
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.kind = "use_on".into();
        step.args =
            json!({"item":"bronze_arrow","target":{"item":"damp_cloth"},"product":"unlitarrow"});
        step.settle = fact("unlitarrow");
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = vec!["bronze_arrow"];
        aliases.extend(std::iter::repeat_n("damp_cloth", cloths));
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        let mut inventory = pack(&script, &aliases);
        inventory[0].count = arrows;
        snapshot.seed_inventory(inventory, 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            expected,
            "{arrows}/{cloths}: {:?}",
            script.last_error
        );
        if !expected {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn stage_only_multi_item_dialogues_and_interactions_reserve_the_whole_receipt() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (quest, id, input, count, deficit) in [
        ("mcannon", "start-commander", None, 0, 6),
        ("sheepherder", "buy-protection", Some("coins"), 100, 1),
        ("sheepherder", "buy-protection", Some("coins"), 1000, 2),
        ("druidspirit", "bless-sickle", Some("silver_sickle"), 1, 1),
        ("death", "ask-tenzing", None, 0, 1),
        ("crest", "ask-about-avan", None, 0, 1),
        ("desertrescue", "ask-shabim-pineapple", None, 0, 1),
        ("scorpcatcher", "request-barcrawl-card", None, 0, 1),
        ("tbwt", "become-apprentice", None, 0, 1),
        ("misc", "request-anthem", None, 0, 1),
        ("sheepherder", "accept-task", None, 0, 1),
        ("druidspirit", "offer-help", None, 0, 1),
        ("hero", "blackarm-trobert", None, 0, 1),
        ("biohazard", "speak-chemist", None, 0, 1),
    ] {
        let document: PathDocument = serde_json::from_slice(match quest {
            "mcannon" => include_bytes!("../../paths/289/mcannon.json").as_slice(),
            "sheepherder" => include_bytes!("../../paths/289/sheepherder.json").as_slice(),
            "druidspirit" => include_bytes!("../../paths/289/druidspirit.json").as_slice(),
            "death" => include_bytes!("../../paths/289/death.json").as_slice(),
            "crest" => include_bytes!("../../paths/289/crest.json").as_slice(),
            "desertrescue" => include_bytes!("../../paths/289/desertrescue.json").as_slice(),
            "scorpcatcher" => include_bytes!("../../paths/289/scorpcatcher.json").as_slice(),
            "tbwt" => include_bytes!("../../paths/289/tbwt.json").as_slice(),
            "misc" => include_bytes!("../../paths/289/misc.json").as_slice(),
            "hero" => include_bytes!("../../paths/289/hero.json").as_slice(),
            "biohazard" => include_bytes!("../../paths/289/biohazard.json").as_slice(),
            _ => unreachable!(),
        })
        .unwrap();
        let step = document_step(&document, id);
        let (mut script, mut snapshot) =
            fixture_document(revision, document, step, std::collections::BTreeMap::new());
        let mut aliases = vec!["logs"; 28];
        if let Some(input) = input {
            aliases[0] = input;
        }
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        let mut inventory = pack(&script, &aliases);
        if input.is_some() {
            inventory[0].count = count;
        }
        snapshot.seed_inventory(inventory, 28);
        let mut ledger = None;
        assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
        assert_eq!(
            script.provisioner.status().phase,
            ProvisionPhase::Blocked,
            "{id}"
        );
        assert_eq!(script.provisioner.status().need, deficit, "{id}/{count}");
    }
}

#[test]
fn shabim_reserves_the_early_dart_receipt_before_the_later_key_and_prototype_hand_in() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (plans, key, darts, fits) in [
        (false, true, false, false),
        (true, true, false, true),
        (false, false, false, false),
        (false, true, true, true),
        (false, false, true, true),
    ] {
        let document: PathDocument =
            serde_json::from_slice(include_bytes!("../../paths/289/desertrescue.json")).unwrap();
        let step = document_step(&document, "deliver-dart-shabim");
        let (mut script, mut snapshot) =
            fixture_document(revision, document, step, std::collections::BTreeMap::new());
        let mut aliases = vec!["thprotodart"];
        if plans {
            aliases.push("thcaptplans");
        }
        if key {
            aliases.push("thbedobinkey");
        }
        if darts {
            aliases.push("bronze_dart");
        }
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            fits,
            "plans={plans}, key={key}, darts={darts}: {:?}",
            script.last_error
        );
        if !fits {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn monkey_skinning_reserves_the_bones_even_when_settle_only_names_the_skin() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (occupied, fits) in [(28, false), (27, true)] {
        let document: PathDocument =
            serde_json::from_slice(include_bytes!("../../paths/289/tbwt.json")).unwrap();
        let step = document_step(&document, "skin-monkey");
        let (mut script, mut snapshot) =
            fixture_document(revision, document, step, std::collections::BTreeMap::new());
        let mut aliases = vec!["tbwt_monkey_corpse"];
        aliases.resize(occupied, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert_eq!(prepare(&mut script, &snapshot, &mut ledger, 1), fits);
        if !fits {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn tenzing_map_reissue_cannot_borrow_slots_from_the_earlier_supply_hand_in() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    let document: PathDocument =
        serde_json::from_slice(include_bytes!("../../paths/289/death.json")).unwrap();
    let step = document_step(&document, "reclaim-map-tenzing");
    let (mut script, mut snapshot) =
        fixture_document(revision, document, step, std::collections::BTreeMap::new());
    let mut aliases = vec!["trout"; 10];
    aliases.extend(std::iter::repeat_n("bread", 10));
    aliases.push("death_spikedboots");
    aliases.resize(28, "logs");
    let ids: Vec<_> = aliases
        .iter()
        .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
        .collect();
    Arc::get_mut(&mut script.path)
        .unwrap()
        .provisioning
        .managed_items = Arc::from(ids);
    snapshot.seed_inventory(pack(&script, &aliases), 28);
    let mut ledger = None;
    assert!(!prepare(&mut script, &snapshot, &mut ledger, 1));
    assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
    assert_eq!(script.provisioner.status().need, 1);
}

#[test]
fn held_item_replacements_retain_the_tool_and_panning_reserves_its_possible_find() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (op, input, output, retained, fits) in [
        ("Identify", "unidentified_tarromin", "tarromin", None, true),
        ("Identify", "unidentified_ranarr", "ranarr_weed", None, true),
        (
            "Identify",
            "unidentified_snake_weed",
            "snake_weed",
            None,
            true,
        ),
        ("Read", "death_iou", "death_combination", None, true),
        ("Bury", "zqzadimusbones", "zqboneshard", None, true),
        (
            "Rub-together",
            "dry_sticks",
            "torch_lit",
            Some("torch_unlit"),
            true,
        ),
        ("Drink", "3doseantipoison", "2doseantipoison", None, true),
        ("Search", "tray_mud", "tray_empty", None, false),
    ] {
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.kind = "interact".into();
        step.args = json!({"target":{"held":input},"op":op});
        step.settle = fact(output);
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = vec![input];
        aliases.extend(retained);
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        snapshot.seed_inventory(pack(&script, &aliases), 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            fits,
            "{input}: {:?}",
            script.last_error
        );
        if !fits {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}

#[test]
fn dialogue_exchanges_credit_only_slots_freed_before_the_receipt() {
    let revision = ClientRevision::R289;
    crate::require_local_game_data_for_test!(revision);
    for (npc, id, output, inputs, coins, fits) in [
        (
            "ned",
            "wig-ned",
            "plainwig",
            &["ball_of_wool"; 3][..],
            0,
            true,
        ),
        (
            "aggie",
            "paste-aggie",
            "skinpaste",
            &["redberries", "pot_flour", "ashes", "bucket_water"],
            0,
            true,
        ),
        (
            "lady_keli",
            "key-keli-imprint",
            "keyprint",
            &["softclay"],
            0,
            true,
        ),
        (
            "candle_maker",
            "exchange-wax",
            "unlit_black_candle",
            &["bucket_wax"],
            0,
            true,
        ),
        (
            "curator",
            "b-curator",
            "arravcertificate",
            &["arravshield1", "arravshield2"],
            0,
            true,
        ),
        ("ned", "rope-ned-1", "rope", &["coins"], 15, true),
        (
            "misc_flowergirl",
            "buy-royal-flower",
            "flowers_waterfall_quest_mixed",
            &["coins"],
            15,
            true,
        ),
        (
            "jollyboar_bartender",
            "buy-harlow-beer",
            "beer",
            &["coins"],
            2,
            true,
        ),
        (
            "deadmans_bartender",
            "buy-karamja-rum",
            "karamja_rum",
            &["coins"],
            27,
            true,
        ),
        (
            "leela",
            "key-leela-collect",
            "princeskey",
            &["coins"],
            15,
            false,
        ),
    ] {
        let mut step = shipped_step(revision, "demon", "rovin-key");
        step.id = FactKey::new(id);
        step.args["npc"] = json!(npc);
        step.settle = fact(output);
        let (mut script, mut snapshot) = fixture(revision, step);
        let mut aliases = inputs.to_vec();
        aliases.resize(28, "logs");
        let ids: Vec<_> = aliases
            .iter()
            .map(|alias| script.selected.item_by_alias(alias).unwrap().id)
            .collect();
        Arc::get_mut(&mut script.path)
            .unwrap()
            .provisioning
            .managed_items = Arc::from(ids);
        let mut inventory = pack(&script, &aliases);
        if coins > 0 {
            inventory[0].count = coins;
        }
        snapshot.seed_inventory(inventory, 28);
        let mut ledger = None;
        assert_eq!(
            prepare(&mut script, &snapshot, &mut ledger, 1),
            fits,
            "{npc}/{id}: {:?}",
            script.last_error
        );
        if !fits {
            assert_eq!(script.provisioner.status().phase, ProvisionPhase::Blocked);
            assert_eq!(script.provisioner.status().need, 1);
        }
    }
}
