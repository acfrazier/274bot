//! The embedded revision-289 recipe catalog: content truths, referential
//! integrity against the item table, and allocation-free lookup.
use api::game_data::for_revision;
use api::identity::Deadline;
use api::recipes::{shop_offers, RecipeCatalog, RecipeKind};
use api::selected::{ClientRevision, FamilyPreparation};
use api::test_support::local_asset_path;
use api::work::{PreparationPhase, SharedCancellation, SliceBudget, StepContext, SystemClock};
use std::hint::black_box;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn catalog() -> Option<(Arc<api::game_data::SelectedGameData>, Arc<RecipeCatalog>)> {
    local_asset_path(
        "",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/data/game-data/289/recipes.json"
        ),
        "revision 289 recipes",
    )?;
    if !api::test_support::embedded_game_data_available() {
        return None;
    }
    let data = for_revision(ClientRevision::R289).expect("selected R289 data");
    let clock = SystemClock;
    let cancel = SharedCancellation::new();
    let budget = SliceBudget::new(
        NonZeroU32::MIN,
        Deadline::at(Instant::now() + Duration::from_secs(60)),
    );
    let mut step = StepContext::<PreparationPhase>::new(&clock, budget, &cancel);
    let recipes = FamilyPreparation::within(&mut step, |worker| data.prepare_recipes(worker))
        .expect("recipe family decodes");
    Some((data, recipes))
}

#[test]
fn steel_nails_come_two_to_a_bar_with_a_hammer() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    let id = |alias: &str| data.item_by_alias(alias).expect(alias).id;
    let nails: Vec<_> = recipes.by_output_id(id("nails")).collect();
    assert_eq!(nails.len(), 1);
    let nails = nails[0];
    assert_eq!(nails.kind, RecipeKind::Smith);
    assert_eq!(
        (nails.inputs[0].item, nails.inputs[0].count),
        (id("steel_bar"), 1)
    );
    assert!(nails.level > 0, "smithing gates the anvil");
    assert_eq!(
        (nails.outputs[0].count, &nails.tools[..]),
        (2, &[id("hammer")][..])
    );
}

#[test]
fn two_items_named_yew_shortbow_stay_two_recipes() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    let strung = data.item_by_alias("yew_shortbow").expect("strung").id;
    let unstrung = data
        .item_by_alias("unstrung_yew_shortbow")
        .expect("unstrung")
        .id;
    assert_ne!(strung, unstrung);
    let string = recipes.by_output_id(strung).next().expect("stringing");
    assert_eq!(
        string
            .inputs
            .iter()
            .map(|input| input.item)
            .collect::<Vec<_>>()
            .first(),
        Some(&unstrung)
    );
    let cut = recipes.by_output_id(unstrung).next().expect("cutting");
    assert!(cut.members && cut.level > 0);
}

#[test]
fn iron_fails_half_its_smelts_and_steel_never() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    let chance = |alias: &str| {
        recipes
            .by_output_id(data.item_by_alias(alias).expect(alias).id)
            .next()
            .and_then(|r| r.chance)
    };
    assert_eq!(chance("iron_bar"), Some((1, 2)));
    assert_eq!(chance("steel_bar"), None);
}

#[test]
fn every_item_a_row_names_exists_in_the_item_table() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    let known = |id: i32| data.item_by_id(id).is_some();
    for recipe in recipes.recipes() {
        let ids = recipe
            .inputs
            .iter()
            .chain(recipe.outputs.iter())
            .chain(recipe.returns.iter())
            .map(|q| q.item);
        for id in ids
            .chain(recipe.tools.iter().copied())
            .chain(recipe.burnt_output)
            .chain(recipe.menu_item)
        {
            assert!(known(id), "{}: item {id}", recipe.id);
        }
    }
    for harvest in recipes.harvests() {
        for id in harvest.outputs.iter().map(|q| q.item).chain(harvest.held) {
            assert!(known(id), "{}: item {id}", harvest.id);
        }
    }
}

#[test]
fn every_owned_shop_has_selling_terms_so_its_stock_can_be_priced() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    let ring_mould = data.item_by_alias("ring_mould").expect("ring mould").id;
    let offers: Vec<_> = shop_offers(&data, &recipes, ring_mould).collect();
    assert!(
        !offers.is_empty(),
        "the moulds are sold outside the curated shops"
    );
    assert!(offers
        .iter()
        .all(|offer| offer.unit_price >= 1 && offer.baseline > 0));
    assert!(recipes.shops().len() >= 100);
}

#[test]
fn lookups_borrow_and_never_allocate() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    let nails = data.item_by_alias("nails").expect("nails").id;
    let count = allocation_counter::measure(|| {
        for _ in 0..1_000 {
            black_box(recipes.by_output_id(black_box(nails)).count());
            black_box(recipes.harvests_by_output_id(black_box(nails)).count());
            black_box(recipes.shop_terms(black_box("axeshop")));
        }
    });
    assert_eq!(count.count_total, 0);
}

#[test]
fn stations_windmills_and_menu_metadata_decode_from_content() {
    let Some((data, recipes)) = catalog() else {
        return;
    };
    assert_eq!(recipes.stations().len(), 7);
    for st in recipes.stations() {
        assert!(
            !st.locs.is_empty() && !st.sites.is_empty(),
            "{:?}",
            st.station
        );
    }
    assert!(recipes.windmills().len() >= 4);
    let sapphire_ring = data.item_by_alias("sapphire_ring").expect("ring").id;
    let invis_ring1 = data.item_by_alias("invis_ring1").expect("invis_ring1").id;
    let ring_recipe = recipes
        .by_output_id(sapphire_ring)
        .next()
        .expect("ring recipe");
    assert_eq!(ring_recipe.ui, api::recipes::RecipeUi::MainMake);
    assert_eq!(ring_recipe.menu_item, Some(invis_ring1));
}
