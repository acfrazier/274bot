//! Failure-mode and Held-family `MainMake` tests for `native_production`.

use std::task::Poll;
use std::time::{Duration, Instant};

use api::obj_names::ItemDefView;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView};

use crate::interact::InteractReq;
use crate::native::{with_test_tick, HostEffect, HostFrame, NativeOutput, ScriptStatus};
use crate::native_production::{MakeMachine, MakeRequest};
use crate::production::{MakeFixedAction, MakeXProduct};
use crate::CompiledTick;
use std::sync::Arc;

struct NullOutput;

impl NativeOutput for NullOutput {
    fn status(&mut self, _status: ScriptStatus) {}
    fn paint(&mut self, _paint: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _level: api::hostlog::Level, _message: &str) {}
    fn settings_applied(&mut self, _revision: u64) {}
}

fn item_row(
    id: i32,
    slot: i32,
    component_id: i32,
    container: ItemContainer,
    action_family: ItemActionFamily,
    actions: Vec<Option<&str>>,
) -> ItemView {
    ItemView {
        def: ItemDefView {
            id,
            name: Some("Sapphire ring".into()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container,
        action_family,
        slot,
        count: 1,
        actions: actions
            .into_iter()
            .map(|op| op.map(str::to_owned))
            .collect(),
        component_id,
    }
}

#[test]
fn non_main_make_or_actionless_rows_reject_fixed_make_selection() {
    let backpack = item_row(
        1649,
        0,
        3214,
        ItemContainer::Inventory,
        ItemActionFamily::Held,
        vec![Some("Make"), Some("Make 5"), None, None, Some("Drop")],
    );
    assert_eq!(backpack.fixed_quantity_action(1), None);
    assert_eq!(backpack.fixed_quantity_at_most_action(5), None);

    let inert = item_row(
        1649,
        1,
        4233,
        ItemContainer::MainMake,
        ItemActionFamily::None,
        vec![Some("Make"), Some("Make 5"), None, None, None],
    );
    assert_eq!(inert.fixed_quantity_action(1), None);
    assert_eq!(inert.fixed_quantity_at_most_action(5), None);
}

#[test]
fn main_make_held_family_row_selects_and_dispatches_make_panel() {
    let jewelry = item_row(
        1649,
        1,
        4233,
        ItemContainer::MainMake,
        ItemActionFamily::Held,
        vec![
            Some("Make"),
            Some("Make 5"),
            Some("Make 10"),
            None,
            Some("Drop"),
        ],
    );
    assert_eq!(
        jewelry.fixed_quantity_at_most_action(6),
        Some(MakeFixedAction::MainMake {
            item_id: 1649,
            slot: 1,
            component_id: 4233,
            operation: 2,
            quantity: 5,
        })
    );

    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_main_make(vec![jewelry]);

    let run = RunKey {
        slot: 1,
        run: 1,
        session: 1,
    };
    let evidence = EvidenceStamp {
        run,
        tick: 10,
        sequence: 10,
    };
    let mut ledger = None;
    let mut output = NullOutput;
    let now = Instant::now();
    let handle = with_test_tick(
        HostFrame::for_test(
            Some((3220, 3220, 0)),
            Some(&snapshot),
            None,
            CompiledTick::default(),
        ),
        (evidence, ClientRevision::R289),
        (Duration::ZERO, now),
        &mut ledger,
        &mut output,
        |tick| {
            let handle = tick
                .actions
                .begin::<MakeMachine>(
                    MakeRequest {
                        product_id: 1637,
                        menu_id: 1649,
                        qty: 1,
                        items_per_process: 1,
                        after_trigger: false,
                        make_x: false,
                    },
                    &mut tick.cx,
                )
                .expect("begin make machine");
            assert!(matches!(
                tick.actions.poll(&handle, &mut tick.cx),
                Poll::Pending
            ));
            handle
        },
    );

    let outbox = ledger.as_ref().expect("ledger").test_outbox();
    assert_eq!(outbox.len(), 1);
    assert!(matches!(
        &outbox[0].effect,
        HostEffect::Interaction(InteractReq::MakePanel {
            id: 1649,
            slot: 1,
            component: 4233,
            operation: 1,
        })
    ));
    drop(handle);
}
