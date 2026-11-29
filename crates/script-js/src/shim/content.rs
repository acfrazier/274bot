/// Host-owned policy plus optional selected-revision generated facts, posted
/// once onto `__rs2b0t_host.content` before catalog modules evaluate.
pub fn content_json(
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<String, api::selected::FactError> {
    use api::cake_stall::{BAKER_STALL, CAKE_ITEM_NAMES};
    use script::content::{FIRE_PLOTS, LOG_LEVELS};
    let food_heals = game_data
        .map(|data| {
            data.fixed_food_heals()
                .map(|(name, heal)| serde_json::json!([name, heal]))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let rock_type_names = game_data
        .map(api::gather_methods::rock_type_names)
        .unwrap_or_default();
    let shops = game_data
        .map(api::shop_facts::content_json_value)
        .transpose()?
        .unwrap_or_default();
    let spell_db = game_data
        .map(|data| {
            data.spells()
                .iter()
                .map(|spell| {
                    (
                        spell.name.clone(),
                        serde_json::json!({
                            "ssb": spell.ssb,
                            "level": spell.level,
                            "runes": spell
                                .runes
                                .iter()
                                .map(|rune| serde_json::json!({"rune": rune.name, "count": rune.count}))
                                .collect::<Vec<_>>(),
                        }),
                    )
                })
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    let staff_runes = game_data
        .map(|data| {
            data.staves()
                .iter()
                .map(|staff| {
                    (
                        staff.name.clone(),
                        serde_json::json!(staff
                            .runes
                            .iter()
                            .map(|rune| rune.name.clone())
                            .collect::<Vec<_>>()),
                    )
                })
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    Ok(serde_json::json!({
        "selected_facts": game_data.is_some(),
        "food_heals": food_heals,
        "common_bank_loot": api::content::COMMON_BANK_LOOT,
        "log_levels": LOG_LEVELS
            .iter()
            .map(|(name, level)| serde_json::json!([*name, *level]))
            .collect::<Vec<_>>(),
        "fire_plots": FIRE_PLOTS.iter().map(|p| {
            serde_json::json!({
                "name": p.name,
                "bank": {"x": p.bank.x, "z": p.bank.z, "level": p.bank.level},
                "x0": p.x0, "x1": p.x1, "z0": p.z0, "z1": p.z1
            })
        }).collect::<Vec<_>>(),
        "rock_type_names": rock_type_names,
        "baker_stall": {
            "loc_id": BAKER_STALL.loc_id,
            "name": BAKER_STALL.name,
            "op": BAKER_STALL.op,
            "stall": {"x": BAKER_STALL.stall.x, "z": BAKER_STALL.stall.z, "level": BAKER_STALL.stall.level},
            "stand": {"x": BAKER_STALL.stand.x, "z": BAKER_STALL.stand.z, "level": BAKER_STALL.stand.level},
            "stand_alt": {"x": BAKER_STALL.stand_alt.x, "z": BAKER_STALL.stand_alt.z, "level": BAKER_STALL.stand_alt.level},
            "flee": {"x": BAKER_STALL.flee.x, "z": BAKER_STALL.flee.z, "level": BAKER_STALL.flee.level},
            "cake_items": CAKE_ITEM_NAMES,
        },
        "gather_tools": api::gather_tools::content_json_value(game_data),
        "spell_db": spell_db,
        "staff_runes": staff_runes,
        "herbs": game_data
            .map(|data| {
                data.herbs()
                    .iter()
                    .map(|herb| {
                        serde_json::json!({
                            "key": herb.key,
                            "name": herb.name,
                            "id": herb.id,
                            "unidId": herb.unid_id,
                            "level": herb.level,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        "drop_db": game_data
            .map(|data| {
                data.drop_tables()
                    .iter()
                    .map(|row| (row.name.clone(), serde_json::json!(row.display_names.clone())))
                    .collect::<serde_json::Map<_, _>>()
            })
            .unwrap_or_default(),
        "shops": shops,
        "autocast": game_data.and_then(|data| {
            data.autocast_controls().map(|controls| {
                serde_json::json!({
                    "staff_tab_root": controls.staff_tab_root,
                    "spell_text_component": controls.spell_text_component,
                    "spell_panel_root": controls.spell_panel_root,
                    "choose_com": controls.choose_com,
                    "toggle_com": controls.toggle_com,
                    "spell_grid_base": controls.spell_grid_base,
                    "magic_varp": controls.magic_varp,
                    "selected_value": controls.selected_value,
                    "armed_value": controls.armed_value,
                })
            })
        }),
        "duel": game_data.and_then(|data| {
            data.duel_controls().map(|controls| {
                serde_json::json!({
                    "select_modal": controls.select_modal,
                    "confirm_modal": controls.confirm_modal,
                    "win_modal": controls.win_modal,
                    "select_accept": controls.select_accept,
                    "confirm_accept": controls.confirm_accept,
                    "select_partner": controls.select_partner,
                    "select_status": controls.select_status,
                    "confirm_status": controls.confirm_status,
                    "select_mine": controls.select_mine,
                    "select_theirs": controls.select_theirs,
                    "confirm_mine": controls.confirm_mine,
                    "confirm_theirs": controls.confirm_theirs,
                    "obstacles": controls.obstacles,
                    "options_varp": controls.options_varp,
                })
            })
        }),
        "special": game_data.and_then(|data| {
            data.special_controls().map(|controls| {
                serde_json::json!({
                    "energy_varp": controls.energy_varp,
                    "armed_varp": controls.armed_varp,
                    "armed_value": controls.armed_value,
                    "max_energy": controls.max_energy,
                    "arm_confirm_ticks": controls.arm_confirm_ticks,
                })
            })
        }),
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn unselected_content_keeps_the_empty_shop_object() {
        let posted: serde_json::Value =
            serde_json::from_str(&super::content_json(None).unwrap()).unwrap();
        assert_eq!(posted["selected_facts"], false);
        assert_eq!(posted["shops"], serde_json::json!({}));
    }

    #[test]
    fn selected_shop_absence_still_propagates_its_family_error() {
        let selected = serde_json::from_value(serde_json::json!({
            "schema_version": 5,
            "revision": 274,
            "items": [],
            "consumption": [],
            "pickpocket": []
        }))
        .expect("selected data without shops");
        assert!(matches!(
            super::content_json(Some(&selected)),
            Err(api::selected::FactError::FamilyUnavailable(_)),
        ));
    }
}

#[cfg(test)]
mod shop_heap_tests {
    use super::content_json;
    use client::io::ClientRevision;
    use rustyscript::{Runtime, RuntimeOptions};
    use serde_json::Value;

    const ORIGINAL_TWELVE_SHOPS: [&str; 12] = [
        "adventurershop",
        "magearena_runeshop",
        "magicshop",
        "runeshop",
        "archeryshop",
        "archeryshop2",
        "fishingshop",
        "fishingshop2",
        "shilofishingshop",
        "axeshop",
        "pickaxeshop",
        "magicguildshop",
    ];

    const POSTED_SHOP_KEYS: [&str; 26] = [
        "adventurershop",
        "magearena_runeshop",
        "magicshop",
        "runeshop",
        "archeryshop",
        "archeryshop2",
        "fishingshop",
        "fishingshop2",
        "shilofishingshop",
        "axeshop",
        "pickaxeshop",
        "magicguildshop",
        "death_pub",
        "generalshop1",
        "generalshop2",
        "generalshop6",
        "shantayshop",
        "khazardshop",
        "gnomeshop_heck",
        "wydinstore",
        "clotheshop",
        "boozeshop",
        "gnomeshop_hudo",
        "bedabincampshop",
        "generalshopogre",
        "junglestore",
    ];

    /// The four inventories that S1 pins for the Knife kit.
    const NEW_KNIFE_SHOPS: [&str; 4] = [
        "gnomeshop_hudo",
        "bedabincampshop",
        "generalshopogre",
        "junglestore",
    ];

    /// Collected V8 used-heap bound for the four Knife-kit shop rows.
    /// The R289 measurement is 7,560 bytes: 4 records, 59 item objects and
    /// 4 keeper strings. The 16,384-byte limit adds 8,824 bytes headroom
    /// (16,384 - 7,560), or 117% of the measured growth.
    const KNIFE_SHOPS_V8_HEAP_LIMIT: i128 = 16_384;

    #[derive(Clone, Copy, Debug)]
    struct HeapStats {
        used: usize,
        total: usize,
    }

    impl HeapStats {
        fn delta_from(self, before: Self) -> HeapDelta {
            HeapDelta {
                used: self.used as i128 - before.used as i128,
                total: self.total as i128 - before.total as i128,
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct HeapDelta {
        used: i128,
        total: i128,
    }

    #[derive(Clone, Copy, Debug)]
    struct ShopCoverage {
        records: usize,
        items: usize,
        keepers: usize,
    }

    fn assert_exact_shop_keys(shops: &Value, expected: &[&str]) {
        let object = shops.as_object().expect("shop dictionary");
        let mut actual: Vec<&str> = object.keys().map(String::as_str).collect();
        actual.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(actual, expected, "exact inventory key set");
    }

    fn shop_coverage(content: &Value) -> ShopCoverage {
        let shops = content
            .get("shops")
            .and_then(Value::as_object)
            .expect("serialized shops object");
        let mut item_count = 0usize;
        let mut keeper_count = 0usize;
        for (inventory, record) in shops {
            assert_eq!(
                record.get("inv").and_then(Value::as_str),
                Some(inventory.as_str()),
                "{inventory}: record identity"
            );
            let items = record
                .get("items")
                .and_then(Value::as_array)
                .unwrap_or_else(|| panic!("{inventory}: items array"));
            assert!(!items.is_empty(), "{inventory}: stocked items");
            assert!(
                items.iter().all(|item| item.as_object().is_some()),
                "{inventory}: every posted item is an object"
            );
            item_count += items.len();

            let keepers = record
                .get("keepers")
                .and_then(Value::as_array)
                .unwrap_or_else(|| panic!("{inventory}: keepers array"));
            assert!(!keepers.is_empty(), "{inventory}: keeper coverage");
            assert!(
                keepers.iter().all(|keeper| keeper.as_str().is_some()),
                "{inventory}: keeper entries retain their actual string shape"
            );
            keeper_count += keepers.len();
        }
        ShopCoverage {
            records: shops.len(),
            items: item_count,
            keepers: keeper_count,
        }
    }

    /// Form a measurement-only comparator by removing all but `keep` from the
    /// production serializer's full selected content. Only the shop dictionary
    /// may differ from the production content.
    fn subset_shop_content(
        full_json: &str,
        keep: &[&str],
        label: &str,
    ) -> (String, ShopCoverage, ShopCoverage) {
        let full: Value = serde_json::from_str(full_json).expect("production content JSON");
        let full_shops = full.get("shops").expect("production shops");
        assert_exact_shop_keys(full_shops, &POSTED_SHOP_KEYS);
        let full_coverage = shop_coverage(&full);

        let mut subset = full.clone();
        let subset_shops = subset
            .get_mut("shops")
            .and_then(Value::as_object_mut)
            .expect("mutable production shops");
        subset_shops.retain(|inventory, _| keep.contains(&inventory.as_str()));
        assert_exact_shop_keys(subset.get("shops").expect("subset shops"), keep);
        for (field, full_value) in full.as_object().expect("content object") {
            if field != "shops" {
                assert_eq!(
                    subset.get(field),
                    Some(full_value),
                    "only shops may differ in the measurement comparator"
                );
            }
        }
        let subset_coverage = shop_coverage(&subset);
        (
            serde_json::to_string(&subset)
                .unwrap_or_else(|error| panic!("serialize {label} comparator: {error}")),
            subset_coverage,
            full_coverage,
        )
    }

    /// The first twelve posted inventories, for the original replacement bound.
    fn original_twelve_content(full_json: &str) -> (String, ShopCoverage, ShopCoverage) {
        subset_shop_content(full_json, &ORIGINAL_TWELVE_SHOPS, "twelve-shop")
    }

    /// The twenty-two posted inventories of before the four Knife-kit shops.
    fn pre_knife_content(full_json: &str) -> (String, ShopCoverage, ShopCoverage) {
        let keep: Vec<&str> = POSTED_SHOP_KEYS
            .iter()
            .copied()
            .filter(|key| !NEW_KNIFE_SHOPS.contains(key))
            .collect();
        assert_eq!(keep.len(), POSTED_SHOP_KEYS.len() - NEW_KNIFE_SHOPS.len());
        subset_shop_content(full_json, &keep, "pre-knife-shop")
    }

    fn runtime_with_empty_host() -> Runtime {
        crate::runtime::platform::bootstrap_test_v8_platform();
        let mut runtime = Runtime::new(RuntimeOptions::default()).expect("create clean V8 runtime");
        runtime
            .eval::<()>("globalThis.__rs2b0t_host = {};")
            .expect("create production host root");
        runtime
    }

    // Keep this assignment identical to production publication in
    // load/bindings.rs:777-782; `content_json` above is its production serializer.
    fn post_content(runtime: &mut Runtime, serialized_content: &str) {
        let assignment = format!("globalThis.__rs2b0t_host.content = {serialized_content};");
        runtime
            .eval::<()>(&assignment)
            .expect("publish serialized production content");
    }

    fn collected_heap(runtime: &mut Runtime) -> HeapStats {
        let isolate = runtime.deno_runtime().v8_isolate();
        // Twice: the first notification leaves part of the collection to
        // concurrent marking on the process-wide V8 platform, whose one
        // worker thread every other test isolate in this binary shares; the
        // second pass reclaims it before the measurement. The same measure
        // as `materialize::quest_records_v8_tests`.
        isolate.low_memory_notification();
        isolate.low_memory_notification();
        let heap = isolate.get_heap_statistics();
        HeapStats {
            used: heap.used_heap_size(),
            total: heap.total_heap_size(),
        }
    }

    #[test]
    fn production_shop_content_retains_bounded_v8_heap_across_replacements() {
        if !api::test_support::game_data_available() {
            return;
        }
        let game_data =
            api::game_data::for_revision(ClientRevision::R289).expect("R289 selected facts");
        let full_json = content_json(Some(&game_data)).expect("R289 shop content");
        let (twelve_json, twelve_coverage, full_coverage) = original_twelve_content(&full_json);
        assert_eq!(twelve_coverage.records, ORIGINAL_TWELVE_SHOPS.len());
        assert_eq!(full_coverage.records, POSTED_SHOP_KEYS.len());
        assert!(twelve_coverage.items > 0 && twelve_coverage.keepers > 0);
        assert!(full_coverage.items > twelve_coverage.items);
        assert!(full_coverage.keepers > twelve_coverage.keepers);

        let mut twelve_runtime = runtime_with_empty_host();
        let twelve_before = collected_heap(&mut twelve_runtime);
        post_content(&mut twelve_runtime, &twelve_json);
        let twelve_after = collected_heap(&mut twelve_runtime);
        let twelve_delta = twelve_after.delta_from(twelve_before);
        drop(twelve_runtime);

        let mut full_runtime = runtime_with_empty_host();
        let full_before = collected_heap(&mut full_runtime);
        post_content(&mut full_runtime, &full_json);
        let full_after = collected_heap(&mut full_runtime);
        let full_delta = full_after.delta_from(full_before);
        let added_shop_graph_growth = full_delta.used - twelve_delta.used;
        assert!(
            added_shop_graph_growth > 0,
            "the ten added inventories must be retained: full {full_delta:?}, \
             original twelve {twelve_delta:?}"
        );

        // Second comparator: the 22 posted shops of before the Knife kit
        // against all 26. The four extra inventories must retain a bounded
        // V8 graph, and the bound is the measured delta plus stated headroom.
        let (pre_knife_json, pre_knife_coverage, all_shop_coverage) = pre_knife_content(&full_json);
        assert_eq!(pre_knife_coverage.records, 22);
        assert_eq!(all_shop_coverage.records, POSTED_SHOP_KEYS.len());
        assert!(all_shop_coverage.items > pre_knife_coverage.items);
        assert!(all_shop_coverage.keepers > pre_knife_coverage.keepers);

        let mut pre_knife_runtime = runtime_with_empty_host();
        let pre_knife_before = collected_heap(&mut pre_knife_runtime);
        post_content(&mut pre_knife_runtime, &pre_knife_json);
        let pre_knife_after = collected_heap(&mut pre_knife_runtime);
        let pre_knife_delta = pre_knife_after.delta_from(pre_knife_before);
        drop(pre_knife_runtime);

        let mut all_shop_runtime = runtime_with_empty_host();
        let all_shop_before = collected_heap(&mut all_shop_runtime);
        post_content(&mut all_shop_runtime, &full_json);
        let all_shop_after = collected_heap(&mut all_shop_runtime);
        let all_shop_delta = all_shop_after.delta_from(all_shop_before);
        drop(all_shop_runtime);
        let added_four_shop_graph_growth = all_shop_delta.used - pre_knife_delta.used;
        assert!(
            added_four_shop_graph_growth > 0,
            "the four Knife-kit inventories must be retained: all shops {all_shop_delta:?}, \
             pre-knife twenty-two {pre_knife_delta:?}"
        );
        assert!(
            added_four_shop_graph_growth <= KNIFE_SHOPS_V8_HEAP_LIMIT,
            "the four Knife-kit inventories retained {added_four_shop_graph_growth} \
             collected V8 used-heap bytes; limit {KNIFE_SHOPS_V8_HEAP_LIMIT}"
        );
        println!(
            "R289 Knife-kit shop V8 heap: 22-shop objects records={} items={} keepers={}, \
             before used={} total={} after used={} total={} deltas used={} total={}; \
             26-shop objects records={} items={} keepers={}, \
             before used={} total={} after used={} total={} deltas used={} total={}; \
             added-four-shop used delta={} total delta={} limit={}",
            pre_knife_coverage.records,
            pre_knife_coverage.items,
            pre_knife_coverage.keepers,
            pre_knife_before.used,
            pre_knife_before.total,
            pre_knife_after.used,
            pre_knife_after.total,
            pre_knife_delta.used,
            pre_knife_delta.total,
            all_shop_coverage.records,
            all_shop_coverage.items,
            all_shop_coverage.keepers,
            all_shop_before.used,
            all_shop_before.total,
            all_shop_after.used,
            all_shop_after.total,
            all_shop_delta.used,
            all_shop_delta.total,
            added_four_shop_graph_growth,
            all_shop_delta.total - pre_knife_delta.total,
            KNIFE_SHOPS_V8_HEAP_LIMIT,
        );

        // The 26-vs-12 retained delta covers the fourteen extra record objects,
        // their nested item objects, and keeper strings. Replacements retain
        // at most one such measured graph beyond the current content root.
        let mut replacements = Vec::with_capacity(3);
        for _ in 0..3 {
            post_content(&mut full_runtime, &full_json);
            replacements.push(collected_heap(&mut full_runtime));
        }
        let last_replacement = *replacements.last().expect("replacement sample");
        let replacement_delta = last_replacement.delta_from(full_after);
        let retained_used = last_replacement.used.saturating_sub(full_after.used);
        let one_added_shop_graph =
            usize::try_from(added_shop_graph_growth).expect("positive added-shop heap delta");

        println!(
            "R289 production shop content post-GC V8 heap: \
             12-shop objects records={} items={} keepers={}, \
             before used={} total={} after used={} total={} deltas used={} total={}; \
             26-shop objects records={} items={} keepers={}, \
             before used={} total={} after used={} total={} deltas used={} total={}; \
             added-fourteen-shop used delta={} total delta={}; \
             3 replacements last used={} total={} deltas from full used={} total={} \
             retained-used={} bound-one-added-shop-graph={}",
            twelve_coverage.records,
            twelve_coverage.items,
            twelve_coverage.keepers,
            twelve_before.used,
            twelve_before.total,
            twelve_after.used,
            twelve_after.total,
            twelve_delta.used,
            twelve_delta.total,
            full_coverage.records,
            full_coverage.items,
            full_coverage.keepers,
            full_before.used,
            full_before.total,
            full_after.used,
            full_after.total,
            full_delta.used,
            full_delta.total,
            added_shop_graph_growth,
            full_delta.total - twelve_delta.total,
            last_replacement.used,
            last_replacement.total,
            replacement_delta.used,
            replacement_delta.total,
            retained_used,
            one_added_shop_graph,
        );
        for (index, sample) in replacements.iter().enumerate() {
            let delta = sample.delta_from(full_after);
            let retained = sample.used.saturating_sub(full_after.used);
            println!(
                "R289 production content replacement {} post-GC: used={} total={} \
                 delta-used={} delta-total={}",
                index + 1,
                sample.used,
                sample.total,
                delta.used,
                delta.total,
            );
            assert!(
                retained <= one_added_shop_graph,
                "replacement {} retained {retained} used-heap bytes; \
                 one measured added-shop graph is {one_added_shop_graph} bytes \
                 (full {}, replacement {})",
                index + 1,
                full_after.used,
                sample.used
            );
        }
    }
}
