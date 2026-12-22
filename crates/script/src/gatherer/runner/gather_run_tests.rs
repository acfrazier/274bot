use super::*;
use crate::gatherer::card::tests::desert_north_prepared_for_test;
use crate::gatherer::GatherRetained;
use crate::native::{with_test_tick, HostFrame};
use crate::slot::compiled::TestOutput;
use crate::CompiledTick;
use api::obj_names::ItemDefView;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer};
use std::time::{Duration, Instant};

const RUN: RunKey = RunKey {
    slot: 1,
    run: 1,
    session: 1,
};

fn product_row(id: i32) -> ItemView {
    ItemView {
        def: ItemDefView {
            id,
            name: Some("Product".into()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot: 0,
        count: 1,
        actions: vec![None, None, None, None, Some("Drop".into())],
        component_id: 3214,
    }
}

#[test]
fn start_drop_polls_the_new_batch_on_the_tick_it_begins() {
    let (config, prepared) = desert_north_prepared_for_test();
    let product = prepared.products[0];
    let mut gatherer = Gatherer::new(RUN, config, prepared, GatherRetained::default());
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(20);
    snapshot.seed_inventory(vec![product_row(product)], 28);
    let mut ledger = None;
    let mut output = TestOutput::default();
    with_test_tick(
        HostFrame::for_test(
            Some((3185, 3436, 0)),
            Some(&snapshot),
            None,
            CompiledTick::default(),
        ),
        (
            EvidenceStamp {
                run: RUN,
                tick: 20,
                sequence: 20,
            },
            ClientRevision::R289,
        ),
        (Duration::ZERO, Instant::now()),
        &mut ledger,
        &mut output,
        |tick| gatherer.start_drop(tick, true),
    );
    assert!(matches!(gatherer.active, Active::Drop(_)));
    let queued = ledger
        .as_ref()
        .map_or(0, |ledger| ledger.test_outbox().len());
    assert_eq!(
        queued, 1,
        "the first drop leaves on the tick the batch begins"
    );
}
