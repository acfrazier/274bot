//! Component-only `MainMake` guard and typed `MakeReceipt::shortfall` tests.

use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use api::obj_names::ItemDefView;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView};

use crate::native::{with_test_tick, HostFrame, NativeOutput, ScriptStatus};
use crate::native_production::{MakeMachine, MakeReceipt, MakeRequest};
use crate::production::MakeXProduct;
use crate::CompiledTick;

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
fn main_make_accepts_only_component_family_rows() {
    let held_in_main_make = item_row(
        1649,
        1,
        4233,
        ItemContainer::MainMake,
        ItemActionFamily::Held,
        vec![Some("Make"), Some("Make 5"), Some("Make 10"), None, None],
    );
    assert_eq!(held_in_main_make.fixed_quantity_action(1), None);
    assert_eq!(held_in_main_make.fixed_quantity_at_most_action(5), None);

    let component_row = item_row(
        1649,
        1,
        4233,
        ItemContainer::MainMake,
        ItemActionFamily::Component,
        vec![Some("Make"), Some("Make 5"), Some("Make 10"), None, None],
    );
    assert!(component_row.fixed_quantity_action(1).is_some());
    assert!(component_row.fixed_quantity_at_most_action(6).is_some());
}

#[test]
fn allow_shortfall_returns_typed_shortfall_receipt_without_error_strings() {
    let jewelry = item_row(
        1649,
        1,
        4233,
        ItemContainer::MainMake,
        ItemActionFamily::Component,
        vec![Some("Make"), Some("Make 5"), Some("Make 10"), None, None],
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
        (
            EvidenceStamp {
                run,
                tick: 10,
                sequence: 10,
            },
            ClientRevision::R289,
        ),
        (Duration::ZERO, now),
        &mut ledger,
        &mut output,
        |tick| {
            let h = tick
                .actions
                .begin::<MakeMachine>(
                    MakeRequest {
                        product_id: 1637,
                        menu_id: 1649,
                        qty: 1,
                        items_per_process: 1,
                        after_trigger: false,
                        make_x: false,
                        allow_shortfall: true,
                    },
                    &mut tick.cx,
                )
                .expect("begin make");
            assert!(matches!(tick.actions.poll(&h, &mut tick.cx), Poll::Pending));
            h
        },
    );

    let settled = with_test_tick(
        HostFrame::for_test(
            Some((3220, 3220, 0)),
            Some(&snapshot),
            None,
            CompiledTick::default(),
        ),
        (
            EvidenceStamp {
                run,
                tick: 13,
                sequence: 13,
            },
            ClientRevision::R289,
        ),
        (Duration::ZERO, now),
        &mut ledger,
        &mut output,
        |tick| tick.actions.poll(&handle, &mut tick.cx),
    );
    assert_eq!(
        settled,
        Poll::Ready(Ok(MakeReceipt {
            held: 0,
            shortfall: true,
        }))
    );
}
