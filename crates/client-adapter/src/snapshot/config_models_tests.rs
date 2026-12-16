//! Tests of [`super`].

use client::config::{LocType, NpcType, ObjType};

use super::*;
use crate::snapshot::{isolate_client_adapter_cache_for_tests, set_client_adapter_cache_for_tests};

fn cache() -> Arc<Cache> {
    let npc = NpcType {
        id: 1,
        model: Some(vec![10, 11, -1]),
        ..NpcType::default()
    };
    let tree = LocType {
        id: 0,
        model: Some(vec![30]),
        shape: Some(vec![10]),
        ..LocType::default()
    };
    let wall = LocType {
        id: 1,
        model: Some(vec![40, 41]),
        shape: Some(vec![0, 2]),
        ..LocType::default()
    };
    let shapeless = LocType {
        id: 2,
        model: Some(vec![50, 51 + 65536]),
        shape: None,
        ..LocType::default()
    };
    let coins = ObjType {
        id: 0,
        model: 60,
        countobj: Some(vec![1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        countco: Some(vec![5, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ..ObjType::default()
    };
    let pile = ObjType {
        id: 1,
        model: 61,
        ..ObjType::default()
    };
    let note = ObjType {
        id: 2,
        model: 62,
        certtemplate: 3,
        ..ObjType::default()
    };
    let paper = ObjType {
        id: 3,
        model: 63,
        ..ObjType::default()
    };
    Arc::new(Cache {
        npcs: vec![NpcType::default(), npc],
        locs: vec![tree, wall, shapeless],
        objs: vec![coins, pile, note, paper],
        ..Cache::default()
    })
}

#[test]
fn model_ids_resolve_from_the_shared_cache_without_a_second_copy() {
    let _isolation = isolate_client_adapter_cache_for_tests();
    assert!(config_models().is_none(), "no client has published a cache");
    let cache = cache();
    set_client_adapter_cache_for_tests(Arc::clone(&cache));
    let models = config_models().expect("the published cache");
    assert!(
        Arc::ptr_eq(&models.0, &cache),
        "the handle is the published cache, not a copy"
    );
    assert_eq!(models.npc_models(1), [10, 11], "the -1 slot is dropped");
    assert!(models.npc_models(0).is_empty() && models.npc_models(99).is_empty());
    assert_eq!(models.loc_models(0, 10), [30]);
    assert_eq!(
        models.loc_models(1, 2),
        [41],
        "the shape table picks the model"
    );
    assert!(models.loc_models(1, 3).is_empty(), "a shape the type lacks");
    assert_eq!(
        models.loc_models(2, 10),
        [50, 51],
        "a shapeless centrepiece shows every model, mirror flag dropped"
    );
    assert!(models.loc_models(2, 0).is_empty());
}

#[test]
fn items_show_their_stack_variant_and_notes_show_the_template() {
    let _isolation = isolate_client_adapter_cache_for_tests();
    let held = cache();
    set_client_adapter_cache_for_tests(Arc::clone(&held));
    let models = config_models().expect("the published cache");
    assert_eq!(models.obj_model(0, 1), Some(60));
    assert_eq!(
        models.obj_model(0, 4),
        Some(60),
        "under the first threshold"
    );
    assert_eq!(
        models.obj_model(0, 5),
        Some(61),
        "the count table's variant"
    );
    assert_eq!(
        models.obj_model(2, 1),
        Some(63),
        "a note shows the template"
    );
    assert_eq!(models.obj_model(99, 1), None);
}
